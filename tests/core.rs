use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wardrive_uploader::archive::{
    checksums_match, copy_source, load_meta, sha256_file, update_meta,
};
use wardrive_uploader::clock::{clock_is_sane, ClockGate, FixedClock};
use wardrive_uploader::config::Config;
use wardrive_uploader::devices::{format_size, parse_diskutil_plist, parse_lsblk};
use wardrive_uploader::discover::{detect_version, device_for_version, discover, is_wigle_csv};
use wardrive_uploader::display::LogSink;
use wardrive_uploader::merge::{merge_split, COLUMNS_16};
use wardrive_uploader::pending::{run_is_pending, upload_gate};
use wardrive_uploader::queue::UploadQueue;
use wardrive_uploader::recover::{recover_one, RecoverAction};
use wardrive_uploader::service::first_present;
use wardrive_uploader::stats::build_message;
use wardrive_uploader::status::{render_status, status_contains_secret};
use wardrive_uploader::tui::Controller;
use wardrive_uploader::upload::{Uploader, UploadResult, WdgowarsUploader, WigleUploader};

fn samples() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/samples")
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wardrive-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_cfg(dir: &Path, body: &str) -> Config {
    let path = dir.join("config.ini");
    fs::write(&path, body).unwrap();
    Config::load_from(path).unwrap()
}

#[test]
fn detect_version_and_device() {
    let m1 = samples().join("marauder1.csv");
    let p1 = samples().join("piglet1.csv");
    assert_eq!(detect_version(&m1).as_deref(), Some("1.4"));
    assert_eq!(detect_version(&p1).as_deref(), Some("1.6"));
    assert_eq!(device_for_version(Some("1.4")), "marauder");
    assert_eq!(device_for_version(Some("1.6")), "piglet");
    assert!(is_wigle_csv(&m1));
}

#[test]
fn discover_skips_junk_and_archives() {
    let base = temp_dir();
    fs::copy(samples().join("marauder1.csv"), base.join("wardrive_0.log")).unwrap();
    fs::copy(samples().join("marauder1.csv"), base.join("._wardrive_0.log")).unwrap();
    fs::write(base.join("notes.csv"), "hello,world\n").unwrap();
    fs::create_dir_all(base.join(".Trashes")).unwrap();
    fs::copy(
        samples().join("marauder1.csv"),
        base.join(".Trashes/deleted.csv"),
    )
    .unwrap();
    fs::create_dir_all(base.join("archive")).unwrap();
    fs::copy(samples().join("marauder2.csv"), base.join("archive/old.csv")).unwrap();
    fs::create_dir_all(base.join("combined")).unwrap();
    fs::copy(
        samples().join("marauder2.csv"),
        base.join("combined/old.csv"),
    )
    .unwrap();
    let found = discover(&base, &["archive".into(), "combined".into()]);
    assert_eq!(found.len(), 1);
    assert!(found[0].ends_with("wardrive_0.log"));
}

#[test]
fn merge_modes_and_normalize() {
    let out = temp_dir();
    let m1 = samples().join("marauder1.csv");
    let m2 = samples().join("marauder2.csv");
    let p1 = samples().join("piglet1.csv");

    let (parts, stats) = merge_split(
        &[m1.clone(), m2.clone()],
        &out,
        "lines",
        55 * 1024 * 1024,
        "lines",
        false,
        6,
    )
    .unwrap();
    assert_eq!(stats.dedup_mode, "lines");
    assert_eq!(stats.duplicates_removed, 1);
    assert_eq!(stats.device, "marauder");
    let text = fs::read_to_string(&parts[0]).unwrap();
    assert!(text.contains("2024-06-01 11:00:00"));

    let (_, none) = merge_split(&[m1.clone(), m2.clone()], &out, "none", 55 * 1024 * 1024, "none", false, 6).unwrap();
    assert_eq!(none.duplicates_removed, 0);
    assert_eq!(none.kept_rows, 6);

    let (_, fields) = merge_split(&[m1.clone(), m2], &out, "fields", 55 * 1024 * 1024, "fields", false, 6).unwrap();
    assert_eq!(fields.dedup_mode, "fields");
    assert_eq!(fields.duplicates_removed, 1);

    let (norm_parts, norm) = merge_split(&[m1], &out, "norm", 55 * 1024 * 1024, "lines", false, 6).unwrap();
    // normalization is triggered by mixed versions; single 1.4 stays 1.4
    assert_eq!(norm.source_version, "1.4");
    let _ = norm_parts;

    let mixed = merge_split(
        &[samples().join("marauder1.csv"), p1.clone()],
        &out,
        "mixed",
        55 * 1024 * 1024,
        "lines",
        false,
        6,
    )
    .unwrap();
    assert_eq!(mixed.1.out_version, "1.6");
    assert_eq!(mixed.1.dedup_mode, "fields");
    let mixed_text = fs::read_to_string(&mixed.0[0]).unwrap();
    assert!(mixed_text.starts_with("WigleWifi-1.6"));
    assert!(mixed_text.contains(&COLUMNS_16.join(",")));

    let pig = merge_split(&[p1], &out, "pig", 15 * 1024 * 1024, "lines", false, 6).unwrap();
    assert_eq!(pig.1.num_parts, 1);
    assert_eq!(pig.1.kept_rows, 2);
    assert_eq!(pig.1.device, "piglet");
}

