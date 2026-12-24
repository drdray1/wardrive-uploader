//! Streaming WiGLE merge, dedup, and size-capped gzip parts.

use crate::discover::{detect_version, device_for_version, WIGLE_SIGNATURE};
use flate2::write::GzEncoder;
use flate2::Compression;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const COLUMNS_14: &[&str] = &[
    "MAC",
    "SSID",
    "AuthMode",
    "FirstSeen",
    "Channel",
    "RSSI",
    "CurrentLatitude",
    "CurrentLongitude",
    "AltitudeMeters",
    "AccuracyMeters",
    "Type",
];

pub const COLUMNS_16: &[&str] = &[
    "MAC",
    "SSID",
    "AuthMode",
    "FirstSeen",
    "Channel",
    "Frequency",
    "RSSI",
    "CurrentLatitude",
    "CurrentLongitude",
    "AltitudeMeters",
    "AccuracyMeters",
    "RCOIs",
    "MfgrId",
    "Type",
];

#[derive(Debug, Clone, Default)]
pub struct MergeStats {
    pub source_version: String,
    pub out_version: String,
    pub device: String,
    pub input_files: usize,
    pub dedup_mode: String,
    pub total_rows: u64,
    pub kept_rows: u64,
    pub duplicates_removed: u64,
    pub bytes: u64,
    pub num_parts: usize,
    pub gzip: bool,
    pub max_part_bytes: u64,
    pub oversize: bool,
}

struct Resolved {
    source_version: String,
    out_version: String,
    normalize_to: Option<String>,
    use_fields: bool,
    dedup: String,
    pre: String,
    col: String,
}

pub fn merge_split(
    paths: &[PathBuf],
    out_dir: &Path,
    base: &str,
    max_bytes: u64,
    dedup: &str,
    gzip_out: bool,
    compresslevel: u32,
) -> Result<(Vec<PathBuf>, MergeStats), String> {
    if paths.is_empty() {
        return Err("no input files to merge".into());
    }
    let started = Instant::now();
    let info = resolve(paths, None, dedup);
    let mut writer = PartWriter::new(
        out_dir,
        base,
        &[info.pre.clone(), info.col.clone()],
        max_bytes,
        gzip_out,
        compresslevel,
    )?;
    let (total, kept) = stream(paths, &info, |line| writer.write_line(line))?;
    writer.close()?;
    if writer.parts.is_empty() {
        writer.open_new()?;
        writer.close()?;
    }
    let sizes: Vec<u64> = writer
        .parts
        .iter()
        .map(|path| fs::metadata(path).map(|m| m.len()).unwrap_or(0))
        .collect();
    let stats = MergeStats {
        source_version: info.source_version.clone(),
        out_version: info.out_version.clone(),
        device: device_for_version(Some(&info.source_version)).to_string(),
        input_files: paths.len(),
        dedup_mode: info.dedup.clone(),
        total_rows: total,
        kept_rows: kept,
        duplicates_removed: total.saturating_sub(kept),
        bytes: sizes.iter().sum(),
        num_parts: writer.parts.len(),
        gzip: gzip_out,
        max_part_bytes: sizes.iter().copied().max().unwrap_or(0),
        oversize: sizes.iter().any(|size| *size > max_bytes),
    };
    log::info!(
        "merged {} files -> {}/{} rows into {} part(s) in {:.1}s",
        stats.input_files,
        stats.kept_rows,
        stats.total_rows,
        stats.num_parts,
        started.elapsed().as_secs_f64()
    );
    Ok((writer.parts, stats))
}

