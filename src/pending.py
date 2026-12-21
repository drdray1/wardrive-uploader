"""Which archive runs still need an upload, and which uploaders are configured.

Stdlib only, so the idle stats ticker and the TUI can ask without importing
the HTTP uploaders.
"""
import logging

log = logging.getLogger("wardrive.pending")

SKIP_NOTE = (
    "skipping; archived runs backfill automatically once credentials are added"
)


def configured_uploader_names(cfg):
    """Names of enabled uploaders that actually have credentials.

    Does not instantiate uploaders or log, so the TUI can call this on every
    snapshot without spamming the log pane.
    """
    names = []
    if cfg.getbool("wigle", "enabled"):
        if cfg.get("wigle", "api_name") and cfg.get("wigle", "api_token"):
            names.append("wigle")
    if cfg.getbool("wdgowars", "enabled"):
        if cfg.get("wdgowars", "api_key"):
            names.append("wdgowars")
    return names


def skipped_uploader_names(cfg):
    """Enabled uploaders whose credentials are still blank."""
    skipped = []
    if cfg.getbool("wigle", "enabled"):
        if not (cfg.get("wigle", "api_name") and cfg.get("wigle", "api_token")):
            skipped.append("wigle")
    if cfg.getbool("wdgowars", "enabled"):
        if not cfg.get("wdgowars", "api_key"):
            skipped.append("wdgowars")
    return skipped


def upload_gate(cfg):
    """Decide whether an upload may start.

    Returns (allowed, message). Blank keys on one service are not an error
    when another enabled uploader is configured. Zero configured uploaders
    is an error.
    """
    names = configured_uploader_names(cfg)
    skipped = skipped_uploader_names(cfg)
    if not names:
        return False, (
            "no uploaders configured (add WiGLE or wdgowars API keys)"
        )
    if skipped:
        return True, (
            "skipping unconfigured uploader(s): {} - {}".format(
                ", ".join(skipped), SKIP_NOTE)
        )
    return True, ""


def _uploads_map(meta):
    """Per-part upload dict, or None for the legacy list format."""
    uploads = (meta or {}).get("uploads")
    if isinstance(uploads, dict):
        return uploads
    return None


def uploader_seen(meta, name):
    """True when this uploader already has a recorded result on the run."""
    uploads = _uploads_map(meta)
    if uploads is None:
        # Legacy list had no per-service record. Trust a finished run so we
        # don't re-upload it; an unfinished one still needs a real attempt.
        return bool((meta or {}).get("upload_complete"))
    for part_status in uploads.values():
        if isinstance(part_status, dict) and name in part_status:
            return True
    return False


def uploader_attempt_count(meta, name):
    """Attempts charged to this uploader.

    `uploader_attempts` is authoritative. A service that has never been
    recorded starts at 0, so a newly added uploader is not blocked by an
    older global `attempts` counter. Legacy runs that did record the service
    inherit that global counter.
    """
    meta = meta or {}
    per = meta.get("uploader_attempts")
    if isinstance(per, dict) and name in per:
        try:
            return int(per[name])
        except (TypeError, ValueError):
            return 0
    if uploader_seen(meta, name):
        try:
            return int(meta.get("attempts") or 0)
        except (TypeError, ValueError):
            return 0
    return 0


def uploader_succeeded(meta, name):
    """True when every merged part has ok:true for this uploader."""
    parts = (meta or {}).get("parts") or []
    if not parts:
        return False
    uploads = _uploads_map(meta)
    if uploads is None:
        return bool((meta or {}).get("upload_complete"))
    return all(
        bool((uploads.get(pn) or {}).get(name, {}).get("ok")) for pn in parts
    )


def run_has_payload(meta):
    """True when the run has merged parts or copied sources to upload."""
    if not meta:
        return False
    if meta.get("parts"):
        return True
    sources = meta.get("sources")
    return isinstance(sources, list) and bool(sources)


def uploader_should_attempt(meta, name, max_attempts):
    """False when this uploader already succeeded or exhausted its own retries."""
    if uploader_succeeded(meta, name):
        return False
    return uploader_attempt_count(meta, name) < max_attempts


def run_is_pending(meta, uploader_names=None, max_attempts=10):
    """Whether a local-archive run still needs upload work.

    Dry-run archives are never queued for a live upload.
    An unfinished run stays pending. A run already marked upload_complete is
    pending again when a *currently configured* uploader has not succeeded
    for every part and has not used up its own retry attempts — that is the
    backfill path for keys added after the first upload.
    `uploader_names is None` means the caller doesn't know the live config,
    so only the legacy unfinished check applies.
    """
    if not meta or meta.get("dry_run"):
        return False
    if not meta.get("upload_complete"):
        return True
    if not uploader_names or not run_has_payload(meta):
        return False
    return any(
        uploader_should_attempt(meta, name, max_attempts)
        for name in uploader_names
    )
