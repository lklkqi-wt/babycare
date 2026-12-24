use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex as StdMutex;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::db;

const CONFIG_FILE: &str = "cloud-storage.json";
const CLOUD_DIR: &str = "cloud";
const KEY_FILE: &str = "id_ed25519";
const KNOWN_HOSTS_FILE: &str = "known_hosts";
const MAX_SNAPSHOT_BYTES: usize = 40 * 1024 * 1024;

static AUTO_SYNC_LOCK: StdMutex<()> = StdMutex::new(());
static LAST_REMOTE_CHECK: std::sync::OnceLock<StdMutex<std::time::Instant>> = std::sync::OnceLock::new();
static SYNC_WAKE: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
static LOCAL_WRITE_LOCK: std::sync::OnceLock<StdMutex<()>> = std::sync::OnceLock::new();

/// Serialize local app mutations with the final check-and-apply step of a sync.
/// Background downloads do NOT hold this lock; they only take it after receiving
/// remote bytes to verify that the local snapshot did not change in the meantime.
pub fn lock_local_changes() -> std::sync::MutexGuard<'static, ()> {
    LOCAL_WRITE_LOCK.get_or_init(|| StdMutex::new(())).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn sync_wake() -> &'static tokio::sync::Notify {
    SYNC_WAKE.get_or_init(tokio::sync::Notify::new)
}

/// Wake the background sync loop immediately after a successful local mutation.
/// Notify stores a permit if the loop is still busy, so the latest snapshot is
/// uploaded as soon as the current sync operation returns.
pub fn notify_local_change() { sync_wake().notify_one(); }

pub async fn wait_for_sync_trigger() { sync_wake().notified().await; }

fn should_check_remote_now(force: bool) -> bool {
    let lock = LAST_REMOTE_CHECK.get_or_init(|| StdMutex::new(std::time::Instant::now()));
    let Ok(mut last) = lock.lock() else { return false; };
    if force || last.elapsed() >= std::time::Duration::from_secs(8) {
        *last = std::time::Instant::now();
        true
    } else {
        false
    }
}

const CLOUD_HOST_ENV: &str = "BABY_GROWTH_CLOUD_HOST";

/// Default server address comes from the environment, never from source.
/// Prefer the runtime variable; fall back to an optional build-time value.
fn default_host_from(runtime: Option<&str>, build_time: Option<&str>) -> String {
    let runtime = runtime.map(str::trim).filter(|value| !value.is_empty());
    let build_time = build_time.map(str::trim).filter(|value| !value.is_empty());
    runtime.or(build_time).unwrap_or_default().to_string()
}

