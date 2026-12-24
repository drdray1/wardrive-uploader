//! INI configuration compatible with the existing Python config files.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONFIG_PATH: &str = "/etc/wardrive-uploader/config.ini";

#[derive(Debug, Clone)]
pub struct Config {
    pub path: PathBuf,
    pub file_present: bool,
    values: HashMap<(String, String), String>,
}

#[derive(Debug)]
pub struct ConfigError {
    pub message: String,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    pub fn load() -> Result<Self, ConfigError> {
        Self::load_from(resolve_config_path())
    }

    pub fn load_from(path: PathBuf) -> Result<Self, ConfigError> {
        let mut values = defaults();
        let file_present = path.exists();
        if file_present {
            let text = fs::read_to_string(&path).map_err(|err| ConfigError {
                message: format!(
                    "config file is not readable: {} ({err})",
                    path.display()
                ),
            })?;
            parse_ini(&text, &mut values);
        }
        Ok(Self {
            path,
            file_present,
            values,
        })
    }

    pub fn get(&self, section: &str, key: &str) -> String {
        self.values
            .get(&(section.to_string(), key.to_string()))
            .cloned()
            .unwrap_or_default()
    }

    pub fn getbool(&self, section: &str, key: &str) -> bool {
        parse_bool(&self.get(section, key)).unwrap_or(false)
    }

    pub fn getint(&self, section: &str, key: &str) -> i64 {
        self.get(section, key).trim().parse::<i64>().unwrap_or(0)
    }

    pub fn getlist(&self, section: &str, key: &str) -> Vec<String> {
        self.get(section, key)
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect()
    }

    pub fn gzip_level(&self) -> u32 {
        let level = self.getint("upload", "gzip_level");
        if level <= 0 {
            6
        } else {
            level as u32
        }
    }

    pub fn retries(&self) -> u32 {
        let retries = self.getint("upload", "retries");
        if retries <= 0 {
            3
        } else {
            retries as u32
        }
    }

    pub fn max_attempts(&self) -> i64 {
        let attempts = self.getint("upload", "max_attempts");
        if attempts <= 0 {
            10
        } else {
            attempts
        }
    }

    pub fn brightness(&self) -> u8 {
        let value = self.getint("display", "brightness");
        if value <= 0 {
            128
        } else {
            value.clamp(0, 255) as u8
        }
    }

    pub fn local_dir(&self) -> String {
        self.get("archive", "local_dir")
    }

    /// Fail before any card or upload work when paths or the secrets file are unusable.
    pub fn check_startup(&self) -> Result<(), ConfigError> {
        if self.file_present {
            fs::File::open(&self.path).map_err(|err| ConfigError {
                message: format!(
                    "config file is not readable: {} ({err})",
                    self.path.display()
                ),
            })?;
        } else if self.path != Path::new(DEFAULT_CONFIG_PATH) {
            return Err(ConfigError {
                message: format!("config file is not readable: {}", self.path.display()),
            });
        }

        let local_dir = self.local_dir();
        if local_dir.trim().is_empty() {
            return Err(ConfigError {
                message: "archive directory path is empty: archive.local_dir".to_string(),
            });
        }
        let path = Path::new(&local_dir);
        if !path.is_absolute() {
            return Err(ConfigError {
                message: format!("archive directory path is not usable: {local_dir}"),
            });
        }
        if !path.is_dir() {
            return Err(ConfigError {
                message: format!("archive directory is missing: {local_dir}"),
            });
        }
        Ok(())
    }
}

pub fn user_config_path() -> PathBuf {
    let home = env::var_os("HOME").unwrap_or_default();
    PathBuf::from(home).join(".config/wardrive-uploader/config.ini")
}

pub fn resolve_config_path() -> PathBuf {
    if let Some(explicit) = env::var_os("WARDRIVE_CONFIG") {
        return PathBuf::from(explicit);
    }
    let system = PathBuf::from(DEFAULT_CONFIG_PATH);
    if system.exists() {
        return system;
    }
    let user = user_config_path();
    if user.exists() {
        return user;
    }
    system
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "0" | "no" | "false" | "off" => Some(false),
        _ => None,
    }
}

fn parse_ini(text: &str, values: &mut HashMap<(String, String), String>) {
    let mut section = String::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            values.insert(
                (section.clone(), key.trim().to_string()),
                value.trim().to_string(),
            );
        }
    }
}

fn defaults() -> HashMap<(String, String), String> {
    let mut values = HashMap::new();
    let mut set = |section: &str, key: &str, value: &str| {
        values.insert((section.to_string(), key.to_string()), value.to_string());
    };
    set("wigle", "enabled", "true");
    set("wigle", "api_name", "");
    set("wigle", "api_token", "");
    set("wigle", "donate", "true");
    set("wdgowars", "enabled", "true");
    set("wdgowars", "api_key", "");
    set("wdgowars", "endpoint", "https://wdgwars.pl/api/upload-csv");
    set("wdgowars", "field", "file");
    set("wdgowars", "min_interval_seconds", "60");
    set("upload", "required", "wigle");
    set("upload", "retries", "3");
    set("upload", "max_attempts", "10");
    set("upload", "timeout", "120");
    set("upload", "max_upload_mb", "55");
    set("upload", "gzip", "true");
    set("upload", "gzip_level", "6");
    set("archive", "oncard_folder", "archive");
    set("archive", "local_dir", "/var/lib/wardrive-uploader/archive");
    set("archive", "retention_runs", "0");
    set("archive", "retention_mb", "500");
    set("scan", "exclude_dirs", "archive,combined");
    set("merge", "dedup", "lines");
    set("stats", "enabled", "true");
    set("stats", "refresh_minutes", "15");
    set("display", "brightness", "64");
    set("display", "rotate", "0");
    values
}

pub fn ensure_readable(path: &Path) -> io::Result<()> {
    fs::File::open(path).map(|_| ())
}
