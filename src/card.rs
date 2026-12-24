//! Shared card stage: copy, checksum, archive originals, then release the card.

use crate::archive::{
    archive_on_card, checksum_map, copy_source, prune_local_archive, update_meta, utc_stamp,
};
use crate::config::Config;
use crate::discover::{detect_version, device_for_version, discover};
use crate::display::StatusSink;
use crate::merge::merge_split;
use crate::recover::matching_run;
use serde_json::json;
use std::path::{Path, PathBuf};

pub struct CardResult {
    pub archive_dir: PathBuf,
    pub device: String,
    pub stamp: String,
    pub dry_run: bool,
}

pub fn process_card(
    cfg: &Config,
    display: &dyn StatusSink,
    mountpoint: &Path,
    devnode: &str,
    dry_run: bool,
) -> Result<Option<CardResult>, String> {
    display.set_state("scanning", None);
    let exclude = cfg.getlist("scan", "exclude_dirs");
    let sources = discover(mountpoint, &exclude);
    if sources.is_empty() {
        log::info!("no WiGLE CSVs found on {devnode}");
        display.set_state("none", None);
        return Ok(None);
    }
    if !dry_run {
        if let Some(existing) = matching_run(Path::new(&cfg.local_dir()), &sources) {
            log::info!(
                "card matches existing run {}; not copying again",
                existing.display()
            );
            let stamp = existing
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let folder = cfg.get("archive", "oncard_folder");
            let _ = archive_on_card(&sources, mountpoint, &folder, &stamp);
            return Ok(Some(CardResult {
                archive_dir: existing,
                device: "existing".into(),
                stamp,
                dry_run: false,
            }));
        }
    }

    let version = detect_version(&sources[0]);
    let device = device_for_version(version.as_deref()).to_string();
    let stamp = utc_stamp();
    let local_dir = PathBuf::from(cfg.local_dir());
    let archive_dir = local_dir.join(&device).join(&stamp);
    let mut meta = json!({
        "stamp": stamp,
        "device": device,
        "devnode": devnode,
        "sources": sources.iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect::<Vec<_>>(),
        "uploads": [],
        "attempts": 0,
        "upload_complete": false,
        "required": cfg.getlist("upload", "required"),
        "dry_run": dry_run,
        "card_stage": "copying",
        "card_mount": mountpoint.to_string_lossy(),
    });
    update_meta(&archive_dir, &meta)?;
    display.set_state("copying", None);

    let mut records = Vec::new();
    for src in &sources {
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dest = archive_dir.join("sources").join(&name);
        let sum = copy_source(src, &dest)?;
        records.push((name, sum));
        meta["source_checksums"] = checksum_map(&records);
        update_meta(&archive_dir, &meta)?;
    }
    meta["card_stage"] = json!("copied");
    update_meta(&archive_dir, &meta)?;

    prune_local_archive(
        &local_dir,
        cfg.getint("archive", "retention_runs"),
        cfg.getint("archive", "retention_mb"),
    );

    if !dry_run {
        let folder = cfg.get("archive", "oncard_folder");
        archive_on_card(&sources, mountpoint, &folder, &stamp)?;
        meta["card_stage"] = json!("archived");
        update_meta(&archive_dir, &meta)?;
    }

    if dry_run {
        display.set_state("merging", None);
        let base = format!("wardrive_{device}_{stamp}");
        let max_bytes = (cfg.getint("upload", "max_upload_mb").max(1) as u64) * 1024 * 1024;
        let copied: Vec<PathBuf> = records
            .iter()
            .map(|(name, _)| archive_dir.join("sources").join(name))
            .collect();
        let (parts, stats) = merge_split(
            &copied,
            &archive_dir,
            &base,
            max_bytes,
            &cfg.get("merge", "dedup"),
            cfg.getbool("upload", "gzip"),
            cfg.gzip_level(),
        )?;
        meta["parts"] = json!(parts
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect::<Vec<_>>());
        meta["stats"] = json!({"kept_rows": stats.kept_rows, "num_parts": stats.num_parts});
        meta["card_stage"] = json!("released");
        update_meta(&archive_dir, &meta)?;
        display.set_result("success", &[]);
    }

    Ok(Some(CardResult {
        archive_dir,
        device,
        stamp,
        dry_run,
    }))
}

pub fn mark_released(archive_dir: &Path) {
    if let Some(mut meta) = crate::archive::load_meta(archive_dir) {
        meta["card_stage"] = json!("released");
        let _ = update_meta(archive_dir, &meta);
    }
}