fn default_host() -> String {
    let runtime = std::env::var(CLOUD_HOST_ENV).ok();
    default_host_from(runtime.as_deref(), option_env!("BABY_GROWTH_CLOUD_HOST"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CloudConfig {
    /// "local" = only this PC's SQLite database. "server" = keep the local cache
    /// and automatically upload consistent SQLite snapshots to the server.
    pub mode: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Revision last acknowledged from the server, used for optimistic conflict checks.
    pub revision: i64,
    pub last_sync_at: Option<String>,
    pub last_sync_sha: Option<String>,
    pub last_error: Option<String>,
    /// When the last automatic three-way merge happened (RFC3339 local time).
    pub last_merge_at: Option<String>,
    /// Human-readable summary of the last merge: local edits kept / collisions.
    pub last_merge_summary: Option<String>,
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            mode: "local".to_string(),
            host: default_host(),
            port: 22,
            user: "root".to_string(),
            revision: 0,
            last_sync_at: None,
            last_sync_sha: None,
            last_error: None,
            last_merge_at: None,
            last_merge_summary: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStatus {
    pub config: CloudConfig,
    pub key_configured: bool,
    pub known_hosts_configured: bool,
    pub local_record_count: i64,
    pub local_size: u64,
    pub local_sha256: Option<String>,
    pub dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct CloudRemoteInfo {
    pub revision: i64,
    pub saved_at: Option<String>,
    pub sha256: Option<String>,
    pub size: u64,
    pub device: Option<String>,
    pub has_data: bool,
    pub record_count: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudTransferInfo {
    pub uploaded: bool,
    pub already_synced: bool,
    pub revision: i64,
    pub saved_at: Option<String>,
    pub local_sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudPullInfo {
    pub revision: i64,
    pub saved_at: Option<String>,
    pub record_count: i64,
    pub local_backup_path: String,
}

fn config_path(data_dir: &Path) -> PathBuf { data_dir.join(CONFIG_FILE) }
fn cloud_dir(data_dir: &Path) -> PathBuf { data_dir.join(CLOUD_DIR) }
fn key_path(data_dir: &Path) -> PathBuf { cloud_dir(data_dir).join(KEY_FILE) }
fn known_hosts_path(data_dir: &Path) -> PathBuf { cloud_dir(data_dir).join(KNOWN_HOSTS_FILE) }

fn fs_err(action: &str, path: &Path, err: impl std::fmt::Display) -> String {
    format!("{action} {} 失败：{err}", path.display())
}

fn baseline_path(data_dir: &Path) -> PathBuf { cloud_dir(data_dir).join("last-synced.db") }

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex_lower(digest.as_slice())
}

pub fn load_config(data_dir: &Path) -> Result<CloudConfig, String> {
    let path = config_path(data_dir);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|err| format!("云存储配置文件格式不正确：{err}")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(CloudConfig::default()),
        Err(err) => Err(fs_err("读取云存储配置", &path, err)),
    }
}

fn write_config(data_dir: &Path, config: &CloudConfig) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|err| fs_err("创建应用数据目录", data_dir, err))?;
    let path = config_path(data_dir);
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(config).map_err(|err| err.to_string())?;
    fs::write(&tmp, text).map_err(|err| fs_err("保存云存储配置", &tmp, err))?;
    match fs::rename(&tmp, &path) {
        Ok(()) => Ok(()),
        Err(first) => {
            // Windows can refuse a replace when an antivirus scanner has the file
            // briefly open. Fall back to a direct overwrite.
            fs::write(&path, fs::read_to_string(&tmp).map_err(|err| err.to_string())?)
                .map_err(|err| fs_err("保存云存储配置", &path, err))?;
            let _ = fs::remove_file(&tmp);
            if path.exists() { Ok(()) } else { Err(fs_err("保存云存储配置", &path, first)) }
        }
    }
}

fn key_configured(data_dir: &Path) -> bool { key_path(data_dir).is_file() }
fn known_hosts_configured(data_dir: &Path) -> bool { known_hosts_path(data_dir).is_file() }

/// Create a consistent, compact snapshot using SQLite's VACUUM INTO. Reading the
/// live database file directly would miss pages still in the WAL.
fn local_snapshot(data_dir: &Path, db_path: &Path) -> Result<(Vec<u8>, String), String> {
    let dir = cloud_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|err| fs_err("创建云存储目录", &dir, err))?;
    let stamp = chrono::Local::now().timestamp_millis();
    let tmp = dir.join(format!("snapshot-{}-{stamp}.db", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let conn = db::connect(db_path).map_err(|err| format!("读取本机数据库失败：{err}"))?;
    conn.execute("VACUUM INTO ?1", params![tmp.to_string_lossy().to_string()])
        .map_err(|err| format!("生成数据库快照失败：{err}"))?;
    drop(conn);
    let result = fs::read(&tmp).map_err(|err| fs_err("读取数据库快照", &tmp, err));
    let _ = fs::remove_file(&tmp);
    let bytes = result?;
    if bytes.is_empty() || bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(format!("数据库快照大小异常（{} 字节）。", bytes.len()));
    }
    if !bytes.starts_with(b"SQLite format 3\0") {
        return Err("生成的数据库快照格式异常。".to_string());
    }
    let sha = sha256_hex(&bytes);
    Ok((bytes, sha))
}

fn status_from_remote_value(value: &Value) -> Result<CloudRemoteInfo, String> {
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("服务器存储网关返回了错误。")
            .to_string());
    }
    serde_json::from_value::<CloudRemoteInfo>(value.clone())
        .map_err(|err| format!("服务器返回的数据格式异常：{err}"))
}

fn ssh_executable() -> String {
    let path = Path::new(r"C:\Windows\System32\OpenSSH\ssh.exe");
    if path.is_file() { path.to_string_lossy().to_string() } else { "ssh".to_string() }
}

/// Wait briefly for a child; on deadline, kill the hung OpenSSH client so the
/// background sync loop can continue and retry. Returns true when it timed out.
fn wait_for_child_with_timeout(child: &mut std::process::Child, timeout: std::time::Duration) -> std::io::Result<bool> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait()? {
            Some(_) => return Ok(false),
            None => {
                if std::time::Instant::now() >= deadline {
                    child.kill()?;
                    let _ = child.wait();
                    return Ok(true);
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        }
    }
}

/// Run a command through the dedicated key. sshd invokes the gateway via its
/// forced command; there is no open HTTP port and this key cannot get a shell.
fn run_ssh(
    data_dir: &Path,
    config: &CloudConfig,
    command: &str,
    input: Option<&[u8]>,
) -> Result<Value, String> {
    if !key_configured(data_dir) || !known_hosts_configured(data_dir) {
        return Err("服务器专用密钥还没有配置好。".to_string());
    }
    if config.host.trim().is_empty() || config.user.trim().is_empty() || config.port == 0 {
        return Err("请先填写服务器地址、端口和 SSH 用户。".to_string());
    }
    let mut args: Vec<String> = vec![
        "-i".into(), key_path(data_dir).to_string_lossy().to_string(),
        "-p".into(), config.port.to_string(),
        "-o".into(), "BatchMode=yes".into(),
        "-o".into(), "IdentitiesOnly=yes".into(),
        "-o".into(), "PasswordAuthentication=no".into(),
        "-o".into(), "KbdInteractiveAuthentication=no".into(),
        "-o".into(), "StrictHostKeyChecking=yes".into(),
        "-o".into(), format!("UserKnownHostsFile={}", known_hosts_path(data_dir).display()),
        "-o".into(), "ConnectTimeout=10".into(),
        "-o".into(), "ServerAliveInterval=15".into(),
        "-o".into(), "ServerAliveCountMax=2".into(),
        "-o".into(), "LogLevel=ERROR".into(),
        format!("{}@{}", config.user.trim(), config.host.trim()),
        command.to_string(),
    ];
    args.shrink_to_fit();

    let action = command.to_string();
    let mut command = Command::new(ssh_executable());
    command
        .args(&args)
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // The app runs with a GUI subsystem. Spawning OpenSSH without this flag
    // gives it a fresh console window, which appears briefly every auto-sync
    // check (the「cmd」flashing the user sees). CREATE_NO_WINDOW keeps it hidden.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|err| format!("无法启动 SSH 客户端：{err}"))?;
    // Drain all pipes on background threads: with a large snapshot/blob, the
    // child blocks if the pipes are not consumed. Then poll the child against a
    // deadline and kill it if Windows OpenSSH hangs (observed busy-spinning with
    // 100% CPU forever, which previously blocked the whole auto-sync loop).
    let payload = input.map(|bytes| bytes.to_vec());
    let child_stdin = child.stdin.take();
    let writer = std::thread::spawn(move || -> Result<(), String> {
        if let Some(mut stdin) = child_stdin {
            if let Some(payload) = payload { stdin.write_all(&payload).map_err(|err| err.to_string())?; }
        }
        Ok(())
    });
    let mut child_stdout = child.stdout.take().ok_or("无法读取 SSH 输出。")?;
    let mut child_stderr = child.stderr.take().ok_or("无法读取 SSH 错误输出。")?;
    let stdout_thread = std::thread::spawn(move || { let mut bytes = Vec::new(); let err = child_stdout.read_to_end(&mut bytes).err().map(|e| e.to_string()); (bytes, err) });
    let stderr_thread = std::thread::spawn(move || { let mut bytes = Vec::new(); let err = child_stderr.read_to_end(&mut bytes).err().map(|e| e.to_string()); (bytes, err) });
    let timeout = if action == "status" || action == "download" || action == "list-blobs" { std::time::Duration::from_secs(25) } else { std::time::Duration::from_secs(120) };
    let timed_out = match wait_for_child_with_timeout(&mut child, timeout) {
        Ok(timed_out) => timed_out,
        Err(err) => { let _ = child.kill(); let _ = child.wait(); return Err(format!("等待 SSH 客户端失败：{err}")); }
    };
    let write_result = writer.join().unwrap_or_else(|_| Err("SSH 输入线程异常终止。".to_string()));
    let (stdout_bytes, stdout_error) = stdout_thread.join().unwrap_or_else(|_| (Vec::new(), Some("SSH 输出读取线程异常终止。".to_string())));
    let (_stderr_bytes, stderr_error) = stderr_thread.join().unwrap_or_else(|_| (Vec::new(), Some("SSH 错误输出读取线程异常终止。".to_string())));
    if timed_out {
        return Err(format!("服务器存储请求超时（{} 秒），已停止本次 SSH 客户端，稍后会自动重试。", timeout.as_secs()));
    }
    if let Err(err) = write_result { return Err(format!("上传数据库快照失败：{err}")); }
    if let Some(err) = stdout_error { return Err(format!("读取 SSH 输出失败：{err}")); }
    if let Some(err) = stderr_error { return Err(format!("读取 SSH 错误输出失败：{err}")); }
    let parsed = serde_json::from_slice::<Value>(&stdout_bytes);
    match parsed {
        Ok(value) => Ok(value),
        Err(_) => {
            let stderr = String::from_utf8_lossy(&_stderr_bytes);
            let detail = stderr.trim();
            let detail = if detail.is_empty() { "SSH 没有返回可识别的数据。" } else { detail };
            Err(format!("服务器存储连接失败：{}", detail.chars().take(400).collect::<String>()))
        }
    }
}

pub fn remote_status(data_dir: &Path, config: &CloudConfig) -> Result<CloudRemoteInfo, String> {
    let value = run_ssh(data_dir, config, "status", None)?;
    status_from_remote_value(&value)
}


// ---------------------------------------------------------------------------
// 体检附件 blob sync (content-addressed via SSH forced commands)
// ---------------------------------------------------------------------------

fn remote_blob_list(data_dir: &Path, config: &CloudConfig) -> Result<BTreeMap<String, i64>, String> {
    let value = run_ssh(data_dir, config, "list-blobs", None)?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let message = value.get("message").and_then(Value::as_str).unwrap_or("服务器没有返回附件列表。");
        return Err(format!("读取服务器体检附件列表失败：{message}"));
    }
    let Some(map) = value.get("blobs").and_then(Value::as_object) else {
        return Err("服务器返回的体检附件列表格式异常。".to_string());
    };
    let mut out = BTreeMap::new();
    for (sha, size) in map {
        if sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            out.insert(sha.clone(), size.as_i64().unwrap_or(0));
        }
    }
    Ok(out)
}

/// Make sure any checkup metadata attached to the current DB is backed by a
/// blob on the server *before* the snapshot referencing it is uploaded.
fn upload_missing_checkup_blobs(data_dir: &Path, db_path: &Path, config: &CloudConfig) -> Result<usize, String> {
    let conn = db::connect(db_path).map_err(|err| format!("读取体检附件索引失败：{err}"))?;
    let refs = crate::checkups::referenced_blobs(&conn)?;
    drop(conn);
    if refs.is_empty() { return Ok(0); }
    let remote = remote_blob_list(data_dir, config)?;
    let mut uploaded = 0usize;
    for (sha, size) in refs {
        if remote.contains_key(&sha) { continue; }
        let path = crate::checkups::blob_path(data_dir, &sha);
        let bytes = fs::read(&path).map_err(|err| format!("体检附件 {sha} 在本机文件仓缺失：{err}"))?;
        if bytes.len() as i64 != size { return Err(format!("体检附件 {sha} 大小与本地索引不一致，已拒绝上传。")); }
        let value = run_ssh(data_dir, config, &format!("put-blob {sha}"), Some(&bytes))?;
        if value.get("ok").and_then(Value::as_bool) != Some(true) {
            let message = value.get("message").and_then(Value::as_str).unwrap_or("服务器没有接受这个体检附件。");
            return Err(format!("上传体检附件失败：{message}"));
        }
        uploaded += 1;
    }
    Ok(uploaded)
}