#[test]
fn merge_split_and_gzip() {
    let out = temp_dir();
    let inputs = [samples().join("marauder1.csv"), samples().join("marauder2.csv")];
    let (parts, stats) = merge_split(&inputs, &out, "run", 220, "lines", false, 6).unwrap();
    assert!(stats.num_parts >= 2);
    let mut rows = 0;
    for part in &parts {
        let text = fs::read_to_string(part).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert!(lines[0].starts_with("WigleWifi-"));
        assert!(lines[1].starts_with("MAC"));
        rows += lines.len() - 2;
    }
    assert_eq!(rows as u64, stats.kept_rows);

    let (gz_parts, gz) = merge_split(&inputs, &out, "gz", 55 * 1024 * 1024, "lines", true, 1).unwrap();
    assert!(gz.gzip);
    assert!(gz_parts[0].to_string_lossy().ends_with(".csv.gz"));
    let file = fs::File::open(&gz_parts[0]).unwrap();
    let mut decoder = flate2::read::GzDecoder::new(file);
    let mut text = String::new();
    use std::io::Read;
    decoder.read_to_string(&mut text).unwrap();
    assert!(text.starts_with("WigleWifi-"));
    assert_eq!(text.lines().count() as u64 - 2, gz.kept_rows);
}

#[test]
fn meta_atomic_and_checksums() {
    let dir = temp_dir();
    let meta = serde_json::json!({"stamp": "x", "parts": ["a.csv.gz"], "upload_complete": false});
    update_meta(&dir, &meta).unwrap();
    assert_eq!(load_meta(&dir).unwrap()["stamp"], "x");
    assert!(!dir.join("meta.json.tmp").exists());

    let src = samples().join("marauder1.csv");
    let dest = dir.join("sources/marauder1.csv");
    let sum = copy_source(&src, &dest).unwrap();
    let recorded = serde_json::json!({
        "sources": ["marauder1.csv"],
        "source_checksums": {"marauder1.csv": {"size": sum.size, "sha256": sum.sha256}},
        "upload_complete": false
    });
    assert!(checksums_match(&dir, &recorded));
    fs::write(&dest, b"short").unwrap();
    assert!(!checksums_match(&dir, &recorded));

    let legacy = serde_json::json!({"sources": ["marauder1.csv"], "upload_complete": false});
    fs::copy(&src, &dest).unwrap();
    assert!(checksums_match(&dir, &legacy));
    assert!(sha256_file(&src).unwrap().size > 0);
}

