//! QQ Open Platform official bot adapter (AppID + AppSecret).
//!
//! Flow (per the current official docs):
//! 1. POST https://api.bot.qq.com/app/getAppAccessToken with appId + clientSecret
//! 2. GET  https://api.bot.qq.com/gateway with `Authorization: QQBot <token>`
//! 3. Connect WebSocket, wait for Hello (op 10), send Identify (op 2) with
//!    intents = 1 << 25 (GROUP_AND_C2C_EVENT)
//! 4. Heartbeat (op 1) / ACK (op 11) and dispatch events (op 0):
//!    C2C_MESSAGE_CREATE and GROUP_AT_MESSAGE_CREATE
//! 5. Reply passively with POST /v2/users/{user_openid}/messages or
//!    POST /v2/groups/{group_openid}/messages using `msg_id` + `msg_seq`.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::Mutex as TokioMutex;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

use super::parser::{self, ParsedCommand};
use super::service::{self, ChatContext, PendingBindState};
use crate::db;
use crate::models::{BotConfig, BotStatus};

const OFFICIAL_API_BASE: &str = "https://api.bot.qq.com";
const GROUP_AND_C2C_EVENT: u64 = 1 << 25;

/// The production adapter always talks to the official HTTPS endpoint. Tests
/// may point it at a loopback mock server through an environment variable.
fn official_api_base() -> String {
    #[cfg(test)]
    {
        if let Ok(value) = std::env::var("BABY_GROWTH_OFFICIAL_API_BASE_FOR_TEST") {
            let trimmed = value.trim().trim_end_matches('/');
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    OFFICIAL_API_BASE.to_string()
}

fn gateway_url_allowed(url: &str) -> bool {
    if url.starts_with("wss://") {
        return true;
    }
    #[cfg(test)]
    {
        url.starts_with("ws://127.0.0.1:") || url.starts_with("ws://localhost:")
    }
    #[cfg(not(test))]
    {
        let _ = url;
        false
    }
}
const MESSAGE_CONTENT_LIMIT: usize = 1600;

type OfficialSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

fn value_to_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Stable numeric surrogate for official OpenID strings, because the existing
/// binding/log tables use 64-bit numeric ids. Actual API calls always use the
/// original OpenID strings; this value is only an internal key.
pub fn stable_id(namespace: &str, openid: &str) -> i64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in namespace.as_bytes().iter().chain([b':'].iter()).chain(openid.as_bytes()) {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (hash & 0x7fff_ffff_ffff_ffff) as i64
}

// ---------------------------------------------------------------------------
// Validation + token helpers
// ---------------------------------------------------------------------------

pub fn validate_config(config: &BotConfig) -> Result<(), String> {
    let app_id = config.official_app_id.trim();
    if app_id.is_empty() {
        return Err("请填写 QQ 机器人 AppID（在 QQ 开放平台机器人页面复制）。".to_string());
    }
    if !app_id.chars().all(|c| c.is_ascii_digit()) || app_id.len() > 32 {
        return Err("AppID 应为 QQ 开放平台提供的数字 ID，请检查是否复制完整。".to_string());
    }
    let secret = config.official_app_secret.trim();
    if secret.is_empty() {
        return Err("请填写 QQ 机器人 AppSecret（在 QQ 开放平台机器人页面复制）。".to_string());
    }
    let secret_len = secret.chars().count();
    if secret_len < 8 || secret_len > 256 || secret.chars().any(|c| c.is_whitespace()) {
        return Err("AppSecret 格式不正确，请检查是否复制完整且没有空格。".to_string());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct OfficialToken {
    pub access_token: String,
    pub expires_in: i64,
}

pub fn parse_token_response(body: &Value) -> Result<OfficialToken, String> {
    if let Some(token) = body.get("access_token").and_then(Value::as_str).filter(|t| !t.is_empty()) {
        let expires_in = body.get("expires_in").and_then(value_to_i64).unwrap_or(7200).max(60);
        return Ok(OfficialToken {
            access_token: token.to_string(),
            expires_in,
        });
    }
    let code = body.get("code").and_then(value_to_i64).unwrap_or(0);
    let message = body.get("message").and_then(Value::as_str).unwrap_or("").trim();
    Err(token_error_message(code, message))
}

fn token_error_message(code: i64, message: &str) -> String {
    match code {
        100016 => "AppID 或 AppSecret 不正确，请到 QQ 开放平台核对机器人凭证后重新填写。".to_string(),
        100007 => "AppID 无效，或机器人状态异常（请检查 AppID，以及机器人是否已被下架或封禁）。".to_string(),
        10004 => "QQ 开放平台找不到这个 AppID 对应的机器人，请检查 AppID 是否填写正确。".to_string(),
        100001 => "获取 QQ 官方访问凭证太频繁，请稍等约一分钟再试。".to_string(),
        _ if !message.is_empty() => format!("获取 QQ 官方访问凭证失败（错误码 {code}：{message}）。"),
        _ => format!("获取 QQ 官方访问凭证失败（错误码 {code}）。"),
    }
}

async fn read_json(response: reqwest::Response) -> Result<(u16, Value), String> {
    let status = response.status().as_u16();
    let text = response
        .text()
        .await
        .map_err(|err| format!("读取 QQ 官方接口响应失败：{err}"))?;
    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
    Ok((status, body))
}

async fn fetch_access_token(client: &Client, app_id: &str, app_secret: &str) -> Result<OfficialToken, String> {
    let response = client
        .post(format!("{}/app/getAppAccessToken", official_api_base()))
        .json(&json!({ "appId": app_id.trim(), "clientSecret": app_secret.trim() }))
        .send()
        .await
        .map_err(|err| format!("无法连接 QQ 开放平台：{err}。请检查这台电脑的网络连接。"))?;
    let (_, body) = read_json(response).await?;
    parse_token_response(&body)
}

fn api_error_message(status: u16, body: &Value) -> String {
    let err_code = body.get("err_code").and_then(value_to_i64).unwrap_or(0);
    let message = body.get("message").and_then(Value::as_str).unwrap_or("").trim();
    if status == 401 || err_code == 40011027 {
        return "QQ 官方接口鉴权失败；如果刚修改了凭证，请重新保存配置。".to_string();
    }
    if err_code == 11253 || err_code == 11254 {
        return "这个机器人还没有获得对应的 QQ 官方接口权限。请到 QQ 开放平台检查私聊/群聊能力的开通状态。".to_string();
    }
    if err_code == 40034105 {
        return "群聊主动消息开关未开启。请让群主或管理员在群机器人资料卡中打开「机器人主动在群聊内发言」，或者先在群里 @机器人 再对话。".to_string();
    }
    if err_code == 40054013 {
        return "对方已经关闭主动消息推送或拒收消息，请让对方重新与机器人对话。".to_string();
    }
    if !message.is_empty() {
        format!("QQ 官方接口返回错误（{err_code}：{message}）。")
    } else if status == 429 {
        "QQ 官方接口请求太频繁，请稍后再试。".to_string()
    } else {
        format!("QQ 官方接口请求失败（HTTP {status}，错误码 {err_code}）。")
    }
}

async fn get_gateway_url(client: &Client, access_token: &str) -> Result<String, String> {
    let response = client
        .get(format!("{}/gateway", official_api_base()))
        .header("Authorization", format!("QQBot {access_token}"))
        .send()
        .await
        .map_err(|err| format!("无法连接 QQ 官方网关：{err}。请检查网络连接。"))?;
    let (status, body) = read_json(response).await?;
    if (200..300).contains(&status) {
        if let Some(url) = body.get("url").and_then(Value::as_str).filter(|u| gateway_url_allowed(u)) {
            return Ok(url.to_string());
        }
    }
    Err(api_error_message(status, &body))
}

struct RecentEventIds {
    order: VecDeque<String>,
    set: HashSet<String>,
    capacity: usize,
}

impl RecentEventIds {
    fn new(capacity: usize) -> Self {
        Self {
            order: VecDeque::new(),
            set: HashSet::new(),
            capacity: capacity.max(1),
        }
    }

    /// Returns true for a new event id. Duplicate deliveries are ignored so a
    /// reconnect cannot create the same record twice.
    fn insert(&mut self, id: &str) -> bool {
        if self.set.contains(id) {
            return false;
        }
        if self.order.len() >= self.capacity {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        self.order.push_back(id.to_string());
        self.set.insert(id.to_string());
        true
    }
}

// ---------------------------------------------------------------------------
// Manager (same lifecycle shape as the OneBot gateway manager)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct OfficialStats {
    connected: bool,
    last_event_at: Option<String>,
    self_id: Option<String>,
    last_error: Option<String>,
}

struct RunningOfficial {
    task: JoinHandle<()>,
    stats: Arc<StdMutex<OfficialStats>>,
    started_at: String,
}

#[derive(Default)]
struct OfficialInner {
    running: Option<RunningOfficial>,
    last_error: Option<String>,
}

#[derive(Default)]
pub struct OfficialManager {
    inner: TokioMutex<OfficialInner>,
}

fn stop_running(running: Option<RunningOfficial>) {
    if let Some(running) = running {
        running.task.abort();
    }
}

fn official_status(inner: &OfficialInner) -> BotStatus {
    match &inner.running {
        Some(running) => {
            let stats = running.stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            BotStatus {
                running: true,
                connected_clients: if stats.connected { 1 } else { 0 },
                listening: Some("QQ 官方机器人 · WebSocket 网关".to_string()),
                started_at: Some(running.started_at.clone()),
                last_event_at: stats.last_event_at.clone(),
                self_id: stats.self_id.clone(),
                last_error: stats.last_error.clone(),
            }
        }
        None => BotStatus {
            running: false,
            last_error: inner.last_error.clone(),
            ..Default::default()
        },
    }
}

impl OfficialManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn status(&self) -> BotStatus {
        let inner = self.inner.lock().await;
        official_status(&inner)
    }

    async fn record_error(&self, message: String) -> BotStatus {
        let mut inner = self.inner.lock().await;
        stop_running(inner.running.take());
        inner.last_error = Some(message);
        official_status(&inner)
    }

    pub async fn start(&self, db_path: PathBuf, config: BotConfig, pending: PendingBindState) -> BotStatus {
        if let Err(message) = validate_config(&config) {
            return self.record_error(message).await;
        }
        let client = match Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("BabyGrowthRecord/", env!("CARGO_PKG_VERSION")))
            .build()
        {
            Ok(client) => client,
            Err(err) => return self.record_error(format!("初始化官方机器人网络客户端失败：{err}")).await,
        };

        let mut inner = self.inner.lock().await;
        stop_running(inner.running.take());
        let stats = Arc::new(StdMutex::new(OfficialStats::default()));
        let worker_stats = stats.clone();
        let worker_config = config.clone();
        let worker_db = db_path.clone();
        let worker_pending = pending.clone();
        let task = tokio::spawn(async move {
            official_worker(worker_db, worker_config, worker_pending, worker_stats, client).await;
        });
        inner.running = Some(RunningOfficial {
            task,
            stats,
            started_at: db::now_string(),
        });
        inner.last_error = None;
        official_status(&inner)
    }

    pub async fn stop(&self) -> BotStatus {
        let mut inner = self.inner.lock().await;
        stop_running(inner.running.take());
        inner.last_error = None;
        official_status(&inner)
    }
}

fn system_log(db_path: &Path, content: &str) {
    if let Ok(conn) = db::connect(db_path) {
        let _ = db::insert_bot_log(&conn, "system", "QQ 官方机器人", content);
    }
}

fn message_log(db_path: &Path, direction: &str, peer: &str, content: &str) {
    if let Ok(conn) = db::connect(db_path) {
        let _ = db::insert_bot_log(&conn, direction, peer, content);
    }
}

async fn official_worker(
    db_path: PathBuf,
    config: BotConfig,
    pending: PendingBindState,
    stats: Arc<StdMutex<OfficialStats>>,
    client: Client,
) {
    let mut retry_delay_secs: u64 = 2;
    let mut recent = RecentEventIds::new(300);

    loop {
        let result = run_official_connection(&db_path, &config, &pending, &stats, &client, &mut recent).await;
        let (was_connected, previous_error) = {
            let mut state = stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let was_connected = state.connected;
            let previous_error = state.last_error.clone();
            state.connected = false;
            if let Err(error) = &result {
                state.last_error = Some(error.clone());
            }
            (was_connected, previous_error)
        };

        if let Err(error) = result {
            if previous_error.as_deref() != Some(error.as_str()) {
                system_log(&db_path, &format!("官方机器人连接中断：{error}（将自动重试）"));
            }
        }

        if was_connected {
            retry_delay_secs = 2;
        } else {
            retry_delay_secs = (retry_delay_secs * 2).min(30);
        }
        tokio::time::sleep(Duration::from_secs(retry_delay_secs)).await;
    }
}

async fn ws_send(ws: &mut OfficialSocket, payload: &Value) -> Result<(), String> {
    let text = serde_json::to_string(payload).map_err(|err| format!("序列化网关消息失败：{err}"))?;
    ws.send(WsMessage::Text(text.into()))
        .await
        .map_err(|err| format!("发送 QQ 官方网关消息失败：{err}"))
}

async fn run_official_connection(
    db_path: &Path,
    config: &BotConfig,
    pending: &PendingBindState,
    stats: &Arc<StdMutex<OfficialStats>>,
    client: &Client,
    recent: &mut RecentEventIds,
) -> Result<(), String> {
    let mut access_token = fetch_access_token(client, &config.official_app_id, &config.official_app_secret)
        .await?
        .access_token;
    let gateway_url = get_gateway_url(client, &access_token).await?;

    let (mut ws, _) = tokio::time::timeout(Duration::from_secs(20), connect_async(gateway_url.as_str()))
        .await
        .map_err(|_| "连接 QQ 官方网关超时，请检查网络连接。".to_string())?
        .map_err(|err| format!("连接 QQ 官方网关失败：{err}"))?;

    let mut heartbeat_interval: Option<Duration> = None;
    let mut next_heartbeat: Option<tokio::time::Instant> = None;
    let mut last_seq: Option<i64> = None;
    let mut identify_sent = false;
    if let Ok(conn) = db::connect(db_path) {
        if let Ok(reset) = db::reset_sending_reminders(&conn) {
            if reset > 0 { system_log(db_path, &format!("恢复了 {reset} 条未确认发送的提醒，等待重试。")); }
        }
    }
    let mut reminder_tick = tokio::time::interval(Duration::from_secs(2));
    reminder_tick.tick().await; // consume the immediate first tick

    loop {
        let heartbeat_sleep = async move {
            match next_heartbeat {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            maybe_frame = ws.next() => {
                let Some(frame) = maybe_frame else {
                    return Err("QQ 官方网关连接已断开。".to_string());
                };
                let frame = frame.map_err(|err| format!("QQ 官方网关连接错误：{err}"))?;
                match frame {
                    WsMessage::Text(text) => {
                        let payload: Value = serde_json::from_str(text.as_str())
                            .map_err(|err| format!("QQ 官方网关消息解析失败：{err}"))?;
                        if let Some(seq) = payload.get("s").and_then(value_to_i64) {
                            last_seq = Some(seq);
                        }
                        let op = payload.get("op").and_then(value_to_i64).unwrap_or(-1);
                        match op {
                            10 => {
                                let interval_ms = payload
                                    .pointer("/d/heartbeat_interval")
                                    .and_then(value_to_i64)
                                    .unwrap_or(45_000)
                                    .clamp(5_000, 120_000) as u64;
                                let interval = Duration::from_millis(interval_ms);
                                heartbeat_interval = Some(interval);
                                next_heartbeat = Some(tokio::time::Instant::now() + interval);
                                let identify = json!({
                                    "op": 2,
                                    "d": {
                                        "token": format!("QQBot {access_token}"),
                                        "intents": GROUP_AND_C2C_EVENT,
                                        "shard": [0, 1],
                                        "properties": {
                                            "$os": "Windows",
                                            "$browser": "baby-growth-record",
                                            "$device": "baby-growth-record"
                                        }
                                    }
                                });
                                ws_send(&mut ws, &identify).await?;
                                identify_sent = true;
                            }
                            1 => {
                                // The server may ask for an immediate heartbeat.
                                ws_send(&mut ws, &json!({ "op": 1, "d": last_seq })).await?;
                            }
                            11 => {}
                            7 => return Err("QQ 官方网关要求重新连接。".to_string()),
                            9 => return Err("QQ 官方网关拒绝了本次会话（请检查 intents 权限或凭证）。".to_string()),
                            0 => {
                                let event_type = payload.get("t").and_then(Value::as_str).unwrap_or("");
                                let data = payload.get("d").cloned().unwrap_or(Value::Null);
                                {
                                    let mut state = stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                    state.last_event_at = Some(db::now_string());
                                }
                                match event_type {
                                    "READY" => {
                                        let username = data.pointer("/user/username").and_then(Value::as_str).unwrap_or("QQ 官方机器人");
                                        let user_id = data.pointer("/user/id").and_then(Value::as_str).unwrap_or("");
                                        {
                                            let mut state = stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                            state.connected = true;
                                            state.last_error = None;
                                            state.self_id = Some(if user_id.is_empty() {
                                                username.to_string()
                                            } else {
                                                format!("{username}（{user_id}）")
                                            });
                                        }
                                        system_log(db_path, &format!("已连接 QQ 官方机器人网关：{username}"));
                                    }
                                    "RESUMED" => {
                                        let mut state = stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                        state.connected = true;
                                        state.last_error = None;
                                    }
                                    "C2C_MESSAGE_CREATE" => {
                                        handle_official_message(
                                            db_path, config, pending, client, &mut access_token, true, true, &data, recent,
                                        ).await;
                                    }
                                    "GROUP_AT_MESSAGE_CREATE" => {
                                        if config.allow_group {
                                            handle_official_message(
                                                db_path, config, pending, client, &mut access_token, false, true, &data, recent,
                                            ).await;
                                        }
                                    }
                                    "GROUP_MESSAGE_CREATE" => {
                                        // Full mode: delivered after enabling “接收所有消息” on the
                                        // QQ Open Platform. The event has the same fields as the
                                        // @-event. Only process messages that clearly look like a
                                        // baby-diary command from an already bound group member, so
                                        // ordinary group chatter is never logged or answered.
                                        if config.allow_group {
                                            let addressed = data
                                                .get("mentions")
                                                .and_then(Value::as_array)
                                                .is_some_and(|mentions| {
                                                    mentions.iter().any(|mention| {
                                                        mention.get("is_you").and_then(Value::as_bool) == Some(true)
                                                    })
                                                });
                                            handle_official_message(
                                                db_path, config, pending, client, &mut access_token, false, addressed, &data, recent,
                                            ).await;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                    WsMessage::Ping(payload) => {
                        let _ = ws.send(WsMessage::Pong(payload)).await;
                    }
                    WsMessage::Close(_) => return Err("QQ 官方网关关闭了连接。".to_string()),
                    _ => {}
                }
            }
            _ = reminder_tick.tick() => {
                let connected = stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).connected;
                if connected {
                    deliver_due_reminders(db_path, config, client, &mut access_token).await;
                }
            }
            _ = heartbeat_sleep, if next_heartbeat.is_some() => {
                if !identify_sent {
                    continue;
                }
                ws_send(&mut ws, &json!({ "op": 1, "d": last_seq })).await?;
                if let Some(interval) = heartbeat_interval {
                    next_heartbeat = Some(tokio::time::Instant::now() + interval);
                }
            }
        }
    }
}

enum OfficialTarget {
    Private { user_openid: String },
    Group { group_openid: String },
}

fn strip_mention_markup(input: &str) -> String {
    // GROUP_MESSAGE_CREATE represents @someone as <@member_openid> / <@all>.
    // They are routing metadata, not diary text, so remove them before parsing.
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<@") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find('>') {
            out.push(' ');
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[allow(clippy::too_many_arguments)]
async fn handle_official_message(
    db_path: &Path,
    config: &BotConfig,
    pending: &PendingBindState,
    client: &Client,
    access_token: &mut String,
    is_private: bool,
    // True when this message is a private chat, an @-event, or a full-mode
    // group message whose mentions include the bot (`is_you: true`).
    addressed: bool,
    data: &Value,
    recent: &mut RecentEventIds,
) {
    let Some(msg_id) = data.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) else {
        return;
    };
    if data.pointer("/author/bot").and_then(Value::as_bool) == Some(true) {
        return; // never respond to another bot / our own mirrored message
    }

    let raw_content = data.get("content").and_then(Value::as_str).unwrap_or("");
    let content = if is_private {
        raw_content.trim().to_string()
    } else {
        strip_mention_markup(raw_content)
    };
    let (display_name, user_key, group_key, chat_type, target) = if is_private {
        let user_openid = data
            .pointer("/author/user_openid")
            .and_then(Value::as_str)
            .or_else(|| data.pointer("/author/id").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        if user_openid.is_empty() {
            system_log(db_path, "收到单聊事件但缺少 author.user_openid，已忽略。");
            return;
        }
        let display_name = data
            .pointer("/author/username")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("QQ 用户")
            .chars()
            .take(40)
            .collect::<String>();
        let user_key = stable_id("official-user", &user_openid);
        (
            display_name,
            user_key,
            0_i64,
            "private",
            OfficialTarget::Private { user_openid },
        )
    } else {
        let group_openid = data.get("group_openid").and_then(Value::as_str).unwrap_or("").to_string();
        let member_openid = data
            .pointer("/author/member_openid")
            .and_then(Value::as_str)
            .or_else(|| data.pointer("/author/id").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        if group_openid.is_empty() || member_openid.is_empty() {
            system_log(db_path, "收到群聊 @ 事件但缺少 group_openid / member_openid，已忽略。");
            return;
        }
        let display_name = data
            .pointer("/author/member_nickname")
            .and_then(Value::as_str)
            .or_else(|| data.pointer("/author/username").and_then(Value::as_str))
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("群成员")
            .chars()
            .take(40)
            .collect::<String>();
        let group_key = stable_id("official-group", &group_openid);
        let user_key = stable_id("official-member", &member_openid);
        (
            display_name,
            user_key,
            group_key,
            "group",
            OfficialTarget::Group { group_openid },
        )
    };

    let chat = ChatContext {
        provider: "official",
        chat_type,
        group_id: group_key,
        user_id: user_key,
        display_name: &display_name,
    };
    let peer = chat.peer_label();
    // Keep the raw delivery OpenID for proactive reminders. Bindings store only
    // a stable hash, which cannot be used to call QQ's send-message endpoint.
    let raw_target = match &target {
        OfficialTarget::Private { user_openid } => user_openid.as_str(),
        OfficialTarget::Group { group_openid } => group_openid.as_str(),
    };
    if let Ok(conn) = db::connect(db_path) {
        let _ = db::remember_official_target(&conn, chat.chat_type, if chat.chat_type == "group" { chat.group_id } else { chat.user_id }, raw_target, &db::now_string());
    }

    // Full-mode group messages that did NOT mention the bot: only clear
    // diary commands from already-bound group members are processed. Plain
    // group chatter is ignored without logging or replying (no spam / no
    // accidental records). Help / bind / unbind still require an @.
    if !is_private && !addressed {
        if content.is_empty() {
            return;
        }
        let command = parser::parse_command(&content, chrono::Local::now().date_naive());
        let actionable = matches!(
            command,
            ParsedCommand::Add { .. }
                | ParsedCommand::Checkups { .. }
                | ParsedCommand::QueryDate { .. }
                | ParsedCommand::QueryRange { .. }
                | ParsedCommand::MilkAverage { .. }
                | ParsedCommand::Growth
                | ParsedCommand::LastFeed
                | ParsedCommand::Age
                | ParsedCommand::ReminderSet { .. }
                | ParsedCommand::ReminderAt { .. }
                | ParsedCommand::ReminderDaily { .. }
                | ParsedCommand::ReminderSnooze { .. }
                | ParsedCommand::ReminderList
                | ParsedCommand::ReminderCancel { .. }
                | ParsedCommand::EditMedication { .. }
        );
        if !actionable {
            return;
        }
        let has_binding = db::connect(db_path)
            .ok()
            .and_then(|conn| {
                db::find_binding(&conn, "official", chat.chat_type, chat.group_id, chat.user_id).ok()
            })
            .flatten()
            .is_some();
        if !has_binding {
            return;
        }
    }

    // Register the message id only after the gates above, so an ignored
    // full-group event cannot block the corresponding @-event with the same id.
    if !recent.insert(msg_id) {
        return; // duplicate delivery in this connection
    }
    // Also remember processed ids in SQLite: worker reload/reconnect clears the
    // in-memory recent set, and reprocessing would duplicate records or hit
    // QQ 40054005「消息被去重」. A DB failure falls back to processing normally.
    if let Ok(conn) = db::connect(db_path) {
        if db::was_processed_message(&conn, msg_id).unwrap_or(false) { return; }
        let _ = db::remember_processed_message(&conn, msg_id, &db::now_string());
    }
    let started = std::time::Instant::now();
    let event_lag_ms: Option<i64> = data.get("timestamp").and_then(Value::as_str).and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok()).map(|dt| (chrono::Local::now() - dt.with_timezone(&chrono::Local)).num_milliseconds());

    let (reply, checkup_attachments) = if content.is_empty() {
        message_log(db_path, "in", &peer, "[非文本消息]");
        ("我目前只看得懂文字消息哦～\n可以这样对我说：「今天奶量180ml 大便1次」。".to_string(), Vec::new())
    } else {
        message_log(db_path, "in", &peer, &content);
        service::respond_with_attachments(db_path, pending, &chat, &content)
    };
    if reply.trim().is_empty() {
        return;
    }

    message_log(db_path, "out", &peer, &reply);
    let content_to_send = truncate_chars(reply.trim(), MESSAGE_CONTENT_LIMIT);
    let mut refreshed = false;
    let mut network_retries = 0u8;
    loop {
        match send_official_message(client, config, access_token, &target, &content_to_send, msg_id, 1).await {
            Ok(()) => {
                eprintln!("[qq-latency] msg_id={} processing_ms={} event_lag_ms={:?}", msg_id, started.elapsed().as_millis(), event_lag_ms);
                break;
            }
            Err(SendError::TokenExpired) if !refreshed => {
                refreshed = true;
                match fetch_access_token(client, &config.official_app_id, &config.official_app_secret).await {
                    Ok(token) => {
                        *access_token = token.access_token;
                        continue;
                    }
                    Err(error) => {
                        message_log(db_path, "system", "QQ 官方机器人", &format!("刷新 access_token 失败：{error}"));
                        return;
                    }
                }
            }
            Err(SendError::Other(error)) if network_retries == 0 && error.starts_with("无法连接 QQ 官方消息接口") => {
                // Request never reached QQ: one short retry is safe and does not duplicate a delivered reply.
                network_retries += 1;
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
            Err(SendError::Other(error)) => {
                message_log(db_path, "system", "QQ 官方机器人", &format!("回复发送失败：{error}（msg_id={msg_id}）"));
                return;
            }
            Err(SendError::TokenExpired) => {
                message_log(db_path, "system", "QQ 官方机器人", "回复发送失败：access_token 已过期，刷新后仍被拒绝。");
                return;
            }
        }
    }
    if !checkup_attachments.is_empty() {
        deliver_official_checkup_files(db_path, config, client, access_token, &target, msg_id, checkup_attachments).await;
    }
}

/// Deliver one batch of due reminders through QQ's proactive message endpoint.
/// The access token is shared with the live gateway connection; on expiry we
/// refresh once and retry. Each claimed reminder is marked sent or failed so it
/// is not sent every scheduler tick.
async fn deliver_due_reminders(
    db_path: &Path,
    config: &BotConfig,
    client: &Client,
    access_token: &mut String,
) {
    let now = db::now_string();
    let claimed = match db::connect(db_path) {
        Ok(conn) => match db::claim_due_reminders(&conn, &now) {
            Ok(items) => items,
            Err(err) => { system_log(db_path, &format!("读取到期提醒失败：{err}")); return; }
        },
        Err(err) => { system_log(db_path, &format!("连接数据库读取提醒失败：{err}")); return; }
    };
    if claimed.is_empty() { return; }

    for reminder in claimed {
        let chat_id = if reminder.chat_type == "group" { reminder.group_id } else { reminder.user_id };
        let raw_openid = match db::connect(db_path) {
            Ok(conn) => match db::lookup_official_target(&conn, &reminder.chat_type, chat_id) {
                Ok(value) => value,
                Err(err) => { let _ = db::mark_reminder_failed(&conn, reminder.id, &format!("读取投递地址失败：{err}")); None }
            },
            Err(_) => None,
        };
        let Some(raw_openid) = raw_openid else {
            if let Ok(conn) = db::connect(db_path) {
                let _ = db::mark_reminder_failed(&conn, reminder.id, "找不到这个聊天的 QQ 投递地址；请在聊天里发一句话后再试。");
            }
            system_log(db_path, &format!("提醒 #{}「{}」发送失败：找不到投递地址。", reminder.id, reminder.label));
            continue;
        };
        let target = if reminder.chat_type == "group" {
            OfficialTarget::Group { group_openid: raw_openid }
        } else {
            OfficialTarget::Private { user_openid: raw_openid }
        };
        let due_hm = reminder.due_at.get(11..16).unwrap_or("");
        let content = if due_hm.is_empty() {
            format!("⏰ 到点啦：{}\n这是你之前设置的提醒。", reminder.label)
        } else {
            format!("⏰ 到点啦：{}\n这是你之前在 {} 设置的提醒。", reminder.label, due_hm)
        };

        let mut refreshed = false;
        let result: Result<(), String> = loop {
            match send_official_proactive(client, config, access_token, &target, &content).await {
                Ok(()) => break Ok(()),
                Err(SendError::TokenExpired) if !refreshed => {
                    refreshed = true;
                    match fetch_access_token(client, &config.official_app_id, &config.official_app_secret).await {
                        Ok(token) => { *access_token = token.access_token; continue; }
                        Err(err) => break Err(format!("刷新 access_token 失败：{err}")),
                    }
                }
                Err(SendError::TokenExpired) => break Err("access_token 已过期，刷新后仍被拒绝。".to_string()),
                Err(SendError::Other(err)) => break Err(err),
            }
        };
        match result {
            Ok(()) => {
                let sent_at = db::now_string();
                if let Ok(conn) = db::connect(db_path) {
                    let mut saved = false;
                    if reminder.repeat_rule == "daily" {
                        if let Ok(mut next) = chrono::NaiveDateTime::parse_from_str(&reminder.due_at, "%Y-%m-%dT%H:%M:%S") {
                            let now_naive = chrono::Local::now().naive_local();
                            while next <= now_naive { next += chrono::Duration::days(1); }
                            let next_text = next.format("%Y-%m-%dT%H:%M:%S").to_string();
                            match db::mark_reminder_recurred(&conn, reminder.id, &next_text, &sent_at) {
                                Ok(()) => saved = true,
                                Err(err) => system_log(db_path, &format!("提醒 #{} 已发出，但下一次时间保存失败：{err}", reminder.id)),
                            }
                        }
                    }
                    if !saved {
                        if let Err(err) = db::mark_reminder_sent(&conn, reminder.id, &sent_at) {
                            system_log(db_path, &format!("提醒 #{} 已发出，但状态保存失败：{err}", reminder.id));
                        }
                    }
                }
                let peer = if reminder.peer_label.trim().is_empty() { "QQ 提醒" } else { reminder.peer_label.as_str() };
                message_log(db_path, "out", peer, &content);
            }
            Err(error) => {
                if let Ok(conn) = db::connect(db_path) { let _ = db::mark_reminder_failed(&conn, reminder.id, &error); }
                system_log(db_path, &format!("提醒 #{}「{}」发送失败：{error}", reminder.id, reminder.label));
            }
        }
    }
}

enum SendError {
    TokenExpired,
    Other(String),
}

async fn send_official_message(
    client: &Client,
    config: &BotConfig,
    access_token: &str,
    target: &OfficialTarget,
    content: &str,
    msg_id: &str,
    msg_seq: i64,
) -> Result<(), SendError> {
    let url = match target {
        OfficialTarget::Private { user_openid } => format!(
            "{}/v2/users/{}/messages",
            official_api_base(),
            urlencoding::encode(user_openid)
        ),
        OfficialTarget::Group { group_openid } => format!(
            "{}/v2/groups/{}/messages",
            official_api_base(),
            urlencoding::encode(group_openid)
        ),
    };
    let response = client
        .post(url)
        .header("Authorization", format!("QQBot {access_token}"))
        .json(&json!({
            "msg_type": 0,
            "content": content,
            "msg_id": msg_id,
            "msg_seq": msg_seq
        }))
        .send()
        .await
        .map_err(|err| SendError::Other(format!("无法连接 QQ 官方消息接口：{err}")))?;
    let (status, body) = read_json(response).await.map_err(SendError::Other)?;
    let err_code = body.get("err_code").and_then(value_to_i64).unwrap_or(0);
    if (200..300).contains(&status) && err_code == 0 {
        return Ok(());
    }
    if status == 401 || err_code == 40011027 {
        return Err(SendError::TokenExpired);
    }
    let _ = config; // reserved for future endpoint/credential-specific handling
    Err(SendError::Other(format!(
        "{}（HTTP {status}）",
        api_error_message(status, &body)
    )))
}

/// 读取要发送的体检附件。桌面端附件库是 `<db 所在目录>/checkup-files/<sha>`；
/// 云端 worker 与 gateway 共用 `<store>/files/<sha>`。两处都只接受 SHA-256 十六进制名。
fn read_checkup_attachment_bytes(db_path: &Path, sha256: &str) -> Result<Vec<u8>, String> {
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("附件校验值格式异常".to_string());
    }
    let root = db_path.parent().unwrap_or_else(|| Path::new("."));
    for folder in ["checkup-files", "files"] {
        let path = root.join(folder).join(sha256);
        match fs::read(&path) {
            Ok(bytes) => return Ok(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("读取体检附件失败：{err}")),
        }
    }
    Err("本机还没有这份体检附件，可能附件尚未同步完成".to_string())
}

/// 把文件二进制上传到 QQ 官方文件接口（单聊和群聊的接口互不通用）。
/// `file_type`: 1 仅 png/jpg 图片，其他文件（包括 PDF/Word/Excel）用 4。
async fn upload_official_file(
    client: &Client,
    access_token: &str,
    target: &OfficialTarget,
    file_name: &str,
    bytes: &[u8],
    file_type: i64,
) -> Result<String, SendError> {
    let url = match target {
        OfficialTarget::Private { user_openid } => format!("{}/v2/users/{}/files", official_api_base(), urlencoding::encode(user_openid)),
        OfficialTarget::Group { group_openid } => format!("{}/v2/groups/{}/files", official_api_base(), urlencoding::encode(group_openid)),
    };
    // QQ 的 file_data 是文件二进制经标准 Base64 编码后的字符串，不是 URL。
    // srv_send_msg=false: 先拿 file_info，再用下面的 msg_type=7 消息发送。
    let payload = json!({
        "file_type": file_type,
        "file_name": file_name,
        "file_data": BASE64.encode(bytes),
        "srv_send_msg": false
    });
    let response = client
        .post(url)
        .header("Authorization", format!("QQBot {access_token}"))
        .json(&payload)
        .send()
        .await
        .map_err(|err| SendError::Other(format!("无法连接 QQ 官方文件上传接口：{err}")))?;
    let (status, body) = read_json(response).await.map_err(SendError::Other)?;
    let err_code = body.get("err_code").and_then(value_to_i64).unwrap_or(0);
    if (200..300).contains(&status) && err_code == 0 {
        if let Some(file_info) = body.get("file_info").and_then(Value::as_str).filter(|value| !value.is_empty()) {
            return Ok(file_info.to_string());
        }
        return Err(SendError::Other("上传体检附件失败：QQ 没有返回 file_info。".to_string()));
    }
    if status == 401 || err_code == 40011027 {
        return Err(SendError::TokenExpired);
    }
    Err(SendError::Other(format!("上传体检附件失败：{}（HTTP {status}）", api_error_message(status, &body))))
}

/// 使用上传得到的 file_info 发送一条富媒体消息（msg_type=7）。
async fn send_official_media(
    client: &Client,
    access_token: &str,
    target: &OfficialTarget,
    file_info: &str,
    msg_id: &str,
    msg_seq: i64,
) -> Result<(), SendError> {
    let url = match target {
        OfficialTarget::Private { user_openid } => format!("{}/v2/users/{}/messages", official_api_base(), urlencoding::encode(user_openid)),
        OfficialTarget::Group { group_openid } => format!("{}/v2/groups/{}/messages", official_api_base(), urlencoding::encode(group_openid)),
    };
    let response = client
        .post(url)
        .header("Authorization", format!("QQBot {access_token}"))
        .json(&json!({
            "msg_type": 7,
            "media": { "file_info": file_info },
            "msg_id": msg_id,
            "msg_seq": msg_seq
        }))
        .send()
        .await
        .map_err(|err| SendError::Other(format!("无法连接 QQ 官方消息接口：{err}")))?;
    let (status, body) = read_json(response).await.map_err(SendError::Other)?;
    let err_code = body.get("err_code").and_then(value_to_i64).unwrap_or(0);
    if (200..300).contains(&status) && err_code == 0 { return Ok(()); }
    if status == 401 || err_code == 40011027 { return Err(SendError::TokenExpired); }
    Err(SendError::Other(format!("发送体检附件失败：{}（HTTP {status}）", api_error_message(status, &body))))
}

/// 文字回复已占用 msg_seq=1，附件从 2 开始依次发送。服务层已按渠道回复上限分页：
/// 单聊最多 3 个附件、群聊最多 4 个附件。某个文件失败不会重发已成功消息。
async fn deliver_official_checkup_files(
    db_path: &Path,
    config: &BotConfig,
    client: &Client,
    access_token: &mut String,
    target: &OfficialTarget,
    msg_id: &str,
    attachments: Vec<service::QqCheckupAttachment>,
) {
    let mut msg_seq = 2i64;
    let mut sent = 0usize;
    for attachment in attachments {
        let bytes = match read_checkup_attachment_bytes(db_path, &attachment.sha256) {
            Ok(bytes) => bytes,
            Err(error) => {
                message_log(db_path, "system", "QQ 官方机器人", &format!("未发送附件「{}」：{error}（msg_id={msg_id}）", attachment.original_name));
                msg_seq += 1;
                continue;
            }
        };
        if bytes.is_empty() || bytes.len() > service::QQ_CHECKUP_DIRECT_UPLOAD_MAX_BYTES {
            message_log(db_path, "system", "QQ 官方机器人", &format!("未发送附件「{}」：文件为空或超过 QQ 直传 5MB 上限（msg_id={msg_id}）", attachment.original_name));
            msg_seq += 1;
            continue;
        }
        let file_type = if attachment.mime == "image/png" || attachment.mime == "image/jpeg" { 1 } else { 4 };
        let mut refreshed = false;
        let delivered = loop {
            match upload_official_file(client, access_token, target, &attachment.original_name, &bytes, file_type).await {
                Ok(file_info) => match send_official_media(client, access_token, target, &file_info, msg_id, msg_seq).await {
                    Ok(()) => break true,
                    Err(SendError::TokenExpired) if !refreshed => {
                        refreshed = true;
                        match fetch_access_token(client, &config.official_app_id, &config.official_app_secret).await {
                            Ok(token) => { *access_token = token.access_token; continue; }
                            Err(error) => { message_log(db_path, "system", "QQ 官方机器人", &format!("刷新 access_token 失败：{error}")); break false; }
                        }
                    }
                    Err(SendError::TokenExpired) => { message_log(db_path, "system", "QQ 官方机器人", "发送体检附件失败：access_token 刷新后仍被拒绝。"); break false; }
                    Err(SendError::Other(error)) => { message_log(db_path, "system", "QQ 官方机器人", &format!("发送体检附件失败：{error}（msg_id={msg_id}）")); break false; }
                },
                Err(SendError::TokenExpired) if !refreshed => {
                    refreshed = true;
                    match fetch_access_token(client, &config.official_app_id, &config.official_app_secret).await {
                        Ok(token) => { *access_token = token.access_token; continue; }
                        Err(error) => { message_log(db_path, "system", "QQ 官方机器人", &format!("刷新 access_token 失败：{error}")); break false; }
                    }
                }
                Err(SendError::TokenExpired) => { message_log(db_path, "system", "QQ 官方机器人", "上传体检附件失败：access_token 刷新后仍被拒绝。"); break false; }
                Err(SendError::Other(error)) => { message_log(db_path, "system", "QQ 官方机器人", &format!("上传体检附件失败：{error}（msg_id={msg_id}）")); break false; }
            }
        };
        if delivered { sent += 1; }
        msg_seq += 1;
    }
    if sent > 0 {
        message_log(db_path, "system", "QQ 官方机器人", &format!("已向当前 QQ 聊天发送 {sent} 个体检附件（msg_id={msg_id}）"));
    }
}

/// QQ proactive message: an active send has no msg_id. The user's QQ client
/// must allow active messages from this bot; otherwise QQ rejects it (we mark
/// the reminder failed and write a system log entry).
async fn send_official_proactive(
    client: &Client,
    config: &BotConfig,
    access_token: &str,
    target: &OfficialTarget,
    content: &str,
) -> Result<(), SendError> {
    let url = match target {
        OfficialTarget::Private { user_openid } => format!(
            "{}/v2/users/{}/messages",
            official_api_base(),
            urlencoding::encode(user_openid)
        ),
        OfficialTarget::Group { group_openid } => format!(
            "{}/v2/groups/{}/messages",
            official_api_base(),
            urlencoding::encode(group_openid)
        ),
    };
    let response = client
        .post(url)
        .header("Authorization", format!("QQBot {access_token}"))
        .json(&json!({ "msg_type": 0, "content": content }))
        .send()
        .await
        .map_err(|err| SendError::Other(format!("无法连接 QQ 官方消息接口：{err}")))?;
    let (status, body) = read_json(response).await.map_err(SendError::Other)?;
    let err_code = body.get("err_code").and_then(value_to_i64).unwrap_or(0);
    if (200..300).contains(&status) && err_code == 0 {
        return Ok(());
    }
    if status == 401 || err_code == 40011027 {
        return Err(SendError::TokenExpired);
    }
    let _ = config;
    Err(SendError::Other(format!(
        "{}（HTTP {status}）",
        api_error_message(status, &body)
    )))
}

// ---------------------------------------------------------------------------
// Unit tests (network-free)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_config() -> BotConfig {
        BotConfig {
            mode: "official".into(),
            enabled: true,
            host: "127.0.0.1".into(),
            port: 17300,
            access_token: String::new(),
            allow_group: false,
            official_app_id: "102345678".into(),
            official_app_secret: "abcdef0123456789abcdef0123456789".into(),
        }
    }

    #[test]
    fn validates_official_credentials() {
        assert!(validate_config(&valid_config()).is_ok());
        let mut missing_id = valid_config();
        missing_id.official_app_id.clear();
        assert!(validate_config(&missing_id).unwrap_err().contains("AppID"));
        let mut alpha_id = valid_config();
        alpha_id.official_app_id = "abc".into();
        assert!(validate_config(&alpha_id).unwrap_err().contains("数字"));
        let mut missing_secret = valid_config();
        missing_secret.official_app_secret.clear();
        assert!(validate_config(&missing_secret).unwrap_err().contains("AppSecret"));
        let mut spaced_secret = valid_config();
        spaced_secret.official_app_secret = "abcd efgh ijkl".into();
        assert!(validate_config(&spaced_secret).is_err());
    }

    #[test]
    fn parses_token_success_and_errors() {
        let success = json!({"access_token": "tok_abc", "expires_in": "7200"});
        let parsed = parse_token_response(&success).unwrap();
        assert_eq!(parsed.access_token, "tok_abc");
        assert_eq!(parsed.expires_in, 7200);

        let numeric = parse_token_response(&json!({"access_token": "x", "expires_in": 120})).unwrap();
        assert_eq!(numeric.expires_in, 120);

        let wrong_secret = parse_token_response(&json!({"code": 100016, "message": "invalid appid or secret"})).unwrap_err();
        assert!(wrong_secret.contains("AppSecret 不正确"), "{wrong_secret}");
        let wrong_id = parse_token_response(&json!({"code": 10004, "message": "bot not found"})).unwrap_err();
        assert!(wrong_id.contains("找不到"), "{wrong_id}");
        let other = parse_token_response(&json!({"code": 999, "message": "oops"})).unwrap_err();
        assert!(other.contains("999") && other.contains("oops"), "{other}");
    }

    #[test]
    fn dedupe_ignores_recent_duplicate_event_ids() {
        let mut recent = RecentEventIds::new(2);
        assert!(recent.insert("a"));
        assert!(!recent.insert("a"));
        assert!(recent.insert("b"));
        assert!(recent.insert("c")); // evicts a
        assert!(recent.insert("a"));
        assert!(!recent.insert("c"));
    }

    #[test]
    fn stable_ids_are_scoped_and_non_negative() {
        let a = stable_id("official-user", "A1B2C3");
        let b = stable_id("official-user", "A1B2C3");
        let c = stable_id("official-member", "A1B2C3");
        let d = stable_id("official-user", "DIFFERENT");
        assert_eq!(a, b);
        assert!(a >= 0);
        assert_ne!(a, c);
        assert_ne!(a, d);
    }

    #[test]
    fn maps_known_official_errors() {
        assert!(api_error_message(401, &json!({})).contains("鉴权失败"));
        assert!(api_error_message(400, &json!({"err_code": 40011027})).contains("鉴权失败"));
        assert!(api_error_message(400, &json!({"err_code": 11253, "message": "no privilege"})).contains("权限"));
        assert!(api_error_message(400, &json!({"err_code": 40034105})).contains("群聊主动消息"));
        assert!(api_error_message(500, &json!({})).contains("HTTP 500"));
    }

    // -----------------------------------------------------------------------
    // Loopback mock of the QQ Open Platform official API + WebSocket gateway.
    // It validates the adapter end to end without needing real credentials.
    // -----------------------------------------------------------------------

    use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
    use axum::extract::{Path as AxumPath, State as AxumState};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};

    struct MockOfficialState {
        code: String,
        pending: PendingBindState,
        reply_tx: mpsc::UnboundedSender<String>,
        reply_rx: AsyncMutex<mpsc::UnboundedReceiver<String>>,
        done_tx: AsyncMutex<Option<oneshot::Sender<Result<(), String>>>>,
        uploads: AsyncMutex<Vec<Value>>,
        ws_url: String,
    }

    async fn mock_token(Json(body): Json<Value>) -> Json<Value> {
        if body.get("appId").and_then(Value::as_str) == Some("102345678")
            && body.get("clientSecret").and_then(Value::as_str) == Some("abcdef0123456789abcdef0123456789")
        {
            Json(json!({"access_token": "mock-access-token", "expires_in": "7200"}))
        } else {
            Json(json!({"code": 100016, "message": "invalid appid or secret"}))
        }
    }

    async fn mock_gateway(AxumState(state): AxumState<Arc<MockOfficialState>>, headers: HeaderMap) -> Response {
        let auth = headers.get("authorization").and_then(|value| value.to_str().ok());
        if auth != Some("QQBot mock-access-token") {
            return (StatusCode::UNAUTHORIZED, Json(json!({"err_code": 11243, "message": "bad token"}))).into_response();
        }
        Json(json!({"url": state.ws_url})).into_response()
    }

    fn bearer_is_valid(headers: &HeaderMap) -> bool {
        headers.get("authorization").and_then(|value| value.to_str().ok()) == Some("QQBot mock-access-token")
    }

    fn push_reply(state: &MockOfficialState, chat: &str, openid: &str, headers: &HeaderMap, body: &Value) -> Json<Value> {
        if !bearer_is_valid(headers) {
            return Json(json!({"err_code": 40011027, "message": "token invalid"}));
        }
        let content = if body.get("msg_type").and_then(value_to_i64) == Some(7) {
            format!("[media:{}]", body.pointer("/media/file_info").and_then(Value::as_str).unwrap_or(""))
        } else {
            body.get("content").and_then(Value::as_str).unwrap_or("").to_string()
        };
        let msg_id = body.get("msg_id").and_then(Value::as_str).unwrap_or("");
        let msg_seq = body.get("msg_seq").and_then(value_to_i64).unwrap_or(0);
        let _ = state.reply_tx.send(format!("{chat}|{openid}|{msg_id}|{msg_seq}|{content}"));
        Json(json!({"id": "reply-id", "timestamp": "2026-12-20T10:00:00+08:00"}))
    }

    async fn mock_send_user(
        AxumState(state): AxumState<Arc<MockOfficialState>>,
        AxumPath(openid): AxumPath<String>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        push_reply(&state, "private", &openid, &headers, &body)
    }

    async fn mock_send_group(
        AxumState(state): AxumState<Arc<MockOfficialState>>,
        AxumPath(group_openid): AxumPath<String>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        push_reply(&state, "group", &group_openid, &headers, &body)
    }

    async fn mock_upload_file(
        AxumState(state): AxumState<Arc<MockOfficialState>>,
        AxumPath(openid): AxumPath<String>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        if !bearer_is_valid(&headers) {
            return Json(json!({"err_code": 40011027, "message": "token invalid"}));
        }
        let Some(file_data) = body.get("file_data").and_then(Value::as_str) else {
            return Json(json!({"err_code": 10000, "message": "file_data is required"}));
        };
        let Ok(decoded) = BASE64.decode(file_data) else {
            return Json(json!({"err_code": 10000, "message": "file_data must be valid base64"}));
        };
        let file_name = body.get("file_name").and_then(Value::as_str).unwrap_or("").to_string();
        let file_type = body.get("file_type").and_then(value_to_i64).unwrap_or(0);
        let srv_send_msg = body.get("srv_send_msg").and_then(Value::as_bool);
        let mut uploads = state.uploads.lock().await;
        let sequence = uploads.len() + 1;
        uploads.push(json!({
            "openid": openid,
            "file_name": file_name,
            "file_type": file_type,
            "srv_send_msg": srv_send_msg,
            "data_len": decoded.len(),
            "data_text": String::from_utf8_lossy(&decoded).to_string(),
        }));
        Json(json!({"file_info": format!("mock-file-info-{sequence}"), "ttl": 300}))
    }

    async fn mock_ws(ws: WebSocketUpgrade, AxumState(state): AxumState<Arc<MockOfficialState>>) -> Response {
        ws.on_upgrade(move |socket| async move {
            let result = mock_ws_session(socket, state.clone()).await;
            if let Some(done) = state.done_tx.lock().await.take() {
                let _ = done.send(result);
            }
        })
    }

    async fn read_ws_json(socket: &mut WebSocket) -> Result<Value, String> {
        loop {
            let item = tokio::time::timeout(Duration::from_secs(10), socket.recv())
                .await
                .map_err(|_| "timed out waiting for WebSocket frame".to_string())?
                .ok_or_else(|| "WebSocket closed".to_string())?
                .map_err(|err| format!("WebSocket error: {err}"))?;
            match item {
                AxumWsMessage::Text(text) => {
                    return serde_json::from_str(text.as_str()).map_err(|err| format!("bad JSON: {err}"));
                }
                AxumWsMessage::Close(_) => return Err("WebSocket closed".to_string()),
                _ => continue,
            }
        }
    }

    async fn send_ws_json(socket: &mut WebSocket, value: &Value) -> Result<(), String> {
        let text = serde_json::to_string(value).map_err(|err| err.to_string())?;
        socket
            .send(AxumWsMessage::Text(text.into()))
            .await
            .map_err(|err| format!("WebSocket send error: {err}"))
    }

    async fn expect_mock_reply(state: &Arc<MockOfficialState>, label: &str) -> Result<String, String> {
        tokio::time::timeout(Duration::from_secs(15), async {
            state.reply_rx.lock().await.recv().await
        })
        .await
        .map_err(|_| format!("timed out waiting for mock reply: {label}"))?
        .ok_or_else(|| format!("mock reply channel closed: {label}"))
    }

    fn verify_mock_reply(reply: &str, chat: &str, openid: &str, msg_id: &str) -> Result<String, String> {
        let parts: Vec<&str> = reply.splitn(5, '|').collect();
        if parts.len() != 5 {
            return Err(format!("unexpected mock reply format: {reply}"));
        }
        if parts[0] != chat || parts[1] != openid {
            return Err(format!("reply sent to wrong target: {reply}"));
        }
        if parts[2] != msg_id || parts[3] != "1" {
            return Err(format!("passive reply msg_id/msg_seq mismatch: {reply}"));
        }
        Ok(parts[4].to_string())
    }

    async fn mock_ws_session(mut socket: WebSocket, state: Arc<MockOfficialState>) -> Result<(), String> {
        send_ws_json(&mut socket, &json!({"op": 10, "d": {"heartbeat_interval": 60000}})).await?;
        let identify = read_ws_json(&mut socket).await?;
        if identify.get("op").and_then(value_to_i64) != Some(2) {
            return Err(format!("expected Identify op 2, got {identify}"));
        }
        if identify.pointer("/d/token").and_then(Value::as_str) != Some("QQBot mock-access-token") {
            return Err("Identify token mismatch".to_string());
        }
        if identify.pointer("/d/intents").and_then(value_to_i64) != Some(GROUP_AND_C2C_EVENT as i64) {
            return Err("Identify intents mismatch".to_string());
        }
        send_ws_json(
            &mut socket,
            &json!({"op": 0, "s": 1, "t": "READY", "d": {"session_id": "mock-session", "user": {"id": "BOT1", "username": "测试官方机器人"}}}),
        )
        .await?;

        let user_openid = "TESTUSER_OPENID_1234";
        let cases = [
            (format!("绑定 {}", state.code), "绑定成功"),
            ("今天奶量180ml 大便2次 小便3次".to_string(), "已为小满记下 2 条记录"),
            ("体重7.8kg 身高65cm".to_string(), "已为小满记下 1 条记录"),
            ("查看今天".to_string(), "奶量：180 ml"),
            ("成长趋势".to_string(), "最新体重：7.8 kg"),
        ];
        for (index, (content, expected)) in cases.iter().enumerate() {
            let message_number = index + 1;
            let event = json!({
                "op": 0, "s": message_number + 1, "t": "C2C_MESSAGE_CREATE", "id": format!("evt-{message_number}"),
                "d": {
                    "id": format!("msg-{message_number}"),
                    "content": content,
                    "author": {"id": user_openid, "user_openid": user_openid, "username": "测试用户"},
                    "timestamp": "2026-12-20T10:00:00+08:00"
                }
            });
            send_ws_json(&mut socket, &event).await?;
            let reply = tokio::time::timeout(Duration::from_secs(15), async {
                state.reply_rx.lock().await.recv().await
            })
            .await
            .map_err(|_| format!("timed out waiting for reply to case {message_number}"))?
            .ok_or_else(|| "reply channel closed".to_string())?;
            let parts: Vec<&str> = reply.splitn(5, '|').collect();
            if parts.len() != 5 {
                return Err(format!("unexpected mock reply format: {reply}"));
            }
            if parts[0] != "private" || parts[1] != user_openid {
                return Err(format!("reply sent to wrong target: {reply}"));
            }
            if parts[2] != format!("msg-{message_number}") || parts[3] != "1" {
                return Err(format!("passive reply msg_id/msg_seq mismatch: {reply}"));
            }
            if !parts[4].contains(expected) {
                return Err(format!("case {message_number} expected {expected:?}, got {:?}", parts[4]));
            }
        }

        // ---- Checkup report query: text summary followed by original files ----
        let checkup_author = json!({"id": user_openid, "user_openid": user_openid, "username": "测试用户"});
        send_ws_json(&mut socket, &json!({
            "op": 0, "s": 6, "t": "C2C_MESSAGE_CREATE", "id": "evt-checkup-1",
            "d": { "id": "msg-checkup-1", "content": "查看检查报告", "author": checkup_author.clone(), "timestamp": "2026-12-20T10:00:00+08:00" }
        })).await?;
        for seq in 1..=4i64 {
            let raw = expect_mock_reply(&state, "checkup private page1").await?;
            let parts: Vec<&str> = raw.splitn(5, '|').collect();
            if parts.len() != 5 || parts[0] != "private" || parts[1] != user_openid || parts[2] != "msg-checkup-1" || parts[3] != seq.to_string() {
                return Err(format!("checkup reply target/seq mismatch: {raw}"));
            }
            if seq == 1 {
                if !parts[4].contains("第 1/2 页") || !parts[4].contains("共 1 条记录 · 5 个附件") || !parts[4].contains("回复「查看检查报告 2」看下一页") {
                    return Err(format!("checkup page1 text mismatch: {}", parts[4]));
                }
            } else {
                let expected = format!("[media:mock-file-info-{}]", seq - 1);
                if parts[4] != expected { return Err(format!("checkup page1 expected media {expected}, got {}", parts[4])); }
            }
        }
        send_ws_json(&mut socket, &json!({
            "op": 0, "s": 7, "t": "C2C_MESSAGE_CREATE", "id": "evt-checkup-2",
            "d": { "id": "msg-checkup-2", "content": "查看检查报告 2", "author": checkup_author.clone(), "timestamp": "2026-12-20T10:00:00+08:00" }
        })).await?;
        for seq in 1..=3i64 {
            let raw = expect_mock_reply(&state, "checkup private page2").await?;
            let parts: Vec<&str> = raw.splitn(5, '|').collect();
            if parts.len() != 5 || parts[0] != "private" || parts[1] != user_openid || parts[2] != "msg-checkup-2" || parts[3] != seq.to_string() {
                return Err(format!("checkup page2 reply target/seq mismatch: {raw}"));
            }
            if seq == 1 {
                if !parts[4].contains("第 2/2 页") || !parts[4].contains("这是最后一页") {
                    return Err(format!("checkup page2 text mismatch: {}", parts[4]));
                }
            } else {
                let expected = format!("[media:mock-file-info-{}]", seq + 2);
                if parts[4] != expected { return Err(format!("checkup page2 expected media {expected}, got {}", parts[4])); }
            }
        }
        {
            let uploads = state.uploads.lock().await;
            let expected_files = [
                ("血常规.pdf", 4i64, 18usize), ("照片.png", 1i64, 18usize), ("甲功.pdf", 4, 18),
                ("心电.pdf", 4, 18), ("复查.pdf", 4, 18),
            ];
            if uploads.len() != expected_files.len() { return Err(format!("expected 5 checkup uploads, got {}", uploads.len())); }
            for (upload, (name, file_type, len)) in uploads.iter().zip(expected_files.iter()) {
                if upload.get("file_name").and_then(Value::as_str) != Some(*name)
                    || upload.get("file_type").and_then(value_to_i64) != Some(*file_type)
                    || upload.get("openid").and_then(Value::as_str) != Some(user_openid)
                    || upload.get("srv_send_msg").and_then(Value::as_bool) != Some(false)
                    || upload.get("data_len").and_then(value_to_i64) != Some(*len as i64) {
                    return Err(format!("upload payload mismatch for {name}: {upload}"));
                }
            }
        }

        // ---- Full-mode group event (GROUP_MESSAGE_CREATE, no @) -------------
        let group_openid = "TESTGROUP_OPENID_5678";
        let member_openid = "TESTMEMBER_OPENID_9012";
        let group_author = json!({
            "id": member_openid,
            "member_openid": member_openid,
            "member_nickname": "群成员甲",
            "username": "群成员甲"
        });

        // (a) An unbound member’s no-@ command is ignored silently (no reply, no record).
        send_ws_json(&mut socket, &json!({
            "op": 0, "s": 100, "t": "GROUP_MESSAGE_CREATE", "id": "evt-group-unbound",
            "d": {
                "id": "msg-group-unbound", "content": "今天奶量30ml", "author": group_author.clone(),
                "group_openid": group_openid, "mentions": []
            }
        })).await?;
        let unexpected = tokio::time::timeout(Duration::from_millis(500), async {
            state.reply_rx.lock().await.recv().await
        }).await;
        if unexpected.is_ok() {
            return Err(format!("unbound full-group command must be ignored; got {unexpected:?}"));
        }

        // (b) @-event with a fresh one-time code binds this group (separate from private).
        let group_code = crate::bot::service::generate_bind_code(&state.pending).code;
        send_ws_json(&mut socket, &json!({
            "op": 0, "s": 101, "t": "GROUP_AT_MESSAGE_CREATE", "id": "evt-group-bind",
            "d": {
                "id": "msg-group-bind", "content": format!("绑定 {group_code}"), "author": group_author.clone(),
                "group_openid": group_openid
            }
        })).await?;
        let text = verify_mock_reply(&expect_mock_reply(&state, "group bind").await?, "group", group_openid, "msg-group-bind")?;
        if !text.contains("绑定成功") {
            return Err(format!("group bind failed: {text}"));
        }

        // (c) A bound member’s no-@ diary command is processed and answered passively.
        send_ws_json(&mut socket, &json!({
            "op": 0, "s": 102, "t": "GROUP_MESSAGE_CREATE", "id": "evt-group-feed",
            "d": {
                "id": "msg-group-feed", "content": "今天奶量90ml", "author": group_author.clone(),
                "group_openid": group_openid, "mentions": []
            }
        })).await?;
        let text = verify_mock_reply(&expect_mock_reply(&state, "group full feed").await?, "group", group_openid, "msg-group-feed")?;
        if !text.contains("已为小满记下 1 条记录") {
            return Err(format!("group full-mode feed not recorded: {text}"));
        }

        // (d) Ordinary group chatter is ignored (no reply, no in-log).
        send_ws_json(&mut socket, &json!({
            "op": 0, "s": 103, "t": "GROUP_MESSAGE_CREATE", "id": "evt-group-chatter",
            "d": {
                "id": "msg-group-chatter", "content": "今天天气真好", "author": group_author.clone(),
                "group_openid": group_openid, "mentions": []
            }
        })).await?;
        let unexpected = tokio::time::timeout(Duration::from_millis(500), async {
            state.reply_rx.lock().await.recv().await
        }).await;
        if unexpected.is_ok() {
            return Err(format!("ordinary group chatter must be ignored; got {unexpected:?}"));
        }

        // (e) Mention markup for someone else is stripped; the no-@ command still works.
        send_ws_json(&mut socket, &json!({
            "op": 0, "s": 104, "t": "GROUP_MESSAGE_CREATE", "id": "evt-group-ask",
            "d": {
                "id": "msg-group-ask", "content": "<@SOME_OTHER_MEMBER> 吃饭多久了", "author": group_author.clone(),
                "group_openid": group_openid, "mentions": []
            }
        })).await?;
        let text = verify_mock_reply(&expect_mock_reply(&state, "group full ask").await?, "group", group_openid, "msg-group-ask")?;
        if !text.contains("距离上次吃饭") {
            return Err(format!("group full-mode elapsed reply missing: {text}"));
        }

        // ---- Scheduled proactive reminder end-to-end --------------------
        send_ws_json(&mut socket, &json!({
            "op": 0, "s": 200, "t": "C2C_MESSAGE_CREATE", "id": "evt-reminder-set",
            "d": {
                "id": "msg-reminder-set", "content": "1秒后提醒我温奶",
                "author": {"id": user_openid, "user_openid": user_openid, "username": "测试用户"},
                "timestamp": "2026-12-20T10:00:00+08:00"
            }
        })).await?;
        let text = verify_mock_reply(&expect_mock_reply(&state, "reminder set reply").await?, "private", user_openid, "msg-reminder-set")?;
        if !text.contains("倒计时开始") || !text.contains("温奶") {
            return Err(format!("reminder set reply missing: {text}"));
        }
        let proactive = expect_mock_reply(&state, "proactive reminder delivery").await?;
        let parts: Vec<&str> = proactive.splitn(5, '|').collect();
        if parts.len() != 5 || parts[0] != "private" || parts[1] != user_openid {
            return Err(format!("proactive reminder sent to wrong target: {proactive}"));
        }
        if !parts[2].is_empty() || parts[3] != "0" {
            return Err(format!("proactive message must have no msg_id/msg_seq: {proactive}"));
        }
        if !parts[4].contains("到点啦") || !parts[4].contains("温奶") {
            return Err(format!("proactive reminder content missing: {proactive}"));
        }
        // Give the worker future a moment to mark the claimed row sent before the
        // mock session returns and the outer test stops the manager task.
        tokio::time::sleep(Duration::from_millis(300)).await;
        Ok(())
    }

    #[test]
    fn reads_checkup_blobs_from_desktop_or_worker_store_and_rejects_unsafe_names() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("worker.db");
        let worker_sha = "a".repeat(64);
        fs::create_dir_all(dir.path().join("files")).unwrap();
        fs::write(dir.path().join("files").join(&worker_sha), b"worker-blob").unwrap();
        assert_eq!(read_checkup_attachment_bytes(&db_path, &worker_sha).unwrap(), b"worker-blob");
        let desktop_sha = "b".repeat(64);
        fs::create_dir_all(dir.path().join("checkup-files")).unwrap();
        fs::write(dir.path().join("checkup-files").join(&desktop_sha), b"desktop-blob").unwrap();
        assert_eq!(read_checkup_attachment_bytes(&db_path, &desktop_sha).unwrap(), b"desktop-blob");
        assert!(read_checkup_attachment_bytes(&db_path, "../cloud-storage.json").is_err());
        assert!(read_checkup_attachment_bytes(&db_path, &"c".repeat(64)).is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn official_adapter_roundtrip_with_mock_platform() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("official-e2e.db");
        crate::db::init_db(&db_path).unwrap();
        let today = chrono::Local::now().date_naive();
        let birthday = (today - chrono::Duration::days(90)).format("%Y-%m-%d").to_string();
        {
            let conn = crate::db::connect(&db_path).unwrap();
            crate::db::create_baby(&conn, "小满", &birthday, "girl").unwrap();
            let baby = crate::db::require_baby(&conn).unwrap();
            // Five tiny checkup attachments on disk: private page 1 sends three
            // (text + 3 attachments = QQ single-chat passive reply limit of 4),
            // then page 2 sends the remaining two under the next inbound msg_id.
            let blob_dir = dir.path().join("checkup-files");
            std::fs::create_dir_all(&blob_dir).unwrap();
            let payloads: Vec<Vec<u8>> = vec![
                b"%PDF-mock-report-1".to_vec(), b"\x89PNG\r\n\x1a\nmock-photo".to_vec(),
                b"%PDF-mock-report-3".to_vec(), b"%PDF-mock-report-4".to_vec(), b"%PDF-mock-report-5".to_vec(),
            ];
            let files = [
                ("血常规.pdf", "application/pdf"), ("照片.png", "image/png"), ("甲功.pdf", "application/pdf"),
                ("心电.pdf", "application/pdf"), ("复查.pdf", "application/pdf"),
            ];
            let stamp = "2026-12-18T09:00:00";
            conn.execute("INSERT INTO checkup_records (baby_id, checkup_date, title, checkup_type, record_kind, hospital, department, notes, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)", rusqlite::params![baby.id, "2026-12-18", "42天儿保", "儿童保健体检", "exam_report", "省立医院", "儿童保健科", "", stamp]).unwrap();
            let checkup_id = conn.last_insert_rowid();
            for (index, ((name, mime), bytes)) in files.iter().zip(payloads.iter()).enumerate() {
                let sha = format!("{:064x}", index + 1);
                std::fs::write(blob_dir.join(&sha), bytes).unwrap();
                conn.execute("INSERT INTO checkup_files (checkup_id, sha256, original_name, mime, size_bytes, created_at, sort_order) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", rusqlite::params![checkup_id, sha, name, mime, bytes.len() as i64, stamp, index as i64]).unwrap();
            }
        }
        let pending: PendingBindState = Arc::new(StdMutex::new(None));
        let code = crate::bot::service::generate_bind_code(&pending).code;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://127.0.0.1:{}", addr.port());
        let (reply_tx, reply_rx) = mpsc::unbounded_channel::<String>();
        let (done_tx, done_rx) = oneshot::channel::<Result<(), String>>();
        let state = Arc::new(MockOfficialState {
            code: code.clone(),
            pending: pending.clone(),
            reply_tx,
            reply_rx: AsyncMutex::new(reply_rx),
            done_tx: AsyncMutex::new(Some(done_tx)),
            uploads: AsyncMutex::new(Vec::new()),
            ws_url: format!("ws://127.0.0.1:{}/official-ws", addr.port()),
        });
        let app = Router::new()
            .route("/app/getAppAccessToken", post(mock_token))
            .route("/gateway", get(mock_gateway))
            .route("/official-ws", get(mock_ws))
            .route("/v2/users/{openid}/messages", post(mock_send_user))
            .route("/v2/groups/{group_openid}/messages", post(mock_send_group))
            .route("/v2/users/{openid}/files", post(mock_upload_file))
            .route("/v2/groups/{group_openid}/files", post(mock_upload_file))
            .with_state(state.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // Only test builds honour this override; production always uses HTTPS api.bot.qq.com.
        std::env::set_var("BABY_GROWTH_OFFICIAL_API_BASE_FOR_TEST", &base);
        let manager = OfficialManager::new();
        let mut group_config = valid_config();
        group_config.allow_group = true;
        let status = manager.start(db_path.clone(), group_config, pending.clone()).await;
        assert!(status.running);
        assert!(status.last_error.is_none(), "{:?}", status.last_error);
        let outcome = match tokio::time::timeout(Duration::from_secs(20), done_rx).await {
            Ok(joined) => joined.expect("mock session completed"),
            Err(_) => {
                let status = manager.status().await;
                let logs = crate::db::connect(&db_path)
                    .and_then(|conn| crate::db::list_bot_logs(&conn, 30))
                    .unwrap_or_default();
                std::env::remove_var("BABY_GROWTH_OFFICIAL_API_BASE_FOR_TEST");
                manager.stop().await;
                server.abort();
                panic!("mock official gateway timed out; status={status:?}; logs={logs:?}");
            }
        };
        std::env::remove_var("BABY_GROWTH_OFFICIAL_API_BASE_FOR_TEST");
        manager.stop().await;
        server.abort();
        if let Err(error) = outcome {
            let logs = crate::db::connect(&db_path)
                .and_then(|conn| crate::db::list_bot_logs(&conn, 30))
                .unwrap_or_default();
            panic!("official adapter flow failed: {error}; logs={logs:?}");
        }

        let conn = crate::db::connect(&db_path).unwrap();
        let bindings = crate::db::list_bindings(&conn, Some("official")).unwrap();
        assert_eq!(bindings.len(), 2, "one private + one group binding: {bindings:?}");
        let private_binding = bindings.iter().find(|binding| binding.chat_type == "private").expect("private binding");
        assert_eq!(private_binding.provider, "official");
        assert_eq!(private_binding.display_name, "测试用户");
        let group_binding = bindings.iter().find(|binding| binding.chat_type == "group").expect("group binding");
        assert_eq!(group_binding.provider, "official");
        assert_eq!(group_binding.display_name, "群成员甲");
        assert!(crate::db::list_bindings(&conn, Some("onebot")).unwrap().is_empty());
        let data = crate::db::get_day_data(&conn, &today.format("%Y-%m-%d").to_string()).unwrap();
        assert_eq!(data.summary.milk_ml, 270.0, "C2C 180 ml + full-group no-@ 90 ml");
        assert_eq!(data.records.iter().filter(|record| record.kind == "feeding").count(), 2);
        assert_eq!(data.summary.poop_count, 2);
        assert_eq!(data.summary.pee_count, 3);
        let growth = data.records.iter().find(|record| record.kind == "growth").unwrap();
        assert_eq!(growth.weight_kg, Some(7.8));
        assert_eq!(growth.height_cm, Some(65.0));
        assert_eq!(data.records.iter().find(|record| record.kind == "feeding").unwrap().source, "qq");
        let events = crate::bot::service::pending_code_info(&pending);
        assert!(events.is_none(), "one-time binding code must be consumed");
        let reminder_state: (String, String) = conn.query_row("SELECT status, label FROM reminders ORDER BY id DESC LIMIT 1", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(reminder_state, ("sent".to_string(), "温奶".to_string()), "proactive reminder should be persisted as sent");
        let processed: i64 = conn.query_row("SELECT COUNT(*) FROM processed_messages", [], |row| row.get(0)).unwrap();
        assert!(processed >= 2, "processed message IDs must persist in SQLite for reload dedupe (got {processed})");
    }
}