/// After a snapshot has been applied locally, fetch any newly referenced
/// checkup blobs that aren't in this PC's content-addressed store yet.
fn download_missing_checkup_blobs(data_dir: &Path, config: &CloudConfig, db_path: &Path) -> Result<usize, String> {
    let conn = db::connect(db_path).map_err(|err| format!("读取体检附件索引失败：{err}"))?;
    let refs = crate::checkups::referenced_blobs(&conn)?;
    drop(conn);
    if refs.is_empty() { return Ok(0); }
    let dir = crate::checkups::store_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|err| fs_err("创建本机体检附件目录", &dir, err))?;
    let mut downloaded = 0usize;
    for (sha, size) in refs {
        let path = crate::checkups::blob_path(data_dir, &sha);
        if fs::metadata(&path).map(|meta| meta.len() as i64 == size).unwrap_or(false) { continue; }
        let value = run_ssh(data_dir, config, &format!("get-blob {sha}"), None)?;
        if value.get("ok").and_then(Value::as_bool) != Some(true) {
            let message = value.get("message").and_then(Value::as_str).unwrap_or("服务器没有这个体检附件。");
            return Err(format!("下载体检附件失败：{message}"));
        }
        let encoded = value.get("dataBase64").and_then(Value::as_str).ok_or("服务器返回的体检附件没有数据。")?;
        let bytes = BASE64.decode(encoded.as_bytes()).map_err(|err| format!("体检附件解码失败：{err}"))?;
        if sha256_hex(&bytes) != sha { return Err("体检附件的 SHA-256 校验失败，已拒绝保存。".to_string()); }
        if bytes.len() as i64 != size { return Err("体检附件大小与索引不一致，已拒绝保存。".to_string()); }
        let tmp = dir.join(format!(".{sha}.download.{}", std::process::id()));
        fs::write(&tmp, &bytes).map_err(|err| fs_err("写入体检附件", &tmp, err))?;
        let _ = fs::remove_file(&path);
        if let Err(err) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("保存下载的体检附件失败：{err}"));
        }
        downloaded += 1;
    }
    Ok(downloaded)
}

pub fn status(data_dir: &Path, db_path: &Path) -> Result<CloudStatus, String> {
    let config = load_config(data_dir)?;
    let conn = db::connect(db_path).map_err(|err| err.to_string())?;
    let local_record_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM care_records", [], |row| row.get(0))
        .map_err(|err| format!("读取本机记录数失败：{err}"))?;
    drop(conn);
    let (local_size, local_sha256, dirty) = match local_snapshot(data_dir, db_path) {
        Ok((bytes, sha)) => {
            let dirty = config.last_sync_sha.as_deref() != Some(sha.as_str());
            (bytes.len() as u64, Some(sha), dirty)
        }
        Err(err) => return Err(err),
    };
    Ok(CloudStatus {
        config,
        key_configured: key_configured(data_dir),
        known_hosts_configured: known_hosts_configured(data_dir),
        local_record_count,
        local_size,
        local_sha256: local_sha256,
        dirty,
    })
}

fn validate_host(host: &str) -> Result<String, String> {
    let host = host.trim();
    if host.is_empty() || host.len() > 253 {
        return Err("请填写服务器地址（IP 或域名），例如 cloud.example.com。".to_string());
    }
    if host.contains("://") || host.contains('/') {
        return Err("服务器地址只填 IP 或主机名，不要带 http:// 或路径。".to_string());
    }
    if !host.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_')) {
        return Err("服务器地址包含不支持的字符。".to_string());
    }
    Ok(host.to_string())
}

fn validate_user(user: &str) -> Result<String, String> {
    let user = user.trim();
    if user.is_empty() || user.len() > 64 {
        return Err("请填写 SSH 用户名。".to_string());
    }
    if !user.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_')) {
        return Err("SSH 用户名包含不支持的字符。".to_string());
    }
    Ok(user.to_string())
}

pub fn save_connection(data_dir: &Path, db_path: &Path, host: String, port: u16, user: String) -> Result<CloudStatus, String> {
    let host = validate_host(&host)?;
    let user = validate_user(&user)?;
    if port == 0 { return Err("SSH 端口必须在 1–65535 之间。".to_string()); }
    let mut config = load_config(data_dir)?;
    if config.host != host || config.port != port || config.user != user {
        // A different endpoint has different revision history. The next upload
        // will establish a new baseline (or download can adopt it).
        config.revision = 0;
        config.last_sync_at = None;
        config.last_sync_sha = None;
        config.last_error = None;
    }
    config.host = host;
    config.port = port;
    config.user = user;
    write_config(data_dir, &config)?;
    status(data_dir, db_path)
}

pub fn set_mode(data_dir: &Path, db_path: &Path, mode: &str) -> Result<CloudStatus, String> {
    if !matches!(mode, "local" | "server") {
        return Err("存储方式只能是本地或服务器。".to_string());
    }
    let mut config = load_config(data_dir)?;
    if mode == "server" && (!key_configured(data_dir) || !known_hosts_configured(data_dir)) {
        return Err("服务器专用密钥还没有配置好，不能切换为服务器存储。".to_string());
    }
    config.mode = mode.to_string();
    if mode == "local" {
        config.last_error = None;
    }
    write_config(data_dir, &config)?;
    status(data_dir, db_path)
}

/// Share a desktop-generated one-time binding code with the server-side 24/7 QQ
/// worker. Only used in server storage mode; local mode keeps the in-memory code.
pub fn share_bind_code(data_dir: &Path, code: &str, expires_at: &str) -> Result<bool, String> {
    let config = load_config(data_dir)?;
    if config.mode != "server" { return Ok(false); }
    let payload = serde_json::to_vec(&json!({"code": code, "expiresAt": expires_at}))
        .map_err(|err| err.to_string())?;
    let value = run_ssh(data_dir, &config, "set-bind-code", Some(&payload))?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(value.get("message").and_then(Value::as_str).unwrap_or("服务器没有接受绑定码。").to_string());
    }
    Ok(true)
}


struct DownloadedSnapshot {
    revision: i64,
    saved_at: Option<String>,
    sha256: String,
    bytes: Vec<u8>,
    record_count: i64,
}

fn download_snapshot(data_dir: &Path, config: &CloudConfig) -> Result<DownloadedSnapshot, String> {
    let value = run_ssh(data_dir, config, "download", None)?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let message = value.get("message").and_then(Value::as_str).unwrap_or("无法从服务器读取快照。");
        return Err(format!("读取服务器快照失败：{message}"));
    }
    let revision = value.get("revision").and_then(Value::as_i64).unwrap_or(0);
    let saved_at = value.get("savedAt").and_then(Value::as_str).map(str::to_string);
    let expected_sha = value.get("sha256").and_then(Value::as_str).unwrap_or("").to_string();
    let encoded = value.get("dataBase64").and_then(Value::as_str).ok_or("服务器返回的快照没有数据。")?;
    let bytes = BASE64.decode(encoded.as_bytes()).map_err(|err| format!("服务器快照解码失败：{err}"))?;
    let actual_sha = sha256_hex(&bytes);
    if expected_sha != actual_sha { return Err("服务器快照的 SHA-256 校验失败，已拒绝合并。".to_string()); }
    Ok(DownloadedSnapshot { revision, saved_at, sha256: actual_sha, bytes, record_count: 0 })
}

fn snapshot_rows(conn: &Connection, table: &str) -> Result<BTreeMap<i64, Vec<SqlValue>>, String> {
    // A baseline made before schema v6 has no checkup tables; treat that as empty,
    // so local checkup additions can still replay onto a newer server snapshot.
    let exists: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", rusqlite::params![table], |row| row.get(0)).map_err(|err| format!("检查快照表 {table} 失败：{err}"))?;
    if exists == 0 { return Ok(BTreeMap::new()); }
    let mut stmt = conn.prepare(&format!("SELECT * FROM {table} ORDER BY id")).map_err(|err| format!("读取 {table} 快照失败：{err}"))?;
    let count = stmt.column_count();
    let mut rows = stmt.query([]).map_err(|err| format!("读取 {table} 行失败：{err}"))?;
    let mut out = BTreeMap::new();
    while let Some(row) = rows.next().map_err(|err| format!("遍历 {table} 失败：{err}"))? {
        let mut values = Vec::with_capacity(count);
        for index in 0..count {
            let value = row.get::<_, SqlValue>(index).map_err(|err| format!("读取 {table} 列失败：{err}"))?;
            values.push(value);
        }
        let Some(SqlValue::Integer(id)) = values.first() else { return Err(format!("{table} 的 id 列不是整数。")); };
        out.insert(*id, values);
    }
    Ok(out)
}

fn column_index(conn: &Connection, table: &str, wanted: &str) -> Option<usize> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})")).ok()?;
    let mut rows = stmt.query([]).ok()?;
    while let Some(row) = rows.next().ok()? {
        let name: String = row.get(1).ok()?;
        if name == wanted { return row.get::<_, i64>(0).ok().map(|value| value as usize); }
    }
    None
}

fn row_timestamp(row: &[SqlValue], column: Option<usize>) -> String {
    match column.and_then(|index| row.get(index)) {
        Some(SqlValue::Text(value)) => value.clone(),
        _ => String::new(),
    }
}

