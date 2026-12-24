//! WiGLE and wdgowars uploaders. Failures are returned, not raised.

use crate::config::Config;
use crate::pending::SKIP_NOTE;
use reqwest::blocking::{multipart, Client};
use serde_json::{json, Value};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct UploadResult {
    pub name: String,
    pub ok: bool,
    pub message: String,
    pub transid: Option<String>,
    pub status: Option<u16>,
    pub detail: Value,
}

impl UploadResult {
    pub fn as_json(&self) -> Value {
        json!({
            "uploader": self.name,
            "ok": self.ok,
            "message": self.message,
            "transid": self.transid,
            "status": self.status,
            "detail": self.detail,
        })
    }
}

pub trait Uploader: Send + Sync {
    fn name(&self) -> &str;
    fn upload(&self, path: &Path) -> UploadResult;
}

pub struct WigleUploader {
    pub url: String,
    api_name: String,
    api_token: String,
    donate: bool,
    client: Client,
}

impl WigleUploader {
    pub fn new(api_name: &str, api_token: &str, donate: bool, timeout: u64, url: &str) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(timeout.max(1)))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            url: url.to_string(),
            api_name: api_name.to_string(),
            api_token: api_token.to_string(),
            donate,
            client,
        }
    }
}

impl Uploader for WigleUploader {
    fn name(&self) -> &str {
        "wigle"
    }

    fn upload(&self, path: &Path) -> UploadResult {
        let fname = file_name(path);
        let bytes = match read_file(path) {
            Ok(bytes) => bytes,
            Err(err) => return fail("wigle", &err),
        };
        let part = multipart::Part::bytes(bytes)
            .file_name(fname.clone())
            .mime_str(content_type(&fname))
            .unwrap_or_else(|_| multipart::Part::bytes(Vec::new()));
        let form = multipart::Form::new()
            .part("file", part)
            .text("donate", if self.donate { "true" } else { "false" });
        match self
            .client
            .post(&self.url)
            .basic_auth(&self.api_name, Some(&self.api_token))
            .header("Accept", "application/json")
            .multipart(form)
            .send()
        {
            Ok(resp) => parse_wigle(resp),
            Err(err) => fail("wigle", &err.to_string()),
        }
    }
}

pub struct WdgowarsUploader {
    pub endpoint: String,
    api_key: String,
    field: String,
    min_interval: Duration,
    last: Mutex<Option<Instant>>,
    client: Client,
}

impl WdgowarsUploader {
    pub fn new(api_key: &str, endpoint: &str, field: &str, timeout: u64, min_interval: u64) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(timeout.max(1)))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            endpoint: endpoint.to_string(),
            api_key: api_key.to_string(),
            field: field.to_string(),
            min_interval: Duration::from_secs(min_interval),
            last: Mutex::new(None),
            client,
        }
    }

    fn cooldown(&self) {
        let mut last = self.last.lock().unwrap();
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < self.min_interval {
                let wait = self.min_interval - elapsed;
                log::info!("wdgowars cooldown: waiting {}s", wait.as_secs());
                thread::sleep(wait);
            }
        }
        *last = Some(Instant::now());
    }
}

impl Uploader for WdgowarsUploader {
    fn name(&self) -> &str {
        "wdgowars"
    }

    fn upload(&self, path: &Path) -> UploadResult {
        self.cooldown();
        let fname = file_name(path);
        let bytes = match read_file(path) {
            Ok(bytes) => bytes,
            Err(err) => return fail("wdgowars", &err),
        };
        let part = multipart::Part::bytes(bytes)
            .file_name(fname.clone())
            .mime_str(content_type(&fname))
            .unwrap_or_else(|_| multipart::Part::bytes(Vec::new()));
        let form = multipart::Form::new()
            .part(self.field.clone(), part)
            .text("api_key", self.api_key.clone());
        match self
            .client
            .post(&self.endpoint)
            .header("Accept", "application/json")
            .header("X-API-Key", &self.api_key)
            .multipart(form)
            .send()
        {
            Ok(resp) => parse_wdgowars(resp),
            Err(err) => fail("wdgowars", &err.to_string()),
        }
    }
}

