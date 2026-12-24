//! Headless 24/7 QQ official-bot worker for 宝宝成长记录.
//!
//! It operates on a working copy of the synced SQLite snapshot. After each
//! change (a message/reply/write) it publishes a new consistent snapshot into
//! the existing gateway store, so the desktop app can later pull it.
//!
//! Storage files live in /var/lib/baby-growth-cloud:
//!   current.db / meta.json  - the published snapshot (read by cloud_gateway.py)
//!   worker.db               - the bot's live working copy
//! The gateway script is the single owner of revision/backups; we publish by
//! invoking the same script locally with SSH_ORIGINAL_COMMAND=upload N.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

mod bot;
mod db;
mod models;

use bot::official::OfficialManager;
use bot::service::{PendingBind, PendingBindState};

const DEFAULT_STORE: &str = "/var/lib/baby-growth-cloud";
const GATEWAY_SCRIPT: &str = "/opt/baby-growth-cloud/cloud_gateway.py";
const PYTHON: &str = "/usr/bin/python3";

fn store_dir() -> PathBuf {
    std::env::var("BGR_STORE_DIR").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(DEFAULT_STORE))
}

fn sha_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{}", path.display(), suffix))
}

#[derive(Debug, Clone)]
struct Meta { revision: i64, sha256: String }

fn read_meta(store: &Path) -> Result<Meta, String> {
    let path = store.join("meta.json");
    let text = fs::read_to_string(&path).map_err(|e| format!("read meta.json: {e}"))?;
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("parse meta.json: {e}"))?;
    Ok(Meta {
        revision: value.get("revision").and_then(Value::as_i64).unwrap_or(0),
        sha256: value.get("sha256").and_then(Value::as_str).unwrap_or("").to_string(),
    })
}

fn clear_worker_files(store: &Path, worker: &Path) -> Result<(), String> {
    for p in [worker.to_path_buf(), sidecar(worker, "-wal"), sidecar(worker, "-shm")] {
        match fs::remove_file(&p) { Ok(()) => {}, Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}, Err(e) => return Err(format!("remove {}: {e}", p.display())) }
    }
    let _ = store; // keep signature explicit about the store/worker pairing
    Ok(())
}

/// Copy the latest published snapshot to worker.db and initialize SQLite.
fn adopt_published_snapshot(store: &Path, worker: &Path) -> Result<(), String> {
    let current = store.join("current.db");
    clear_worker_files(store, worker)?;
    fs::copy(&current, worker).map_err(|e| format!("copy current.db -> worker.db: {e}"))?;
    db::init_db(worker).map_err(|e| format!("init worker.db: {e}"))?;
    Ok(())
}

async fn start_official_bot(manager: &OfficialManager, worker: &Path, pending: &PendingBindState) -> Result<(), String> {
    let conn = db::connect(worker).map_err(|e| format!("connect worker.db: {e}"))?;
    let config = db::load_bot_config(&conn).map_err(|e| format!("load bot_config: {e}"))?;
    drop(conn);
    if config.mode != "official" {
        return Err(format!("bot_config.mode is '{}', server worker only supports official QQ", config.mode));
    }
    let app_id = config.official_app_id.clone();
    let enabled = config.enabled;
    let status = manager.start(worker.to_path_buf(), config, pending.clone()).await;
    eprintln!(
        "[qq-worker] official bot start: app_id={} config_enabled={} running={} last_error={:?}",
        app_id, enabled, status.running, status.last_error
    );
    if !status.running { return Err(format!("official bot did not start: {:?}", status.last_error)); }
    Ok(())
}

fn snapshot_worker(store: &Path, worker: &Path) -> Result<Vec<u8>, String> {
    let tmp = store.join(format!("worker-snapshot-{}.db", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let conn = db::connect(worker).map_err(|e| format!("connect worker for snapshot: {e}"))?;
    let path = tmp.to_string_lossy().to_string();
    conn.execute("VACUUM INTO ?1", rusqlite::params![path]).map_err(|e| format!("VACUUM worker snapshot: {e}"))?;
    drop(conn);
    let data = fs::read(&tmp).map_err(|e| format!("read worker snapshot: {e}"))?;
    let _ = fs::remove_file(&tmp);
    Ok(data)
}

/// Publish worker.db through cloud_gateway.py if its snapshot differs from the
/// last published one. Returns Some(newRevision) when a publish succeeded.
fn publish_if_changed(store: &Path, worker: &Path, expected_rev: i64) -> Result<Option<i64>, String> {
    let meta = read_meta(store)?;
    if meta.revision != expected_rev {
        return Err(format!("store revision changed {} -> {}", expected_rev, meta.revision));
    }
    let data = snapshot_worker(store, worker)?;
    let sha = sha_hex(&data);
    if sha == meta.sha256 {
        return Ok(None);
    }
    let payload = json!({
        "expectedRevision": meta.revision,
        "savedAt": chrono::Local::now().to_rfc3339(),
        "device": format!("server-bot@{}", std::env::var("HOSTNAME").unwrap_or_else(|_| "linux".into())),
        "dataBase64": BASE64.encode(&data),
    });
    let text = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let mut child = Command::new(PYTHON)
        .arg(GATEWAY_SCRIPT)
        .env("SSH_ORIGINAL_COMMAND", format!("upload {}", meta.revision))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("spawn gateway publisher: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&text).map_err(|e| format!("write publisher payload: {e}"))?;
    }
    let out = child.wait_with_output().map_err(|e| format!("wait gateway publisher: {e}"))?;
    let value: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("gateway publisher response is not JSON: {e}; stderr={}", String::from_utf8_lossy(&out.stderr)))?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(value.get("message").and_then(Value::as_str).unwrap_or("gateway publisher failed").to_string());
    }
    let new_rev = value.get("revision").and_then(Value::as_i64).unwrap_or(0);
    eprintln!(
        "[qq-worker] published revision {}: snapshot {} bytes sha256 {}",
        new_rev, data.len(), sha
    );
    Ok(Some(new_rev))
}