fn replace_merged_row(conn: &Connection, table: &str, values: &[SqlValue]) -> Result<(), String> {
    let placeholders = (1..=values.len()).map(|index| format!("?{index}")).collect::<Vec<_>>().join(", ");
    conn.execute(&format!("INSERT OR REPLACE INTO {table} VALUES ({placeholders})"), rusqlite::params_from_iter(values.iter()))
        .map_err(|err| format!("写入合并后的 {table} 行失败：{err}"))?;
    Ok(())
}

/// Three-way merge for the user-editable tables. The remote is the starting
/// point (so QQ worker writes and logs always survive); local changes relative
/// to the last common baseline are replayed on top. If both sides changed the
/// same row we keep the later updated_at, and if both inserted a different
/// row with the same new id, the local one is renumbered instead of lost.
#[derive(Debug, Clone, Default)]
struct MergeReport {
    pub local_applied: usize,
    pub id_renumbered: usize,
    pub both_changed_local_wins: usize,
    pub both_changed_server_wins: usize,
}

impl MergeReport {
    fn add(&mut self, other: &MergeReport) {
        self.local_applied += other.local_applied;
        self.id_renumbered += other.id_renumbered;
        self.both_changed_local_wins += other.both_changed_local_wins;
        self.both_changed_server_wins += other.both_changed_server_wins;
    }
    fn summary(&self) -> String {
        let mut text = format!("已自动合并：保留本机改动 {} 条", self.local_applied);
        if self.id_renumbered > 0 { text.push_str(&format!("，其中 {} 条编号冲突已自动重排", self.id_renumbered)); }
        if self.both_changed_server_wins > 0 { text.push_str(&format!("；{} 条双方同时改动采用服务器版本", self.both_changed_server_wins)); }
        text.push('。');
        text
    }
}

fn merge_table(
    merged: &Connection,
    local: &Connection,
    remote: &Connection,
    base: &Connection,
    table: &str,
) -> Result<MergeReport, String> {
    let base_rows = snapshot_rows(base, table)?;
    let local_rows = snapshot_rows(local, table)?;
    let remote_rows = snapshot_rows(remote, table)?;
    let updated_column = column_index(merged, table, "updated_at");
    let mut ids: Vec<i64> = base_rows.keys().chain(local_rows.keys()).chain(remote_rows.keys()).copied().collect();
    ids.sort_unstable();
    ids.dedup();
    let mut next_id = ids.last().copied().unwrap_or(0) + 1;
    let mut report = MergeReport::default();

    for id in ids {
        let b = base_rows.get(&id);
        let l = local_rows.get(&id);
        let r = remote_rows.get(&id);
        let local_changed = l != b;
        let remote_changed = r != b;
        if !local_changed { continue; }
        if !remote_changed {
            if let Some(values) = l { replace_merged_row(merged, table, values)?; }
            else { merged.execute(&format!("DELETE FROM {table} WHERE id = ?1"), params![id]).map_err(|err| format!("应用本地删除失败：{err}"))?; }
            report.local_applied += 1;
            continue;
        }
        if l == r { continue; }
        if b.is_none() && l.is_some() && r.is_some() {
            // Independent inserts collided on id: keep the remote row and move
            // the local new row to a fresh id rather than overwriting either.
            let mut values = l.unwrap().clone();
            values[0] = SqlValue::Integer(next_id);
            replace_merged_row(merged, table, &values)?;
            next_id += 1;
            report.local_applied += 1;
            report.id_renumbered += 1;
            continue;
        }
        // Both sides changed the same existing row. Prefer the one updated later;
        // if that cannot be determined, the server version wins.
        let local_newer = match (l, r) {
            (Some(lv), Some(rv)) => row_timestamp(lv, updated_column) > row_timestamp(rv, updated_column),
            _ => false,
        };
        if local_newer {
            if let Some(values) = l { replace_merged_row(merged, table, values)?; report.local_applied += 1; report.both_changed_local_wins += 1; }
        } else {
            report.both_changed_server_wins += 1;
        }
    }

    let max_id: i64 = merged.query_row(&format!("SELECT COALESCE(MAX(id), 0) FROM {table}"), [], |row| row.get(0)).map_err(|err| format!("读取 {table} 最大 id 失败：{err}"))?;
    let changed = merged.execute("UPDATE sqlite_sequence SET seq = ?1 WHERE name = ?2", params![max_id, table]).map_err(|err| format!("更新序列失败：{err}"))?;
    if changed == 0 {
        let _ = merged.execute("INSERT INTO sqlite_sequence (name, seq) VALUES (?1, ?2)", params![table, max_id]);
    }
    Ok(report)
}

fn merge_three_snapshots(base: &[u8], local: &[u8], remote: &[u8], work_dir: &Path) -> Result<(Vec<u8>, MergeReport), String> {
    fs::create_dir_all(work_dir).map_err(|err| fs_err("创建合并临时目录", work_dir, err))?;
    let base_path = work_dir.join("base.db");
    let local_path = work_dir.join("local.db");
    let remote_path = work_dir.join("remote.db");
    let merged_path = work_dir.join("merged.db");
    for (path, bytes) in [(&base_path, base), (&local_path, local), (&remote_path, remote)] {
        fs::write(path, bytes).map_err(|err| fs_err("写入合并临时快照", path, err))?;
    }
    fs::write(&merged_path, remote).map_err(|err| fs_err("写入合并工作库", &merged_path, err))?;
    let mut report = MergeReport::default();
    let result: Result<(), String> = (|| {
        let base_conn = Connection::open_with_flags(&base_path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|err| format!("打开合并基线失败：{err}"))?;
        let local_conn = Connection::open_with_flags(&local_path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|err| format!("打开本地快照失败：{err}"))?;
        let remote_conn = Connection::open_with_flags(&remote_path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|err| format!("打开服务器快照失败：{err}"))?;
        let merged_conn = Connection::open(&merged_path).map_err(|err| format!("打开合并工作库失败：{err}"))?;
        for table in ["babies", "bot_bindings", "care_records", "reminders", "checkup_records", "checkup_files"] {
            let part = merge_table(&merged_conn, &local_conn, &remote_conn, &base_conn, table)?;
            report.add(&part);
        }
        drop(merged_conn); drop(remote_conn); drop(local_conn); drop(base_conn);
        Ok(())
    })();
    if let Err(err) = result { let _ = fs::remove_dir_all(work_dir); return Err(err); }
    let (bytes, _) = local_snapshot(work_dir, &merged_path).map_err(|err| format!("生成合并快照失败：{err}"))?;
    let _ = fs::remove_dir_all(work_dir);
    Ok((bytes, report))
}

fn apply_snapshot_bytes(data_dir: &Path, db_path: &Path, bytes: &[u8], backup_before: Option<&[u8]>) -> Result<i64, String> {
    let dir = cloud_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|err| fs_err("创建云存储目录", &dir, err))?;
    let incoming = dir.join("merge-incoming.db");
    fs::write(&incoming, bytes).map_err(|err| fs_err("写入合并后的快照", &incoming, err))?;
    let record_count = match validate_snapshot_file(&incoming) {
        Ok(count) => count,
        Err(err) => { let _ = fs::remove_file(&incoming); return Err(err); }
    };
    if let Some(previous) = backup_before {
        let backup = dir.join("before-restore.db");
        let _ = fs::write(&backup, previous);
    }
    let result: Result<i64, String> = (|| {
        let mut destination = db::connect(db_path).map_err(|err| format!("打开本机数据库进行合并恢复失败：{err}"))?;
        let source = Connection::open_with_flags(&incoming, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|err| format!("打开合并快照失败：{err}"))?;
        {
            let backup = rusqlite::backup::Backup::new(&source, &mut destination)
                .map_err(|err| format!("启动 SQLite 在线合并恢复失败：{err}"))?;
            backup.run_to_completion(200, std::time::Duration::from_millis(20), None)
                .map_err(|err| format!("写入 SQLite 在线合并恢复失败：{err}"))?;
        }
        drop(source);
        let after_count: i64 = destination.query_row("SELECT COUNT(*) FROM care_records", [], |row| row.get(0))
            .map_err(|err| format!("核对合并结果失败：{err}"))?;
        drop(destination);
        if after_count != record_count { return Err(format!("合并后的记录数不一致：期望 {record_count}，实际 {after_count}。")); }
        db::init_db(db_path).map_err(|err| format!("恢复合并后的数据库初始化失败：{err}"))?;
        Ok(record_count)
    })();
    let _ = fs::remove_file(&incoming);
    result
}