pub fn upload_with_retry(uploader: &dyn Uploader, path: &Path, retries: u32) -> UploadResult {
    let mut last = fail(uploader.name(), "no attempts made");
    let retries = retries.max(1);
    for attempt in 1..=retries {
        let result = uploader.upload(path);
        if result.ok {
            log::info!(
                "{} upload ok (attempt {attempt}): {}",
                uploader.name(),
                result.message
            );
            return result;
        }
        log::warn!(
            "{} upload failed (attempt {attempt}/{retries}): {}",
            uploader.name(),
            result.message
        );
        last = result;
        if attempt < retries {
            thread::sleep(Duration::from_secs(5 * attempt as u64));
        }
    }
    last
}

pub fn build_uploaders(cfg: &Config) -> Vec<Box<dyn Uploader>> {
    let timeout = cfg.getint("upload", "timeout").max(1) as u64;
    let mut uploaders: Vec<Box<dyn Uploader>> = Vec::new();
    if cfg.getbool("wigle", "enabled") {
        let name = cfg.get("wigle", "api_name");
        let token = cfg.get("wigle", "api_token");
        if !name.is_empty() && !token.is_empty() {
            uploaders.push(Box::new(WigleUploader::new(
                &name,
                &token,
                cfg.getbool("wigle", "donate"),
                timeout,
                "https://api.wigle.net/api/v2/file/upload",
            )));
        } else {
            log::warn!("wigle enabled but api_name/api_token missing - {SKIP_NOTE}");
        }
    }
    if cfg.getbool("wdgowars", "enabled") {
        let key = cfg.get("wdgowars", "api_key");
        if !key.is_empty() {
            uploaders.push(Box::new(WdgowarsUploader::new(
                &key,
                &cfg.get("wdgowars", "endpoint"),
                &cfg.get("wdgowars", "field"),
                timeout,
                cfg.getint("wdgowars", "min_interval_seconds").max(0) as u64,
            )));
        } else {
            log::warn!("wdgowars enabled but api_key missing - {SKIP_NOTE}");
        }
    }
    uploaders
}

fn parse_wigle(resp: reqwest::blocking::Response) -> UploadResult {
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    let mut ok = false;
    let mut message = format!("HTTP {}", status.as_u16());
    let mut transid = None;
    let mut detail = json!({});
    if let Ok(body) = serde_json::from_str::<Value>(&text) {
        ok = body.get("success").and_then(Value::as_bool).unwrap_or(false);
        if let Some(msg) = body.get("message").and_then(Value::as_str) {
            message = msg.to_string();
        }
        detail = detail_fields(&body);
        if let Some(results) = body.get("results").and_then(Value::as_array) {
            if let Some(first) = results.first() {
                transid = first
                    .get("transid")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
        }
        if transid.is_none() {
            transid = body
                .get("transid")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    } else {
        message = text.chars().take(200).collect();
    }
    UploadResult {
        name: "wigle".into(),
        ok: ok && status.is_success(),
        message,
        transid,
        status: Some(status.as_u16()),
        detail,
    }
}

fn parse_wdgowars(resp: reqwest::blocking::Response) -> UploadResult {
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    let mut ok = status.is_success();
    let mut message = format!("HTTP {}", status.as_u16());
    let mut detail = json!({});
    if let Ok(body) = serde_json::from_str::<Value>(&text) {
        if body.is_object() {
            ok = body
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(status.is_success());
            if let Some(msg) = body.get("message").and_then(Value::as_str) {
                message = msg.to_string();
            }
            let nested = body.get("result").unwrap_or(&body);
            detail = detail_fields(nested);
        }
    }
    UploadResult {
        name: "wdgowars".into(),
        ok,
        message,
        transid: None,
        status: Some(status.as_u16()),
        detail,
    }
}

fn detail_fields(body: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in [
        "imported",
        "captured",
        "updated",
        "duplicates",
        "no_gps",
        "bad_rows",
        "results",
    ] {
        if let Some(value) = body.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }
    Value::Object(out)
}

fn content_type(fname: &str) -> &'static str {
    if fname.ends_with(".gz") {
        "application/gzip"
    } else {
        "text/csv"
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "upload.csv".into())
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|err| err.to_string())?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).map_err(|err| err.to_string())?;
    Ok(buf)
}

fn fail(name: &str, message: &str) -> UploadResult {
    UploadResult {
        name: name.to_string(),
        ok: false,
        message: message.to_string(),
        transid: None,
        status: None,
        detail: json!({}),
    }
}