#[test]
fn recovery_paths() {
    let local = temp_dir();
    let card = temp_dir();
    fs::copy(samples().join("wardrive_0.log"), card.join("wardrive_0.log")).unwrap();
    let run = local.join("marauder/20260101-000000");
    fs::create_dir_all(run.join("sources")).unwrap();
    update_meta(
        &run,
        &serde_json::json!({
            "stamp": "20260101-000000",
            "device": "marauder",
            "sources": ["wardrive_0.log"],
            "card_stage": "copying",
            "upload_complete": false,
            "dry_run": false,
            "source_checksums": {"wardrive_0.log": {"size": 4, "sha256": "deadbeef"}}
        }),
    )
    .unwrap();
    fs::write(run.join("sources/wardrive_0.log"), b"nope").unwrap();

    let action = recover_one(&run, Some(&card), &["archive".into()], "archive");
    assert_eq!(action, RecoverAction::Queued(run.clone()));
    assert!(card.join("archive/20260101-000000/wardrive_0.log").exists());
    assert!(!card.join("wardrive_0.log").exists());

    let gone = local.join("marauder/20260101-000001");
    fs::create_dir_all(gone.join("sources")).unwrap();
    fs::write(gone.join("sources/wardrive_0.log"), b"partial").unwrap();
    update_meta(
        &gone,
        &serde_json::json!({
            "stamp": "20260101-000001",
            "sources": ["wardrive_0.log"],
            "card_stage": "copying",
            "dry_run": false,
            "source_checksums": {"wardrive_0.log": {"size": 99, "sha256": "abcd"}}
        }),
    )
    .unwrap();
    let action = recover_one(&gone, None, &[], "archive");
    assert_eq!(action, RecoverAction::Incomplete(gone.clone()));
    assert!(gone.join("sources/wardrive_0.log").exists());
    let meta = load_meta(&gone).unwrap();
    assert!(!run_is_pending(&meta, Some(&["wigle".into()]), 10));

    let copied = local.join("marauder/20260101-000002");
    fs::create_dir_all(copied.join("sources")).unwrap();
    let sum = copy_source(&samples().join("wardrive_0.log"), &copied.join("sources/wardrive_0.log")).unwrap();
    update_meta(
        &copied,
        &serde_json::json!({
            "stamp": "20260101-000002",
            "sources": ["wardrive_0.log"],
            "card_stage": "copied",
            "dry_run": false,
            "upload_complete": false,
            "source_checksums": {"wardrive_0.log": {"size": sum.size, "sha256": sum.sha256}}
        }),
    )
    .unwrap();
    let action = recover_one(&copied, None, &[], "archive");
    assert_eq!(action, RecoverAction::Queued(copied.clone()));
    assert!(copied.join("sources/wardrive_0.log").exists());
}

#[test]
fn stats_and_status_hide_secrets() {
    let dir = temp_dir();
    let archive = dir.join("archive");
    fs::create_dir_all(&archive).unwrap();
    update_meta(
        &archive.join("marauder/20260101-000000"),
        &serde_json::json!({
            "stamp": "20260101-000000",
            "device": "marauder",
            "stats": {"kept_rows": 100},
            "upload_complete": true,
            "parts": ["a.csv.gz"],
            "uploads": {"a.csv.gz": {"wigle": {"ok": true}}}
        }),
    )
    .unwrap();
    update_meta(
        &archive.join("piglet/20260102-000000"),
        &serde_json::json!({
            "stamp": "20260102-000000",
            "device": "piglet",
            "stats": {"kept_rows": 50},
            "upload_complete": false,
            "sources": ["p.csv"]
        }),
    )
    .unwrap();
    let cfg = write_cfg(
        &dir,
        &format!(
            "[archive]\nlocal_dir = {}\n[wigle]\napi_name = WigleUser\napi_token = SECRET_TOKEN\n[wdgowars]\napi_key =\n",
            archive.display()
        ),
    );
    let msg = build_message(&cfg);
    assert!(msg.contains("NETS 150"));
    assert!(msg.contains("RUNS 2"));
    assert!(msg.contains("LAST 50"));
    assert!(msg.contains("PENDING 1"));
    let status = render_status(&cfg);
    assert!(status.contains("WiGLE: configured"));
    assert!(status.contains("wdgowars: missing"));
    assert!(status.contains("20260102-000000"));
    assert!(status.contains("Last result:"));
    assert!(!status_contains_secret(&status, &cfg));
    assert!(!status.contains("SECRET_TOKEN"));
}

#[test]
fn config_check_and_blank_keys() {
    let dir = temp_dir();
    let archive = dir.join("archive");
    let cfg = write_cfg(
        &dir,
        &format!(
            "[archive]\nlocal_dir = {}\n[wigle]\napi_name =\napi_token =\n",
            archive.display()
        ),
    );
    let err = cfg.check_startup().unwrap_err();
    assert!(err.message.contains("archive directory is missing"));
    fs::create_dir_all(&archive).unwrap();
    cfg.check_startup().unwrap();
    let (allowed, message) = upload_gate(&cfg);
    assert!(!allowed);
    assert!(message.contains("no uploaders configured"));

    let bad = write_cfg(&dir, "[archive]\nlocal_dir = relative/path\n");
    let err = bad.check_startup().unwrap_err();
    assert!(err.message.contains("not usable"));

    let missing = dir.join("no-such-config.ini");
    let missing_cfg = Config::load_from(missing).unwrap();
    let err = missing_cfg.check_startup().unwrap_err();
    assert!(err.message.contains("not readable"));
}