fn save_baseline(data_dir: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = cloud_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|err| fs_err("创建云存储目录", &dir, err))?;
    let path = baseline_path(data_dir);
    let tmp = path.with_extension("db.tmp");
    fs::write(&tmp, bytes).map_err(|err| fs_err("写入同步基线", &tmp, err))?;
    match fs::rename(&tmp, &path) {
        Ok(()) => Ok(()),
        Err(_) => { fs::write(&path, bytes).map_err(|err| fs_err("写入同步基线", &path, err))?; let _ = fs::remove_file(&tmp); Ok(()) }
    }
}

/// Called when local is dirty and the server has advanced (usually because the
/// 24/7 QQ worker logged/recorded something). Downloads the latest server
/// snapshot, replays local edits since the last synced baseline on top, uploads
/// the merged snapshot, then updates the local DB. Retries if the worker writes
/// again between our download and upload.
fn reconcile_and_upload(data_dir: &Path, db_path: &Path) -> Result<CloudTransferInfo, String> {
    let baseline = fs::read(baseline_path(data_dir))
        .map_err(|err| format!("检测到服务器有更新，但本机缺少上次同步基线（{}）；本次不会覆盖任何数据。{err}", baseline_path(data_dir).display()))?;
    let (local_bytes, local_sha) = local_snapshot(data_dir, db_path)?;
    let device = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".to_string());
    let mut last_error = String::new();
    for attempt in 0..5u32 {
        let config = load_config(data_dir)?;
        let remote = download_snapshot(data_dir, &config)?;
        upload_missing_checkup_blobs(data_dir, db_path, &config)?;
        let stamp = chrono::Local::now().timestamp_millis();
        let work = cloud_dir(data_dir).join(format!("merge-{}-{stamp}-{attempt}", std::process::id()));
        let (merged, report) = merge_three_snapshots(&baseline, &local_bytes, &remote.bytes, &work)?;
        let merged_sha = sha256_hex(&merged);
        let merged_at = chrono::Local::now().to_rfc3339();
        let merge_summary = report.summary();
        if merged_sha == remote.sha256 {
            let _local_guard = lock_local_changes();
            if local_snapshot_differs(data_dir, db_path, &local_sha)? {
                return Err("同步期间本机又有新记录；没有写回旧合并快照，稍后会自动重试。".to_string());
            }
            apply_snapshot_bytes(data_dir, db_path, &merged, Some(&local_bytes))?;
            download_missing_checkup_blobs(data_dir, &config, db_path)?;
            let (_, local_sha) = local_snapshot(data_dir, db_path)?;
            let mut updated = config.clone();
            updated.revision = remote.revision;
            updated.last_sync_at = remote.saved_at.clone();
            updated.last_sync_sha = Some(local_sha.clone());
            updated.last_error = None;
            updated.last_merge_at = Some(merged_at);
            updated.last_merge_summary = Some(merge_summary);
            write_config(data_dir, &updated)?;
            save_baseline(data_dir, &merged)?;
            return Ok(CloudTransferInfo { uploaded: false, already_synced: true, revision: remote.revision, saved_at: remote.saved_at, local_sha256: local_sha, size: merged.len() as u64 });
        }
        let payload = json!({
            "expectedRevision": remote.revision,
            "savedAt": chrono::Local::now().to_rfc3339(),
            "device": device,
            "dataBase64": BASE64.encode(&merged),
        });
        let payload_bytes = serde_json::to_vec(&payload).map_err(|err| err.to_string())?;
        let value = run_ssh(data_dir, &config, &format!("upload {}", remote.revision), Some(&payload_bytes))?;
        if value.get("ok").and_then(Value::as_bool) != Some(true) {
            let code = value.get("code").and_then(Value::as_str).unwrap_or("");
            let message = value.get("message").and_then(Value::as_str).unwrap_or("服务器没有接受自动合并上传。");
            if code == "conflict" {
                last_error = format!("自动合并期间服务器又有更新（第 {} 版），正在重试。", value.get("revision").and_then(Value::as_i64).unwrap_or(0));
                continue;
            }
            return Err(format!("自动合并上传失败：{message}"));
        }
        let ack: CloudRemoteInfo = serde_json::from_value(value).map_err(|err| format!("服务器确认格式异常：{err}"))?;
        // Re-check under the local-write lock immediately before replacing the
        // local DB: a record saved during the network/merge work must not be lost.
        let _local_guard = lock_local_changes();
        if local_snapshot_differs(data_dir, db_path, &local_sha)? {
            return Err("同步期间本机又有新记录；服务器已收到旧合并快照，但本机没有写回它，稍后会自动重试并保留新记录。".to_string());
        }
        apply_snapshot_bytes(data_dir, db_path, &merged, Some(&local_bytes))?;
        download_missing_checkup_blobs(data_dir, &config, db_path)?;
        let (_, local_sha) = local_snapshot(data_dir, db_path)?;
        let mut updated = config;
        updated.revision = ack.revision;
        updated.last_sync_at = ack.saved_at.clone();
        updated.last_sync_sha = Some(local_sha.clone());
        updated.last_error = None;
        updated.last_merge_at = Some(merged_at);
        updated.last_merge_summary = Some(merge_summary);
        write_config(data_dir, &updated)?;
        save_baseline(data_dir, &merged)?;
        return Ok(CloudTransferInfo { uploaded: true, already_synced: false, revision: ack.revision, saved_at: ack.saved_at, local_sha256: local_sha, size: merged.len() as u64 });
    }
    Err(format!("已自动合并并重试 5 次，但服务器仍持续更新（{last_error}）。本地数据未丢失，稍后会自动重试。"))
}

pub fn upload_now(data_dir: &Path, db_path: &Path, force: bool) -> Result<CloudTransferInfo, String> {
    let config = load_config(data_dir)?;
    let (snapshot, sha) = local_snapshot(data_dir, db_path)?;
    let remote = remote_status(data_dir, &config)?;

    if remote.has_data && remote.sha256.as_deref() == Some(sha.as_str()) {
        let mut updated = config.clone();
        updated.revision = remote.revision;
        updated.last_sync_at = remote.saved_at.clone();
        updated.last_sync_sha = Some(sha.clone());
        updated.last_error = None;
        write_config(data_dir, &updated)?;
        let _ = save_baseline(data_dir, &snapshot);
        return Ok(CloudTransferInfo {
            uploaded: false,
            already_synced: true,
            revision: remote.revision,
            saved_at: remote.saved_at,
            local_sha256: sha,
            size: snapshot.len() as u64,
        });
    }

    if remote.revision != config.revision && remote.revision != 0 && !force {
        if config.last_sync_sha.as_deref() == Some(sha.as_str()) {
            // No local edits since the last sync: just adopt the newer server snapshot.
            let pulled = pull_now(data_dir, db_path, Some(&sha))?;
            return Ok(CloudTransferInfo {
                uploaded: false,
                already_synced: true,
                revision: pulled.revision,
                saved_at: pulled.saved_at,
                local_sha256: sha,
                size: snapshot.len() as u64,
            });
        }
        // Local edits + newer server revisions (usually from the 24/7 QQ worker):
        // replay local edits on top of the latest server snapshot and upload the
        // merge, instead of showing a conflict error or overwriting either side.
        return reconcile_and_upload(data_dir, db_path);
    }

    upload_missing_checkup_blobs(data_dir, db_path, &config)?;
    let expected = remote.revision;
    let device = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".to_string());
    let payload = json!({
        "expectedRevision": expected,
        "savedAt": chrono::Local::now().to_rfc3339(),
        "device": device,
        "dataBase64": BASE64.encode(&snapshot),
    });
    let payload_bytes = serde_json::to_vec(&payload).map_err(|err| err.to_string())?;
    let value = run_ssh(data_dir, &config, &format!("upload {expected}"), Some(&payload_bytes))?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let code = value.get("code").and_then(Value::as_str).unwrap_or("");
        let message = value.get("message").and_then(Value::as_str).unwrap_or("服务器没有接受这次上传。");
        if code == "conflict" {
            return Err(format!(
                "服务器的版本刚刚发生变化（现在第 {} 版），这次上传没有覆盖它。请刷新后重试，或选择「从服务器恢复」。",
                value.get("revision").and_then(Value::as_i64).unwrap_or(0)
            ));
        }
        return Err(format!("上传到服务器失败：{message}"));
    }
    let ack: CloudRemoteInfo = serde_json::from_value(value).map_err(|err| format!("服务器确认格式异常：{err}"))?;
    let mut updated = config;
    updated.revision = ack.revision;
    updated.last_sync_at = ack.saved_at.clone();
    updated.last_sync_sha = Some(sha.clone());
    updated.last_error = None;
    write_config(data_dir, &updated)?;
    let _ = save_baseline(data_dir, &snapshot);
    Ok(CloudTransferInfo {
        uploaded: true,
        already_synced: false,
        revision: ack.revision,
        saved_at: ack.saved_at,
        local_sha256: sha,
        size: snapshot.len() as u64,
    })
}