fn resolve(paths: &[PathBuf], mut normalize_to: Option<String>, dedup: &str) -> Resolved {
    let mut versions: Vec<String> = paths.iter().filter_map(|p| detect_version(p)).collect();
    versions.sort();
    versions.dedup();
    if versions.len() > 1 {
        log::warn!("multiple WiGLE versions on one card; normalizing to 1.6");
        normalize_to = Some("1.6".into());
    }
    let source_version = versions.first().cloned().unwrap_or_else(|| "1.6".into());
    let out_version = normalize_to.clone().unwrap_or_else(|| source_version.clone());
    let use_fields = normalize_to.is_some() || dedup == "fields";

    let mut pre = None;
    let mut col = None;
    for path in paths {
        if let Some((raw_pre, raw_col)) = read_header(path) {
            pre = Some(raw_pre);
            col = Some(raw_col);
            break;
        }
    }
    let default_col = if out_version == "1.6" {
        format!("{}\r\n", COLUMNS_16.join(","))
    } else {
        format!("{}\r\n", COLUMNS_14.join(","))
    };
    let mut pre = pre.unwrap_or_else(|| format!("WigleWifi-{out_version}\r\n"));
    let mut col = col.filter(|c| !c.is_empty()).unwrap_or_else(|| default_col.clone());
    if use_fields {
        let mut parts: Vec<&str> = pre.trim_end_matches(['\r', '\n']).split(',').collect();
        let version_token = format!("WigleWifi-{out_version}");
        if parts.is_empty() {
            pre = format!("{version_token}\r\n");
        } else {
            parts[0] = &version_token;
            pre = format!("{}\r\n", parts.join(","));
        }
        col = default_col;
    }
    Resolved {
        source_version,
        out_version,
        normalize_to,
        use_fields,
        dedup: if use_fields {
            "fields".into()
        } else {
            dedup.to_string()
        },
        pre: ensure_nl(&pre),
        col: ensure_nl(&col),
    }
}

fn read_header(path: &Path) -> Option<(String, String)> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut pre = String::new();
    let mut col = String::new();
    reader.read_line(&mut pre).ok()?;
    reader.read_line(&mut col).ok()?;
    if !pre.starts_with(WIGLE_SIGNATURE) {
        return None;
    }
    Some((pre, col))
}

fn stream(
    paths: &[PathBuf],
    info: &Resolved,
    mut emit: impl FnMut(&str) -> Result<(), String>,
) -> Result<(u64, u64), String> {
    let mut total = 0;
    let mut kept = 0;
    if info.use_fields {
        let mut seen = HashSet::new();
        for path in paths {
            let version = detect_version(path);
            for mut row in read_rows(path)? {
                total += 1;
                if info.normalize_to.as_deref() == Some("1.6") && version.as_deref() == Some("1.4") {
                    row = row_14_to_16(&row);
                }
                let key = dedup_key(&row);
                if !seen.insert(key) {
                    continue;
                }
                emit(&row_to_line(&row))?;
                kept += 1;
            }
        }
        return Ok((total, kept));
    }

    let do_dedup = info.dedup != "none";
    let mut seen = HashSet::new();
    for path in paths {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(err) => {
                log::error!("cannot read {}: {err}", path.display());
                continue;
            }
        };
        let mut reader = BufReader::new(file);
        let mut skip = String::new();
        let _ = reader.read_line(&mut skip);
        skip.clear();
        let _ = reader.read_line(&mut skip);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(err) => return Err(err.to_string()),
            }
            if line.trim().is_empty() {
                continue;
            }
            total += 1;
            if do_dedup {
                let key = line.trim_end_matches(['\n', '\r']).to_string();
                if !seen.insert(key) {
                    continue;
                }
            }
            emit(&ensure_nl(&line))?;
            kept += 1;
        }
    }
    Ok((total, kept))
}

fn read_rows(path: &Path) -> Result<Vec<Vec<String>>, String> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_path(path)
        .map_err(|err| err.to_string())?;
    let mut rows = Vec::new();
    for (index, record) in reader.records().enumerate() {
        let record = record.map_err(|err| err.to_string())?;
        if index < 2 {
            continue;
        }
        let row: Vec<String> = record.iter().map(str::to_string).collect();
        if row.iter().any(|cell| !cell.trim().is_empty()) {
            rows.push(row);
        }
    }
    Ok(rows)
}

fn row_14_to_16(row: &[String]) -> Vec<String> {
    let mut padded = row.to_vec();
    padded.resize(COLUMNS_14.len(), String::new());
    vec![
        padded[0].clone(),
        padded[1].clone(),
        padded[2].clone(),
        padded[3].clone(),
        padded[4].clone(),
        String::new(),
        padded[5].clone(),
        padded[6].clone(),
        padded[7].clone(),
        padded[8].clone(),
        padded[9].clone(),
        String::new(),
        String::new(),
        padded[10].clone(),
    ]
}

fn dedup_key(row: &[String]) -> (String, String) {
    let mac = row.first().map(|s| s.trim().to_ascii_uppercase()).unwrap_or_default();
    let seen = row.get(3).map(|s| s.trim().to_string()).unwrap_or_default();
    (mac, seen)
}

