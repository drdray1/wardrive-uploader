//! Which archive runs still need an upload, and which uploaders are configured.

use crate::config::Config;
use serde_json::Value;

pub const SKIP_NOTE: &str =
    "skipping; archived runs backfill automatically once credentials are added";

pub fn configured_uploader_names(cfg: &Config) -> Vec<String> {
    let mut names = Vec::new();
    if cfg.getbool("wigle", "enabled")
        && !cfg.get("wigle", "api_name").is_empty()
        && !cfg.get("wigle", "api_token").is_empty()
    {
        names.push("wigle".into());
    }
    if cfg.getbool("wdgowars", "enabled") && !cfg.get("wdgowars", "api_key").is_empty() {
        names.push("wdgowars".into());
    }
    names
}

pub fn skipped_uploader_names(cfg: &Config) -> Vec<String> {
    let mut skipped = Vec::new();
    if cfg.getbool("wigle", "enabled")
        && (cfg.get("wigle", "api_name").is_empty() || cfg.get("wigle", "api_token").is_empty())
    {
        skipped.push("wigle".into());
    }
    if cfg.getbool("wdgowars", "enabled") && cfg.get("wdgowars", "api_key").is_empty() {
        skipped.push("wdgowars".into());
    }
    skipped
}

pub fn upload_gate(cfg: &Config) -> (bool, String) {
    let names = configured_uploader_names(cfg);
    let skipped = skipped_uploader_names(cfg);
    if names.is_empty() {
        return (
            false,
            "no uploaders configured (add WiGLE or wdgowars API keys)".into(),
        );
    }
    if !skipped.is_empty() {
        return (
            true,
            format!(
                "skipping unconfigured uploader(s): {} - {SKIP_NOTE}",
                skipped.join(", ")
            ),
        );
    }
    (true, String::new())
}

pub fn credential_label(cfg: &Config, service: &str) -> &'static str {
    let enabled = cfg.getbool(service, "enabled");
    if !enabled {
        return "disabled";
    }
    let configured = match service {
        "wigle" => !cfg.get("wigle", "api_name").is_empty() && !cfg.get("wigle", "api_token").is_empty(),
        "wdgowars" => !cfg.get("wdgowars", "api_key").is_empty(),
        _ => false,
    };
    if configured {
        "configured"
    } else {
        "missing"
    }
}

fn uploads_map(meta: &Value) -> Option<&serde_json::Map<String, Value>> {
    meta.get("uploads").and_then(Value::as_object)
}

pub fn uploader_seen(meta: &Value, name: &str) -> bool {
    let Some(uploads) = uploads_map(meta) else {
        return meta
            .get("upload_complete")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    };
    uploads.values().any(|part| {
        part.as_object()
            .map(|obj| obj.contains_key(name))
            .unwrap_or(false)
    })
}

pub fn uploader_attempt_count(meta: &Value, name: &str) -> i64 {
    if let Some(per) = meta.get("uploader_attempts").and_then(Value::as_object) {
        if let Some(value) = per.get(name) {
            return value.as_i64().or_else(|| value.as_u64().map(|n| n as i64)).unwrap_or(0);
        }
    }
    if uploader_seen(meta, name) {
        return meta.get("attempts").and_then(Value::as_i64).unwrap_or(0);
    }
    0
}

pub fn uploader_succeeded(meta: &Value, name: &str) -> bool {
    let parts = meta
        .get("parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if parts.is_empty() {
        return false;
    }
    let Some(uploads) = uploads_map(meta) else {
        return meta
            .get("upload_complete")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    };
    parts.iter().all(|part| {
        let Some(part) = part.as_str() else {
            return false;
        };
        uploads
            .get(part)
            .and_then(|status| status.get(name))
            .and_then(|result| result.get("ok"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    })
}

pub fn run_has_payload(meta: &Value) -> bool {
    if meta
        .get("parts")
        .and_then(Value::as_array)
        .map(|parts| !parts.is_empty())
        .unwrap_or(false)
    {
        return true;
    }
    meta.get("sources")
        .and_then(Value::as_array)
        .map(|sources| !sources.is_empty())
        .unwrap_or(false)
}

pub fn uploader_should_attempt(meta: &Value, name: &str, max_attempts: i64) -> bool {
    if uploader_succeeded(meta, name) {
        return false;
    }
    uploader_attempt_count(meta, name) < max_attempts
}

pub fn run_is_pending(meta: &Value, uploader_names: Option<&[String]>, max_attempts: i64) -> bool {
    if meta.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
        return false;
    }
    if meta
        .get("card_stage")
        .and_then(Value::as_str)
        .map(|stage| stage == "copying" || stage == "incomplete")
        .unwrap_or(false)
    {
        return false;
    }
    if !meta
        .get("upload_complete")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    let Some(names) = uploader_names else {
        return false;
    };
    if names.is_empty() || !run_has_payload(meta) {
        return false;
    }
    names
        .iter()
        .any(|name| uploader_should_attempt(meta, name, max_attempts))
}