fn validate_snapshot_file(path: &Path) -> Result<i64, String> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|err| format!("无法打开下载的数据库快照：{err}"))?;
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(|err| format!("检查下载的快照时出错：{err}"))?;
    if check != "ok" {
        return Err(format!("下载的快照未通过 SQLite 完整性检查：{check}"));
    }
    for table in ["babies", "care_records", "settings"] {
        let exists: i64 = conn
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", params![table], |row| row.get(0))
            .map_err(|err| format!("检查下载的快照时出错：{err}"))?;
        if exists != 1 { return Err(format!("下载的快照缺少数据表 {table}。")); }
    }
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM care_records", [], |row| row.get(0))
        .map_err(|err| format!("读取下载快照的记录数失败：{err}"))?;
    Ok(count)
}

/// Compare the current on-disk snapshot hash with the one captured before a sync.
/// Used only while holding `lock_local_changes`; a mismatch means a save happened
/// during the network wait and the downloaded/merged bytes must not be applied.
fn local_snapshot_differs(data_dir: &Path, db_path: &Path, expected_sha: &str) -> Result<bool, String> {
    let (_, current_sha) = local_snapshot(data_dir, db_path)?;
    Ok(current_sha != expected_sha)
}

/// Download the newest server snapshot and replace the local database. The caller
/// must stop the QQ bot gateways before invoking this and restart them afterwards.
pub fn pull_now(data_dir: &Path, db_path: &Path, expected_local_sha: Option<&str>) -> Result<CloudPullInfo, String> {
    let mut config = load_config(data_dir)?;
    let value = run_ssh(data_dir, &config, "download", None)?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let code = value.get("code").and_then(Value::as_str).unwrap_or("");
        let message = value.get("message").and_then(Value::as_str).unwrap_or("无法从服务器读取快照。");
        if code == "empty" { return Err("服务器上还没有数据快照。".to_string()); }
        return Err(format!("从服务器恢复失败：{message}"));
    }
    let revision = value.get("revision").and_then(Value::as_i64).unwrap_or(0);
    let saved_at = value.get("savedAt").and_then(Value::as_str).map(str::to_string);
    let expected_sha = value.get("sha256").and_then(Value::as_str).unwrap_or("").to_string();
    let encoded = value.get("dataBase64").and_then(Value::as_str).ok_or("服务器返回的快照没有数据。")?;
    let bytes = BASE64.decode(encoded.as_bytes()).map_err(|err| format!("服务器快照解码失败：{err}"))?;
    let actual_sha = sha256_hex(&bytes);
    if expected_sha != actual_sha { return Err("服务器快照的 SHA-256 校验失败，已拒绝恢复。".to_string()); }

    let dir = cloud_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|err| fs_err("创建云存储目录", &dir, err))?;
    let incoming = dir.join("pull-incoming.db");
    fs::write(&incoming, &bytes).map_err(|err| fs_err("写入下载的快照", &incoming, err))?;
    let record_count = match validate_snapshot_file(&incoming) {
        Ok(count) => count,
        Err(err) => { let _ = fs::remove_file(&incoming); return Err(err); }
    };

    // The network download above may take seconds. Re-check the local snapshot
    // under the local-write lock just before applying the downloaded bytes: a
    // record saved while we were waiting must NEVER be overwritten by a pull that
    // was decided when the local DB was still clean.
    let _local_guard = lock_local_changes();
    // Keep a local safety copy of the pre-restore database. The server also keeps
    // its own previous versions, but this makes an accidental click harmless.
    let (current_snapshot, _) = local_snapshot(data_dir, db_path)?;
    if let Some(expected) = expected_local_sha {
        if local_snapshot_differs(data_dir, db_path, expected)? {
            let _ = fs::remove_file(&incoming);
            return Err("同步期间本机又有新记录；本次旧快照没有覆盖本机，稍后会自动合并重试。".to_string());
        }
    }
    let backup_path = dir.join("before-restore.db");
    fs::write(&backup_path, &current_snapshot).map_err(|err| fs_err("写入恢复前备份", &backup_path, err))?;

    // Use SQLite's online Backup API to write the snapshot into the existing
    // database connection instead of replacing the main file. Replacing only
    // the main .db while another app (e.g. a DB viewer) still has the old
    // -wal/-shm open corrupts the view. The backup API handles WAL, locks and
    // existing readers atomically inside SQLite.
    let mut destination = db::connect(db_path).map_err(|err| format!("打开本机数据库进行恢复失败：{err}"))?;
    let source = Connection::open_with_flags(&incoming, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|err| format!("打开待恢复快照失败：{err}"))?;
    {
        let backup = rusqlite::backup::Backup::new(&source, &mut destination)
            .map_err(|err| format!("启动 SQLite 在线恢复失败：{err}"))?;
        backup.run_to_completion(200, std::time::Duration::from_millis(20), None)
            .map_err(|err| format!("写入 SQLite 在线恢复失败：{err}"))?;
    }
    drop(source);
    let after_count: i64 = destination
        .query_row("SELECT COUNT(*) FROM care_records", [], |row| row.get(0))
        .map_err(|err| format!("核对恢复结果失败：{err}"))?;
    drop(destination);
    let _ = fs::remove_file(&incoming);
    if after_count != record_count {
        return Err(format!("恢复后的记录数不一致：期望 {record_count}，实际 {after_count}。本机恢复前备份保留在 {}。", backup_path.display()));
    }
    db::init_db(db_path).map_err(|err| format!("恢复后的数据库初始化失败：{err}"))?;
    download_missing_checkup_blobs(data_dir, &config, db_path)?;

    // After writing through SQLite online backup, the compacted VACUUM hash of
    // the resulting local file may differ from the server hash although the data
    // is identical. Store the local snapshot hash so the background pusher does
    // not immediately upload a redundant revision.
    let (_, local_snapshot_sha) = local_snapshot(data_dir, db_path)?;
    config.revision = revision;
    config.last_sync_at = saved_at.clone();
    config.last_sync_sha = Some(local_snapshot_sha);
    config.last_error = None;
    write_config(data_dir, &config)?;
    let _ = save_baseline(data_dir, &bytes);
    Ok(CloudPullInfo {
        revision,
        saved_at,
        record_count,
        local_backup_path: backup_path.to_string_lossy().to_string(),
    })
}

/// Background pusher: no-op in local mode, and a no-op in server mode when the
/// local snapshot is identical to the last acknowledged upload. Returns true
/// when fresh data was pulled/uploaded, so the UI can refresh immediately.
pub fn auto_sync(data_dir: &Path, db_path: &Path, force_remote_check: bool) -> bool {
    // Only the single background sync loop calls this. Recover from a poisoned
    // mutex rather than making every future sync silently stop forever.
    let _guard = AUTO_SYNC_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let config = match load_config(data_dir) {
        Ok(config) => config,
        Err(_) => return false,
    };
    if config.mode != "server" { return false; }
    if !key_configured(data_dir) || !known_hosts_configured(data_dir) {
        record_error(data_dir, "服务器专用密钥还没有配置好，无法自动同步。");
        return false;
    }
    let (_, sha) = match local_snapshot(data_dir, db_path) {
        Ok(result) => result,
        Err(err) => { record_error(data_dir, &err); return false; }
    };
    if config.last_sync_sha.as_deref() == Some(sha.as_str()) {
        // Local data is clean. The 24/7 server QQ bot may have published a newer
        // revision while this PC was off. Startup forces an immediate check;
        // otherwise remote status is checked at most every 8 seconds.
        if !should_check_remote_now(force_remote_check) { return false; }
        match remote_status(data_dir, &config) {
            Ok(remote) if remote.revision > config.revision => {
                match pull_now(data_dir, db_path, Some(sha.as_str())) {
                    Ok(_) => return true,
                    Err(err) => { record_error(data_dir, &err); return false; }
                }
            }
            Ok(_) => {
                if config.last_error.is_some() {
                    let mut cleared = config;
                    cleared.last_error = None;
                    let _ = write_config(data_dir, &cleared);
                }
                return false;
            }
            Err(err) => { record_error(data_dir, &format!("检查服务器更新失败：{err}")); return false; }
        }
    }
    match upload_now(data_dir, db_path, false) {
        Ok(_) => true,
        Err(err) => { record_error(data_dir, &err); false }
    }
}