const BIND_FILE: &str = "bind-code.json";

fn read_shared_bind_code(store: &Path) -> Option<(String, chrono::DateTime<chrono::Local>)> {
    let text = fs::read_to_string(store.join(BIND_FILE)).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let code = value.get("code")?.as_str()?.to_string();
    let expires_at = value.get("expiresAt")?.as_str()?;
    let expires_at = chrono::DateTime::parse_from_rfc3339(expires_at).ok()?.with_timezone(&chrono::Local);
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) || expires_at <= chrono::Local::now() { return None; }
    Some((code, expires_at))
}

/// Keep the in-memory PendingBindState in sync with the desktop-generated code
/// stored through cloud_gateway.py. Once the code is consumed (handle_bind sets
/// pending to None) or expires, delete the shared file so a restarted worker
/// cannot resurrect a used code.
fn sync_shared_bind_code(store: &Path, pending: &PendingBindState, active: &mut Option<String>) {
    let now = chrono::Local::now();
    if let Some(active_code) = active.clone() {
        let mut guard = pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let alive = guard.as_ref().map(|p| p.code == active_code && p.expires_at > now).unwrap_or(false);
        if !alive {
            if guard.as_ref().map(|p| p.code == active_code && p.expires_at <= now).unwrap_or(false) { *guard = None; }
            drop(guard);
            let _ = fs::remove_file(store.join(BIND_FILE));
            *active = None;
        }
    }
    let disk = read_shared_bind_code(store);
    match (active.as_ref(), disk) {
        (None, Some((code, expires_at))) => {
            *pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(PendingBind { code: code.clone(), expires_at });
            *active = Some(code.clone());
            eprintln!("[qq-worker] loaded shared bind code (expires {expires_at})");
        }
        (Some(current), Some((code, expires_at))) if *current != code => {
            *pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(PendingBind { code: code.clone(), expires_at });
            *active = Some(code.clone());
            eprintln!("[qq-worker] replaced shared bind code");
        }
        _ => {}
    }
}
#[tokio::main]
async fn main() {
    let store = store_dir();
    let worker = store.join("worker.db");
    let pending: PendingBindState = Arc::new(StdMutex::new(None));
    let manager = OfficialManager::new();
    let mut shared_code: Option<String> = None;

    if let Err(e) = adopt_published_snapshot(&store, &worker) {
        eprintln!("[qq-worker] fatal: {e}");
        std::process::exit(1);
    }
    let mut known_rev = match read_meta(&store) {
        Ok(meta) => meta.revision,
        Err(e) => { eprintln!("[qq-worker] fatal: {e}"); std::process::exit(1); }
    };
    if let Err(e) = start_official_bot(&manager, &worker, &pending).await {
        eprintln!("[qq-worker] start failed (will keep retrying after store changes): {e}");
    }
    eprintln!("[qq-worker] started at revision {known_rev}, worker={}", worker.display());

    loop {
        tokio::time::sleep(Duration::from_millis(800)).await;
        sync_shared_bind_code(&store, &pending, &mut shared_code);

        // Did the desktop app publish a new snapshot? Adopt it, restart the bot
        // on the fresh data, and continue from the new revision.
        let meta = match read_meta(&store) {
            Ok(meta) => meta,
            Err(e) => { eprintln!("[qq-worker] {e}"); continue; }
        };
        if meta.revision != known_rev {
            eprintln!("[qq-worker] store changed {} -> {}; reloading worker from published snapshot", known_rev, meta.revision);
            let _ = manager.stop().await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            match adopt_published_snapshot(&store, &worker) {
                Ok(()) => {
                    known_rev = meta.revision;
                    if let Err(e) = start_official_bot(&manager, &worker, &pending).await {
                        eprintln!("[qq-worker] restart after reload failed: {e}");
                    }
                }
                Err(e) => { eprintln!("[qq-worker] reload failed: {e}"); }
            }
            continue;
        }

        let store2 = store.clone();
        let worker2 = worker.clone();
        let expected = known_rev;
        let joined = tokio::task::spawn_blocking(move || publish_if_changed(&store2, &worker2, expected)).await;
        match joined {
            Ok(Ok(Some(new_rev))) => { known_rev = new_rev; }
            Ok(Ok(None)) => {}
            Ok(Err(e)) => {
                if e.starts_with("store revision changed") {
                    // Next loop will see the new meta revision and reload.
                    eprintln!("[qq-worker] {e}; will reload");
                } else {
                    eprintln!("[qq-worker] publish error: {e}");
                }
            }
            Err(e) => eprintln!("[qq-worker] publish task join error: {e}"),
        }
    }
}