#[test]
fn lsblk_and_diskutil_fixtures() {
    let raw = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lsblk.json"),
    )
    .unwrap();
    let data: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let parts = parse_lsblk(&data);
    let paths: Vec<_> = parts.iter().map(|p| p.path.as_str()).collect();
    assert!(paths.contains(&"/dev/sda1"));
    assert!(paths.contains(&"/dev/sdb1"));
    assert!(!paths.contains(&"/dev/mmcblk0p1"));
    assert!(!paths.contains(&"/dev/vda"));
    assert_eq!(format_size(512), "512B");
    assert!(format_size(2048).ends_with('K'));

    let plist = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/diskutil-external.plist"),
    )
    .unwrap();
    let mac = parse_diskutil_plist(&plist);
    assert!(mac.iter().any(|p| p.path == "/dev/disk4s1" && p.mountpoint == "/Volumes/WARDRIVE"));
    assert!(mac.iter().any(|p| p.path == "/dev/disk5s1" && !p.mounted()));
    assert!(!mac.iter().any(|p| p.path == "/dev/disk0"));
}

#[test]
fn present_card_is_selected_at_start() {
    let parts = parse_lsblk(&serde_json::from_str::<serde_json::Value>(&fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lsblk.json")).unwrap()).unwrap());
    let first = first_present(&parts).unwrap();
    assert_eq!(first.path, "/dev/sda1");
}

#[test]
fn clock_gate_blocks_bad_year() {
    let bad = FixedClock { year: 1970, ntp: None };
    assert!(!clock_is_sane(&bad));
    let good = FixedClock { year: 2026, ntp: Some(true) };
    assert!(clock_is_sane(&good));
    let unsynced = FixedClock { year: 2026, ntp: Some(false) };
    assert!(!clock_is_sane(&unsynced));
}

struct FakeUploader {
    name: String,
    ok: bool,
    calls: Mutex<Vec<String>>,
}

impl Uploader for FakeUploader {
    fn name(&self) -> &str {
        &self.name
    }
    fn upload(&self, path: &Path) -> UploadResult {
        self.calls
            .lock()
            .unwrap()
            .push(path.file_name().unwrap().to_string_lossy().into_owned());
        UploadResult {
            name: self.name.clone(),
            ok: self.ok,
            message: if self.ok { "ok".into() } else { "nope".into() },
            transid: None,
            status: Some(200),
            detail: serde_json::json!({}),
        }
    }
}

fn queue_cfg(archive: &Path, wigle: bool, wars: bool) -> Config {
    let dir = archive.parent().unwrap();
    write_cfg(
        dir,
        &format!(
            "[wigle]\nenabled = true\napi_name = {}\napi_token = {}\n[wdgowars]\nenabled = true\napi_key = {}\n[upload]\nrequired = wigle\nretries = 1\nmax_attempts = 10\nmax_upload_mb = 55\ngzip = true\ngzip_level = 1\n[archive]\nlocal_dir = {}\n[merge]\ndedup = lines\n",
            if wigle { "WigleUser" } else { "" },
            if wigle { "WigleToken" } else { "" },
            if wars { "WarsKey" } else { "" },
            archive.display()
        ),
    )
}

#[test]
fn backfill_uploads_only_new_service() {
    let dir = temp_dir();
    let archive = dir.join("archive");
    let run = archive.join("marauder/20260101-000000");
    fs::create_dir_all(&run).unwrap();
    let part = "wardrive_marauder_20260101-000000_part001.csv.gz";
    fs::write(run.join(part), b"gz").unwrap();
    update_meta(
        &run,
        &serde_json::json!({
            "stamp": "20260101-000000",
            "device": "marauder",
            "parts": [part],
            "sources": ["wardrive_0.log"],
            "uploads": {part: {"wdgowars": {"ok": true}}},
            "attempts": 10,
            "upload_complete": true,
            "dry_run": false
        }),
    )
    .unwrap();
    let cfg = queue_cfg(&archive, true, true);
    let wigle = Arc::new(FakeUploader { name: "wigle".into(), ok: true, calls: Mutex::new(Vec::new()) });
    let wars = Arc::new(FakeUploader { name: "wdgowars".into(), ok: true, calls: Mutex::new(Vec::new()) });
    let gate = Arc::new({
        let mut gate = ClockGate::new(Arc::new(FixedClock { year: 2026, ntp: None }));
        gate.attempts = 1;
        gate.pause = std::time::Duration::from_millis(1);
        gate
    });
    let queue = UploadQueue::with_uploaders(
        cfg,
        Arc::new(LogSink::default()),
        gate,
        vec![wigle.clone(), wars.clone()],
        std::time::Duration::from_millis(0),
    );
    queue.process_one(&run);
    assert!(wars.calls.lock().unwrap().is_empty());
    assert_eq!(wigle.calls.lock().unwrap().as_slice(), &[part.to_string()]);
    let meta = load_meta(&run).unwrap();
    assert_eq!(meta["uploads"][part]["wigle"]["ok"], true);
    assert_eq!(meta["uploader_attempts"]["wigle"], 1);
}

#[test]
fn clock_refusal_does_not_count_attempt() {
    let dir = temp_dir();
    let archive = dir.join("archive");
    let run = archive.join("marauder/20260101-000000");
    fs::create_dir_all(run.join("sources")).unwrap();
    fs::copy(samples().join("marauder1.csv"), run.join("sources/marauder1.csv")).unwrap();
    update_meta(
        &run,
        &serde_json::json!({
            "stamp": "20260101-000000",
            "device": "marauder",
            "sources": ["marauder1.csv"],
            "uploads": {},
            "attempts": 0,
            "upload_complete": false,
            "dry_run": false
        }),
    )
    .unwrap();
    let cfg = queue_cfg(&archive, true, false);
    let wigle = Arc::new(FakeUploader { name: "wigle".into(), ok: true, calls: Mutex::new(Vec::new()) });
    let mut gate = ClockGate::new(Arc::new(FixedClock { year: 1970, ntp: None }));
    gate.attempts = 1;
    gate.pause = std::time::Duration::from_millis(1);
    let queue = UploadQueue::with_uploaders(
        cfg,
        Arc::new(LogSink::default()),
        Arc::new(gate),
        vec![wigle.clone()],
        std::time::Duration::from_millis(0),
    );
    queue.process_one(&run);
    assert!(wigle.calls.lock().unwrap().is_empty());
    let meta = load_meta(&run).unwrap();
    assert_eq!(meta["attempts"], 0);
    assert_eq!(meta["upload_complete"], false);
}

#[test]
fn dry_run_not_pending_and_required_failure() {
    let dry = serde_json::json!({"dry_run": true, "upload_complete": false, "sources": ["a"]});
    assert!(!run_is_pending(&dry, Some(&["wigle".into()]), 10));

    let dir = temp_dir();
    let archive = dir.join("archive");
    let run = archive.join("marauder/20260101-000000");
    fs::create_dir_all(&run).unwrap();
    let part = "part.csv.gz";
    fs::write(run.join(part), b"gz").unwrap();
    update_meta(
        &run,
        &serde_json::json!({
            "stamp": "20260101-000000",
            "device": "marauder",
            "parts": [part],
            "sources": ["wardrive_0.log"],
            "uploads": {},
            "attempts": 0,
            "upload_complete": false
        }),
    )
    .unwrap();
    let cfg = queue_cfg(&archive, true, true);
    let wigle = Arc::new(FakeUploader { name: "wigle".into(), ok: false, calls: Mutex::new(Vec::new()) });
    let wars = Arc::new(FakeUploader { name: "wdgowars".into(), ok: true, calls: Mutex::new(Vec::new()) });
    let mut gate = ClockGate::new(Arc::new(FixedClock { year: 2026, ntp: None }));
    gate.attempts = 1;
    let sink = Arc::new(LogSink::default());
    let queue = UploadQueue::with_uploaders(
        cfg,
        sink.clone(),
        Arc::new(gate),
        vec![wigle, wars],
        std::time::Duration::from_millis(0),
    );
    queue.process_one(&run);
    assert_eq!(*sink.last_result.lock().unwrap(), "error");
}

#[test]
fn partial_credentials_succeed() {
    let dir = temp_dir();
    let archive = dir.join("archive");
    fs::create_dir_all(&archive).unwrap();
    let cfg = queue_cfg(&archive, false, true);
    let (allowed, message) = upload_gate(&cfg);
    assert!(allowed);
    assert!(message.contains("wigle"));
    assert!(message.contains("backfill"));

    let run = archive.join("marauder/20260101-000000");
    fs::create_dir_all(&run).unwrap();
    let part = "part.csv.gz";
    fs::write(run.join(part), b"gz").unwrap();
    update_meta(
        &run,
        &serde_json::json!({
            "stamp": "20260101-000000",
            "device": "marauder",
            "parts": [part],
            "sources": ["wardrive_0.log"],
            "uploads": {},
            "upload_complete": false
        }),
    )
    .unwrap();
    let wars = Arc::new(FakeUploader { name: "wdgowars".into(), ok: true, calls: Mutex::new(Vec::new()) });
    let mut gate = ClockGate::new(Arc::new(FixedClock { year: 2026, ntp: None }));
    gate.attempts = 1;
    let sink = Arc::new(LogSink::default());
    let queue = UploadQueue::with_uploaders(
        cfg,
        sink.clone(),
        Arc::new(gate),
        vec![wars.clone()],
        std::time::Duration::from_millis(0),
    );
    queue.process_one(&run);
    assert_eq!(wars.calls.lock().unwrap().len(), 1);
    assert_eq!(*sink.last_result.lock().unwrap(), "success");
}

#[test]
fn tui_dry_run_and_process_directory() {
    let card = temp_dir();
    fs::copy(samples().join("wardrive_0.log"), card.join("wardrive_0.log")).unwrap();
    let dir = temp_dir();
    let archive = dir.join("archive");
    fs::create_dir_all(&archive).unwrap();
    let cfg = write_cfg(
        &dir,
        &format!(
            "[archive]\nlocal_dir = {}\noncard_folder = archive\n[scan]\nexclude_dirs = archive,combined\n[merge]\ndedup = lines\n[upload]\ngzip = true\ngzip_level = 1\nmax_upload_mb = 55\n[wigle]\napi_name = WigleUser\napi_token = SECRET\n",
            archive.display()
        ),
    );
    let controller = Controller::new(cfg, None);
    controller.scan_path(&card);
    assert!(controller.state.lock().unwrap().preview.contains("1 file"));
    controller.process_path(&card, true).unwrap();
    assert!(card.join("wardrive_0.log").exists());
    controller.process_path(&card, false).unwrap();
    assert!(!card.join("wardrive_0.log").exists());
    assert!(card.join("archive").is_dir());
    assert!(controller.state.lock().unwrap().safe_message.contains("Safe to remove"));
}

#[test]
fn help_lists_commands() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wardrive-uploader"))
        .arg("--help")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    for flag in ["--tui", "--once", "--dry-run", "--test-display", "status"] {
        assert!(text.contains(flag), "missing {flag} in {text}");
    }
}

#[test]
fn http_uploaders_against_mock() {
    let server = MockServer::start();
    let file = samples().join("marauder1.csv");
    let wigle = WigleUploader::new("name", "token", true, 5, &format!("{}/wigle", server.base));
    let result = wigle.upload(&file);
    assert!(result.ok, "{}", result.message);
    let wars = WdgowarsUploader::new("abc", &format!("{}/wars", server.base), "file", 5, 0);
    let result = wars.upload(&file);
    assert!(result.ok, "{}", result.message);
    let seen = server.requests.lock().unwrap().clone();
    assert!(seen.iter().any(|req| req.contains("authorization: basic") || req.contains("Authorization: Basic") || req.to_ascii_lowercase().contains("authorization")));
    assert!(seen.iter().any(|req| req.contains("donate")));
    assert!(seen.iter().any(|req| req.to_ascii_lowercase().contains("x-api-key")));
    assert!(seen.iter().any(|req| req.contains("api_key")));
}

struct MockServer {
    base: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl MockServer {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                use std::io::{Read, Write};
                let mut buf = vec![0u8; 65536];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                seen.lock().unwrap().push(req.clone());
                let body = if req.contains("/wars") {
                    r#"{"success":true,"message":"wars ok"}"#
                } else {
                    r#"{"success":true,"message":"wigle ok","results":[{"transid":"t1"}]}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        Self {
            base: format!("http://{addr}"),
            requests,
        }
    }
}

#[test]
fn mac_safe_message() {
    assert_eq!(
        wardrive_uploader::platform::macos_safe_message(true),
        "SAFE TO REMOVE card"
    );
    assert_eq!(
        wardrive_uploader::platform::macos_safe_message(false),
        "card is not safe to remove yet"
    );
}