/// Daily automatic local snapshot kept in data_dir/backups (14 newest kept).
/// Runs at app startup; skipped if a backup was already made recently.
pub fn auto_local_backup(data_dir: &Path, db_path: &Path) -> Result<(), String> {
    let dir = data_dir.join("backups");
    fs::create_dir_all(&dir).map_err(|err| fs_err("创建本地备份目录", &dir, err))?;
    let newest_modified = fs::read_dir(&dir).ok().into_iter().flatten().filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.metadata().ok().and_then(|meta| meta.modified().ok()))
        .max();
    if let Some(modified) = newest_modified {
        if modified.elapsed().map(|age| age.as_secs() < 20 * 3600).unwrap_or(false) { return Ok(()); }
    }
    let (bytes, _) = local_snapshot(data_dir, db_path)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let path = dir.join(format!("baby-growth-{stamp}.db"));
    let tmp = dir.join(format!("baby-growth-{stamp}.db.tmp"));
    fs::write(&tmp, &bytes).map_err(|err| fs_err("写入本地自动备份", &tmp, err))?;
    match fs::rename(&tmp, &path) {
        Ok(()) => {}
        Err(_) => { fs::write(&path, &bytes).map_err(|err| fs_err("写入本地自动备份", &path, err))?; let _ = fs::remove_file(&tmp); }
    }
    // Keep the backup self-contained: copy every checkup attachment the
    // snapshot references beside the .db (same stem + "-files").
    let file_backup_dir = dir.join(format!("baby-growth-{stamp}-files"));
    let copy_result = db::connect(db_path).map_err(|err| format!("读取体检附件索引失败：{err}"))
        .and_then(|conn| crate::checkups::copy_referenced_to_dir(&conn, data_dir, &file_backup_dir));
    match copy_result {
        Ok(0) => { let _ = fs::remove_dir(&file_backup_dir); }
        Ok(_) => {}
        Err(err) => {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_dir_all(&file_backup_dir);
            return Err(format!("本地自动备份未完成（已删除不完整的新备份）：{err}"));
        }
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&dir).ok().into_iter().flatten().filter_map(|entry| entry.ok())
        .map(|entry| entry.path()).filter(|path| path.file_name().and_then(|name| name.to_str()).map(|name| name.starts_with("baby-growth-") && name.ends_with(".db")).unwrap_or(false))
        .collect();
    files.sort();
    while files.len() > 14 {
        if let Some(oldest) = files.first().cloned() {
            let _ = fs::remove_file(&oldest);
            if let Some(stem) = oldest.file_stem().and_then(|stem| stem.to_str()) {
                let _ = fs::remove_dir_all(dir.join(format!("{stem}-files")));
            }
            files.remove(0);
        }
    }
    Ok(())
}

fn record_error(data_dir: &Path, message: &str) {
    if let Ok(mut config) = load_config(data_dir) {
        if config.last_error.as_deref() != Some(message) {
            config.last_error = Some(message.to_string());
            let _ = write_config(data_dir, &config);
        }
    }
}