fn row_to_line(row: &[String]) -> String {
    let mut writer = csv::Writer::from_writer(Vec::new());
    let _ = writer.write_record(row);
    let bytes = writer.into_inner().unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn ensure_nl(line: &str) -> String {
    if line.ends_with('\n') {
        line.to_string()
    } else {
        format!("{line}\n")
    }
}

struct PartWriter {
    out_dir: PathBuf,
    base: String,
    header: Vec<Vec<u8>>,
    header_bytes: u64,
    max_bytes: u64,
    gzip_out: bool,
    compresslevel: u32,
    parts: Vec<PathBuf>,
    raw: Option<File>,
    plain: Option<File>,
    gzip: Option<GzEncoder<File>>,
    bytes: u64,
    since_check: u32,
    has_data: bool,
    idx: u32,
}

impl PartWriter {
    fn new(
        out_dir: &Path,
        base: &str,
        header: &[String],
        max_bytes: u64,
        gzip_out: bool,
        compresslevel: u32,
    ) -> Result<Self, String> {
        let header: Vec<Vec<u8>> = header.iter().map(|line| line.as_bytes().to_vec()).collect();
        let header_bytes = header.iter().map(|line| line.len() as u64).sum();
        Ok(Self {
            out_dir: out_dir.to_path_buf(),
            base: base.to_string(),
            header,
            header_bytes,
            max_bytes,
            gzip_out,
            compresslevel,
            parts: Vec::new(),
            raw: None,
            plain: None,
            gzip: None,
            bytes: 0,
            since_check: 0,
            has_data: false,
            idx: 0,
        })
    }

    fn open_new(&mut self) -> Result<(), String> {
        self.idx += 1;
        let ext = if self.gzip_out { ".csv.gz" } else { ".csv" };
        let path = self
            .out_dir
            .join(format!("{}_part{:03}{ext}", self.base, self.idx));
        let file = File::create(&path).map_err(|err| err.to_string())?;
        if self.gzip_out {
            let mut encoder = GzEncoder::new(file, Compression::new(self.compresslevel));
            for line in &self.header {
                encoder.write_all(line).map_err(|err| err.to_string())?;
            }
            self.gzip = Some(encoder);
        } else {
            let mut file = file;
            for line in &self.header {
                file.write_all(line).map_err(|err| err.to_string())?;
            }
            self.plain = Some(file);
        }
        self.bytes = self.header_bytes;
        self.since_check = 0;
        self.has_data = false;
        self.parts.push(path);
        Ok(())
    }

    fn compressed_size(&mut self) -> Result<u64, String> {
        if let Some(encoder) = self.gzip.as_mut() {
            encoder.flush().map_err(|err| err.to_string())?;
            encoder.get_ref().sync_all().ok();
            let path = self.parts.last().unwrap();
            return fs::metadata(path).map(|m| m.len()).map_err(|err| err.to_string());
        }
        Ok(self.bytes)
    }

    fn should_roll(&mut self, nbytes: u64) -> Result<bool, String> {
        if !self.has_data {
            return Ok(false);
        }
        if self.gzip_out {
            self.since_check += 1;
            if self.since_check < 4000 {
                return Ok(false);
            }
            self.since_check = 0;
            return Ok(self.compressed_size()? >= self.max_bytes);
        }
        Ok(self.bytes + nbytes > self.max_bytes)
    }

    fn write_line(&mut self, line: &str) -> Result<(), String> {
        let data = line.as_bytes();
        if self.gzip.is_none() && self.plain.is_none() {
            self.open_new()?;
        } else if self.should_roll(data.len() as u64)? {
            self.close()?;
            self.open_new()?;
        }
        if let Some(encoder) = self.gzip.as_mut() {
            encoder.write_all(data).map_err(|err| err.to_string())?;
        } else if let Some(file) = self.plain.as_mut() {
            file.write_all(data).map_err(|err| err.to_string())?;
        }
        self.bytes += data.len() as u64;
        self.has_data = true;
        Ok(())
    }

    fn close(&mut self) -> Result<(), String> {
        if let Some(encoder) = self.gzip.take() {
            encoder.finish().map_err(|err| err.to_string())?;
        }
        if let Some(mut file) = self.plain.take() {
            file.flush().map_err(|err| err.to_string())?;
        }
        self.raw = None;
        Ok(())
    }
}