#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RecordInput;


    #[test]
    fn three_way_merge_replays_local_edits_onto_newer_remote_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let base_path = dir.path().join("merge-base.db");
        db::init_db(&base_path).unwrap();
        let (rec_a, rec_b, rec_local_new, rec_remote_new) = {
            let conn = db::connect(&base_path).unwrap();
            let baby = db::create_baby(&conn, "小满", "2026-11-02", "girl").unwrap();
            let mk = |at: &str, ml: f64| RecordInput { kind: "feeding".into(), recorded_at: at.into(), amount_ml: Some(ml), ..Default::default() };
            let a = db::save_record(&conn, &mk("2026-12-21T08:00:00", 100.0), "manual").unwrap().id;
            let b = db::save_record(&conn, &mk("2026-12-21T09:00:00", 50.0), "manual").unwrap().id;
            let c = db::save_record(&conn, &mk("2026-12-21T10:00:00", 70.0), "manual").unwrap().id;
            (a, b, c, baby.id)
        };
        let (base_bytes, _) = local_snapshot(data_dir, &base_path).unwrap();

        // Local side: edit rec_b and add a new record (auto id 4).
        let local_path = dir.path().join("merge-local.db");
        fs::write(&local_path, &base_bytes).unwrap();
        let local_new_id = {
            let conn = db::connect(&local_path).unwrap();
            conn.execute("UPDATE care_records SET amount_ml = 60, updated_at = '2026-12-21T20:00:00' WHERE id = ?1", params![rec_b]).unwrap();
            let row = RecordInput { kind: "feeding".into(), recorded_at: "2026-12-21T20:00:00".into(), amount_ml: Some(33.0), ..Default::default() };
            db::save_record(&conn, &row, "manual").unwrap().id
        };
        // Remote side: another remote change + a different new record with the SAME new id.
        let remote_path = dir.path().join("merge-remote.db");
        fs::write(&remote_path, &base_bytes).unwrap();
        let remote_new_id = {
            let conn = db::connect(&remote_path).unwrap();
            conn.execute("UPDATE care_records SET amount_ml = 80, updated_at = '2026-12-21T20:01:00' WHERE id = ?1", params![rec_a]).unwrap();
            let row = RecordInput { kind: "feeding".into(), recorded_at: "2026-12-21T20:01:00".into(), amount_ml: Some(44.0), ..Default::default() };
            db::save_record(&conn, &row, "manual").unwrap().id
        };
        assert_eq!(local_new_id, remote_new_id, "both independent inserts should collide on id 4");
        let (local_bytes, _) = local_snapshot(data_dir, &local_path).unwrap();
        let (remote_bytes, _) = local_snapshot(data_dir, &remote_path).unwrap();

        let (merged, report) = merge_three_snapshots(&base_bytes, &local_bytes, &remote_bytes, &dir.path().join("merge-work")).unwrap();
        assert_eq!(report.local_applied, 2);
        assert_eq!(report.id_renumbered, 1);
        let merged_path = dir.path().join("merge-result.db");
        fs::write(&merged_path, &merged).unwrap();
        let conn = db::connect(&merged_path).unwrap();
        let amount_b: f64 = conn.query_row("SELECT amount_ml FROM care_records WHERE id=?1", params![rec_b], |r| r.get(0)).unwrap();
        let amount_a: f64 = conn.query_row("SELECT amount_ml FROM care_records WHERE id=?1", params![rec_a], |r| r.get(0)).unwrap();
        assert_eq!(amount_b, 60.0, "local edit replayed");
        assert_eq!(amount_a, 80.0, "remote change preserved");
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM care_records", [], |r| r.get(0)).unwrap();
        assert_eq!(total, 5, "all base rows plus both independent new rows survive");
        let local_payload: f64 = conn.query_row("SELECT amount_ml FROM care_records WHERE amount_ml = 33.0", [], |r| r.get(0)).unwrap();
        let remote_payload: f64 = conn.query_row("SELECT amount_ml FROM care_records WHERE amount_ml = 44.0", [], |r| r.get(0)).unwrap();
        assert_eq!((local_payload, remote_payload), (33.0, 44.0));
        assert!(conn.query_row("SELECT 1 FROM care_records WHERE id = 5", [], |_| Ok(())).is_ok(), "collided local insert got a fresh id");
    }


    #[test]
    fn three_way_merge_keeps_checkup_metadata_and_attachment_refs() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let base_path = data_dir.join("checkup-base.db");
        db::init_db(&base_path).unwrap();
        {
            let conn = db::connect(&base_path).unwrap();
            db::create_baby(&conn, "小满", "2026-11-02", "girl").unwrap();
        }
        let (base_bytes, _) = local_snapshot(data_dir, &base_path).unwrap();
        let local_path = data_dir.join("checkup-local.db");
        let remote_path = data_dir.join("checkup-remote.db");
        fs::write(&local_path, &base_bytes).unwrap();
        fs::write(&remote_path, &base_bytes).unwrap();
        let source = data_dir.join("report.pdf");
        fs::write(&source, b"%PDF-1.4\ncheckup merge attachment\n").unwrap();
        let (sha, rec_id) = {
            let conn = db::connect(&local_path).unwrap();
            let staged = crate::checkups::import_file(data_dir, &source).unwrap();
            let record = crate::checkups::save_checkup(&conn, data_dir, crate::checkups::CheckupInput {
                id: None, checkup_date: "2026-12-22".into(), title: "儿保体检".into(), checkup_type: "儿童保健体检".into(), record_kind: "exam_report".into(),
                hospital: "社区医院".into(), department: "儿保科".into(), notes: "合并测试".into(),
                files: vec![crate::checkups::CheckupFileInput { sha256: staged.sha256.clone(), original_name: staged.original_name, mime: staged.mime }],
            }).unwrap();
            (staged.sha256, record.id)
        };
        {
            let conn = db::connect(&remote_path).unwrap();
            db::save_record(&conn, &RecordInput { kind: "feeding".into(), recorded_at: "2026-12-22T08:00:00".into(), amount_ml: Some(120.0), ..Default::default() }, "manual").unwrap();
        }
        let (local_bytes, _) = local_snapshot(data_dir, &local_path).unwrap();
        let (remote_bytes, _) = local_snapshot(data_dir, &remote_path).unwrap();
        let (merged, report) = merge_three_snapshots(&base_bytes, &local_bytes, &remote_bytes, &data_dir.join("checkup-merge-work")).unwrap();
        assert!(report.local_applied >= 2, "local checkup + file should be replayed: {report:?}");
        let merged_path = data_dir.join("checkup-merged.db");
        fs::write(&merged_path, &merged).unwrap();
        let conn = db::connect(&merged_path).unwrap();
        let (title, files, file_sha): (String, i64, String) = conn.query_row(
            "SELECT r.title, COUNT(f.id), COALESCE(MIN(f.sha256), '') FROM checkup_records r LEFT JOIN checkup_files f ON f.checkup_id = r.id WHERE r.id = ?1 GROUP BY r.id",
            params![rec_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap();
        assert_eq!(title, "儿保体检");
        assert_eq!(files, 1);
        assert_eq!(file_sha, sha);
        let feed: i64 = conn.query_row("SELECT COUNT(*) FROM care_records WHERE kind = 'feeding' AND amount_ml = 120", [], |row| row.get(0)).unwrap();
        assert_eq!(feed, 1, "remote feeding added while local added a checkup must both survive");
    }


    #[test]
    fn daily_local_backup_copies_referenced_checkup_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let db_path = data_dir.join("backup-checkup.db");
        db::init_db(&db_path).unwrap();
        let conn = db::connect(&db_path).unwrap();
        db::create_baby(&conn, "小满", "2026-11-02", "girl").unwrap();
        let source = data_dir.join("backup-test.pdf");
        fs::write(&source, b"%PDF-1.4\nbackup attachment test\n").unwrap();
        let staged = crate::checkups::import_file(data_dir, &source).unwrap();
        crate::checkups::save_checkup(&conn, data_dir, crate::checkups::CheckupInput {
            id: None, checkup_date: "2026-12-22".into(), title: "备份测试".into(), checkup_type: "儿童保健体检".into(), record_kind: "exam_report".into(),
            hospital: "".into(), department: "".into(), notes: "".into(),
            files: vec![crate::checkups::CheckupFileInput { sha256: staged.sha256.clone(), original_name: staged.original_name, mime: staged.mime }],
        }).unwrap();
        drop(conn);
        auto_local_backup(data_dir, &db_path).unwrap();
        let backups = data_dir.join("backups");
        let db_entry = fs::read_dir(&backups).unwrap().filter_map(|e| e.ok()).find(|e| e.path().extension().and_then(|x| x.to_str()) == Some("db")).unwrap().path();
        let stem = db_entry.file_stem().unwrap().to_str().unwrap();
        let files_dir = backups.join(format!("{stem}-files"));
        assert!(files_dir.join(&staged.sha256).is_file(), "referenced checkup blob should be copied beside the local backup: {}", files_dir.display());
    }

    #[test]
    fn snapshot_is_deterministic_and_status_detects_local_changes() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().to_path_buf();
        let db_path = data_dir.join("cloud-test.db");
        db::init_db(&db_path).unwrap();
        let conn = db::connect(&db_path).unwrap();
        db::create_baby(&conn, "小满", "2026-11-02", "girl").unwrap();
        db::save_record(&conn, &RecordInput { kind: "feeding".into(), recorded_at: "2026-12-20T12:00:00".into(), amount_ml: Some(50.0), ..Default::default() }, "manual").unwrap();
        drop(conn);
        let (first, sha1) = local_snapshot(&data_dir, &db_path).unwrap();
        let (second, sha2) = local_snapshot(&data_dir, &db_path).unwrap();
        assert_eq!(first, second, "VACUUM INTO must produce stable snapshots for the unchanged DB");
        assert_eq!(sha1, sha2);
        assert_eq!(sha1.len(), 64);
        let status = status(&data_dir, &db_path).unwrap();
        assert_eq!(status.local_record_count, 1);
        assert!(status.dirty, "no acknowledged server revision equals this snapshot yet");
    }

    #[test]
    fn connection_validation_and_mode_guard_work_without_network() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().to_path_buf();
        let db_path = data_dir.join("cloud-config-test.db");
        db::init_db(&db_path).unwrap();
        let bad = save_connection(&data_dir, &db_path, "http://cloud.example.com".into(), 22, "root".into()).unwrap_err();
        assert!(bad.contains("不要带 http://"), "{bad}");
        let ok = save_connection(&data_dir, &db_path, " cloud.example.com ".into(), 22, " root ".into()).unwrap();
        assert_eq!(ok.config.host, "cloud.example.com");
        assert_eq!(ok.config.user, "root");
        assert_eq!(ok.config.mode, "local");
        let cfg = load_config(&data_dir).unwrap();
        assert_eq!(cfg.port, 22);
        let blocked = set_mode(&data_dir, &db_path, "server").unwrap_err();
        assert!(blocked.contains("专用密钥"), "{blocked}");
        assert_eq!(load_config(&data_dir).unwrap().mode, "local");
    }

    #[tokio::test]
    async fn local_change_notify_wakes_sync_waiter_without_poll_delay() {
        notify_local_change();
        let woke = tokio::time::timeout(std::time::Duration::from_millis(500), wait_for_sync_trigger()).await;
        assert!(woke.is_ok(), "notify should immediately satisfy the sync waiter");
    }

    #[test]
    fn cloud_host_default_comes_only_from_environment_values() {
        assert_eq!(default_host_from(None, None), "");
        assert_eq!(default_host_from(Some("  cloud.example.com  "), None), "cloud.example.com");
        assert_eq!(default_host_from(Some("   "), Some("build.example.com")), "build.example.com");
        assert_eq!(default_host_from(Some("runtime.example.com"), Some("build.example.com")), "runtime.example.com");
    }

    #[test]
    #[cfg(windows)]
    fn hung_child_is_killed_at_deadline_so_sync_loop_is_not_blocked_forever() {
        let mut child = Command::new("C:\\Windows\\System32\\ping.exe")
            .args(["-n", "20", "127.0.0.1"])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().unwrap();
        let started = std::time::Instant::now();
        let timed_out = wait_for_child_with_timeout(&mut child, std::time::Duration::from_millis(150)).unwrap();
        assert!(timed_out, "long-running child should hit the deadline");
        assert!(started.elapsed() < std::time::Duration::from_secs(3), "timeout path should be prompt");
        assert!(child.try_wait().unwrap().is_some(), "hung child must be killed before returning");
    }

    #[test]
    fn local_snapshot_differs_detects_medication_saved_during_pull_wait() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let db_path = data_dir.join("race.db");
        db::init_db(&db_path).unwrap();
        {
            let conn = db::connect(&db_path).unwrap();
            db::create_baby(&conn, "小满", "2026-08-04", "girl").unwrap();
            db::save_record(&conn, &RecordInput { kind: "feeding".into(), recorded_at: "2026-12-24T10:15:00".into(), amount_ml: Some(120.0), ..Default::default() }, "manual").unwrap();
        }
        let (_, snapshot_before_wait) = local_snapshot(data_dir, &db_path).unwrap();
        assert!(!local_snapshot_differs(data_dir, &db_path, &snapshot_before_wait).unwrap());
        // Simulate the user saving medicine while the pull was waiting on SSH.
        {
            let conn = db::connect(&db_path).unwrap();
            db::save_record(&conn, &RecordInput { kind: "medication".into(), recorded_at: "2026-12-24T10:16:00".into(), med_name: Some("维生素 D3".into()), dose: Some("1滴".into()), ..Default::default() }, "manual").unwrap();
            let meds = db::list_records(&conn, Some("medication"), None, None, None).unwrap();
            assert_eq!(meds.len(), 1);
        }
        // The guarded pull must notice this and skip apply instead of overwriting id844.
        assert!(local_snapshot_differs(data_dir, &db_path, &snapshot_before_wait).unwrap());
        let conn = db::connect(&db_path).unwrap();
        assert_eq!(db::list_records(&conn, Some("medication"), None, None, None).unwrap().len(), 1);
    }
}
