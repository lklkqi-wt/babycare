use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use regex::Regex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, Mutex as TokioMutex};
use tokio::task::JoinHandle;

use super::service::{self, ChatContext, PendingBindState};
use crate::db;
use crate::models::{BotConfig, BotStatus};

// ---------------------------------------------------------------------------
// Shared server state
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct ConnectionStats {
    connected_clients: usize,
    last_event_at: Option<String>,
    self_id: Option<String>,
}

struct ServerShared {
    db_path: PathBuf,
    expected_token: String,
    allow_group: bool,
    stats: Arc<StdMutex<ConnectionStats>>,
    pending: PendingBindState,
}

struct RunningServer {
    shutdown: Option<oneshot::Sender<()>>,
    join: JoinHandle<()>,
    stats: Arc<StdMutex<ConnectionStats>>,
    listening: String,
    started_at: String,
}

#[derive(Default)]
struct BotInner {
    server: Option<RunningServer>,
    last_error: Option<String>,
}

/// Owns the optional OneBot v11 reverse-WebSocket server.
#[derive(Default)]
pub struct BotManager {
    inner: TokioMutex<BotInner>,
}

impl BotManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn status(&self) -> BotStatus {
        let inner = self.inner.lock().await;
        status_from_inner(&inner)
    }

    async fn record_error(&self, message: String) -> BotStatus {
        let mut inner = self.inner.lock().await;
        stop_running(inner.server.take());
        inner.last_error = Some(message);
        status_from_inner(&inner)
    }

    /// (Re)start the server. Any error is returned in `BotStatus.last_error`
    /// so the UI can show a readable state instead of throwing.
    pub async fn start(&self, db_path: PathBuf, config: BotConfig, pending: PendingBindState) -> BotStatus {
        if let Err(message) = validate_config(&config) {
            return self.record_error(message).await;
        }
        let host = config.host.trim().to_string();
        let port = config.port;
        let addr = format!("{host}:{port}");
        let listening = format!("ws://{host}:{port}/onebot/v11/ws");

        let mut inner = self.inner.lock().await;
        stop_running(inner.server.take());

        let listener = match TcpListener::bind(&addr).await {
            Ok(listener) => listener,
            Err(err) => {
                inner.last_error = Some(format!("无法监听 {addr}：{err}。请检查端口是否被占用。"));
                return status_from_inner(&inner);
            }
        };

        let stats = Arc::new(StdMutex::new(ConnectionStats::default()));
        let shared = Arc::new(ServerShared {
            db_path,
            expected_token: config.access_token.trim().to_string(),
            allow_group: config.allow_group,
            stats: stats.clone(),
            pending,
        });
        let app = Router::new()
            .route("/onebot/v11/ws", get(ws_handler))
            .route("/ws", get(ws_handler))
            .route("/", get(health_handler))
            .with_state(shared);
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let join = tokio::spawn(async move {
            let server = axum::serve(listener, app).with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            });
            if let Err(err) = server.await {
                eprintln!("[baby-growth] OneBot server stopped unexpectedly: {err}");
            }
        });
        inner.server = Some(RunningServer {
            shutdown: Some(shutdown_tx),
            join,
            stats,
            listening,
            started_at: db::now_string(),
        });
        inner.last_error = None;
        status_from_inner(&inner)
    }

    pub async fn stop(&self) -> BotStatus {
        let mut inner = self.inner.lock().await;
        stop_running(inner.server.take());
        inner.last_error = None;
        status_from_inner(&inner)
    }
}

fn stop_running(server: Option<RunningServer>) {
    if let Some(mut server) = server {
        if let Some(shutdown) = server.shutdown.take() {
            let _ = shutdown.send(());
        }
        server.join.abort();
    }
}

fn status_from_inner(inner: &BotInner) -> BotStatus {
    match &inner.server {
        Some(server) => {
            let stats = server.stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            BotStatus {
                running: true,
                connected_clients: stats.connected_clients,
                listening: Some(server.listening.clone()),
                started_at: Some(server.started_at.clone()),
                last_event_at: stats.last_event_at.clone(),
                self_id: stats.self_id.clone(),
                last_error: None,
            }
        }
        None => BotStatus {
            running: false,
            last_error: inner.last_error.clone(),
            ..Default::default()
        },
    }
}

pub fn validate_config(config: &BotConfig) -> Result<(), String> {
    let host = config.host.trim();
    if host.is_empty() {
        return Err("监听地址不能为空。".to_string());
    }
    if host.len() > 255 || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']')) {
        return Err("监听地址只支持 IP 或域名，例如 127.0.0.1。".to_string());
    }
    if config.port < 1024 {
        return Err("端口需要在 1024–65535 之间。".to_string());
    }
    let token = config.access_token.trim();
    if token.chars().count() < 8 {
        return Err("访问令牌至少需要 8 位字符。".to_string());
    }
    if token.chars().count() > 128 || token.chars().any(|c| c.is_whitespace()) {
        return Err("访问令牌不能包含空格，且最长 128 位。".to_string());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// HTTP / WebSocket handlers
// ---------------------------------------------------------------------------

async fn health_handler(State(shared): State<Arc<ServerShared>>) -> Json<Value> {
    let connected = shared
        .stats
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .connected_clients;
    Json(json!({
        "service": "宝宝成长记录 · QQ 机器人",
        "protocol": "OneBot v11 reverse WebSocket",
        "connectedClients": connected,
        "websocketPath": "/onebot/v11/ws",
    }))
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.bytes()
        .zip(right.bytes())
        .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

fn is_authorized(params: &HashMap<String, String>, headers: &HeaderMap, expected: &str) -> bool {
    if expected.is_empty() {
        return true;
    }
    let query_token = params
        .get("access_token")
        .or_else(|| params.get("token"))
        .map(String::as_str);
    if let Some(token) = query_token {
        if constant_time_eq(token, expected) {
            return true;
        }
    }
    if let Some(header) = headers.get("authorization").and_then(|value| value.to_str().ok()) {
        let token = header
            .strip_prefix("Bearer ")
            .or_else(|| header.strip_prefix("bearer "))
            .unwrap_or(header);
        if constant_time_eq(token.trim(), expected) {
            return true;
        }
    }
    false
}

async fn ws_handler(
    State(shared): State<Arc<ServerShared>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !is_authorized(&params, &headers, &shared.expected_token) {
        return (StatusCode::UNAUTHORIZED, "Unauthorized: invalid access token").into_response();
    }
    ws.on_upgrade(move |socket| handle_socket(socket, shared))
}

async fn handle_socket(socket: WebSocket, shared: Arc<ServerShared>) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            if sink.send(message).await.is_err() {
                break;
            }
        }
    });

    {
        let mut stats = shared.stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        stats.connected_clients += 1;
    }
    db_log(&shared, "system", "OneBot 连接", "机器人客户端已连接");

    while let Some(incoming) = stream.next().await {
        match incoming {
            Ok(Message::Text(text)) => {
                handle_event_text(text.as_str(), &shared, &tx);
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }

    {
        let mut stats = shared.stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        stats.connected_clients = stats.connected_clients.saturating_sub(1);
    }
    db_log(&shared, "system", "OneBot 连接", "机器人客户端已断开");
    drop(tx);
    writer.abort();
}

fn value_to_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn handle_event_text(text: &str, shared: &Arc<ServerShared>, tx: &mpsc::UnboundedSender<Message>) {
    let Ok(event) = serde_json::from_str::<Value>(text) else { return };
    let post_type = event.get("post_type").and_then(Value::as_str).unwrap_or("");
    let self_id = event.get("self_id").and_then(value_to_i64).unwrap_or(0);

    {
        let mut stats = shared.stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        stats.last_event_at = Some(db::now_string());
        if self_id != 0 {
            stats.self_id = Some(self_id.to_string());
        }
    }

    // Action responses to our own send calls, heartbeats and lifecycle events
    // are intentionally ignored; they still refresh connection status above.
    if post_type != "message" {
        return;
    }
    let message_type = event.get("message_type").and_then(Value::as_str).unwrap_or("");
    if !matches!(message_type, "private" | "group") {
        return;
    }
    let user_id = event.get("user_id").and_then(value_to_i64).unwrap_or(0);
    if user_id == 0 || (message_type == "private" && user_id == self_id) {
        return;
    }
    let group_id = if message_type == "group" {
        event.get("group_id").and_then(value_to_i64).unwrap_or(0)
    } else {
        0
    };
    if message_type == "group" {
        if group_id == 0 || !shared.allow_group {
            return;
        }
        if !mentions_bot(&event, self_id) {
            return;
        }
    }

    let extracted = extract_message_text(&event, self_id);
    let text_trimmed = extracted.trim().to_string();
    let display_name = sender_name(&event);
    let chat = ChatContext {
        provider: "onebot",
        chat_type: message_type,
        group_id,
        user_id,
        display_name: &display_name,
    };
    let peer = chat.peer_label();

    if text_trimmed.is_empty() {
        db_log(shared, "in", &peer, "[非文本消息]");
        let reply = "我目前只看得懂文字消息哦～\n可以这样对我说：「今天奶量180ml 大便1次」。";
        send_reply(tx, message_type, group_id, user_id, reply);
        db_log(shared, "out", &peer, reply);
        return;
    }

    db_log(shared, "in", &peer, &text_trimmed);
    let reply = service::respond(&shared.db_path, &shared.pending, &chat, &text_trimmed);
    if !reply.trim().is_empty() {
        db_log(shared, "out", &peer, &reply);
        send_reply(tx, message_type, group_id, user_id, &reply);
    }
}

fn sender_name(event: &Value) -> String {
    let sender = event.get("sender");
    let card = sender
        .and_then(|s| s.get("card"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !card.is_empty() {
        return card.chars().take(40).collect();
    }
    let nickname = sender
        .and_then(|s| s.get("nickname"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    nickname.chars().take(40).collect()
}

fn mentions_bot(event: &Value, self_id: i64) -> bool {
    if self_id == 0 {
        return false;
    }
    if let Some(Value::Array(segments)) = event.get("message") {
        for segment in segments {
            if segment.get("type").and_then(Value::as_str) == Some("at") {
                if segment.get("data").and_then(|d| d.get("qq")).and_then(value_to_i64) == Some(self_id) {
                    return true;
                }
            }
        }
    }
    if let Some(raw) = event.get("raw_message").and_then(Value::as_str) {
        if raw.contains(&format!("[CQ:at,qq={self_id}")) {
            return true;
        }
    }
    false
}

fn decode_cq_entities(text: &str) -> String {
    text.replace("&#91;", "[")
        .replace("&#93;", "]")
        .replace("&#44;", ",")
        .replace("&amp;", "&")
}

fn strip_cq_codes(raw: &str) -> String {
    let re = Regex::new(r"\[CQ:[^\]]+\]").unwrap();
    decode_cq_entities(&re.replace_all(raw, ""))
}

fn extract_message_text(event: &Value, self_id: i64) -> String {
    if let Some(Value::Array(segments)) = event.get("message") {
        let mut text = String::new();
        for segment in segments {
            match segment.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(value) = segment.get("data").and_then(|d| d.get("text")).and_then(Value::as_str) {
                        text.push_str(value);
                    }
                }
                Some("at") => {
                    // A mention of somebody else is noise; a mention of the bot
                    // is already handled by mentions_bot().
                    let _ = self_id;
                }
                _ => {}
            }
        }
        return decode_cq_entities(&text);
    }
    if let Some(raw) = event.get("message").and_then(Value::as_str) {
        return strip_cq_codes(raw);
    }
    if let Some(raw) = event.get("raw_message").and_then(Value::as_str) {
        return strip_cq_codes(raw);
    }
    String::new()
}

fn send_reply(
    tx: &mpsc::UnboundedSender<Message>,
    chat_type: &str,
    group_id: i64,
    user_id: i64,
    reply: &str,
) {
    let (action, params) = if chat_type == "group" {
        (
            "send_group_msg",
            json!({
                "group_id": group_id,
                "message": format!("[CQ:at,qq={user_id}] {reply}")
            }),
        )
    } else {
        ("send_private_msg", json!({ "user_id": user_id, "message": reply }))
    };
    let payload = json!({
        "action": action,
        "params": params,
        "echo": "baby-growth-record"
    });
    if let Ok(serialized) = serde_json::to_string(&payload) {
        let _ = tx.send(Message::Text(serialized.into()));
    }
}

fn db_log(shared: &Arc<ServerShared>, direction: &str, peer: &str, content: &str) {
    let Ok(conn) = db::connect(&shared.db_path) else { return };
    let _ = db::insert_bot_log(&conn, direction, peer, content);
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_comparison_and_config_validation() {
        assert!(constant_time_eq("abcdefgh", "abcdefgh"));
        assert!(!constant_time_eq("abcdefgh", "abcdefgi"));
        assert!(validate_config(&BotConfig {
            mode: "onebot".into(),
            official_app_id: String::new(),
            official_app_secret: String::new(),
            enabled: true,
            host: "127.0.0.1".into(),
            port: 17300,
            access_token: "12345678".into(),
            allow_group: false,
        })
        .is_ok());
        assert!(validate_config(&BotConfig {
            mode: "onebot".into(),
            official_app_id: String::new(),
            official_app_secret: String::new(),
            enabled: true,
            host: "127.0.0.1".into(),
            port: 80,
            access_token: "12345678".into(),
            allow_group: false,
        })
        .is_err());
    }

    #[test]
    fn cq_code_stripping() {
        assert_eq!(strip_cq_codes("你好 [CQ:at,qq=123] 世界"), "你好  世界");
        assert!(mentions_bot(
            &json!({"message": "[CQ:at,qq=123] 查看今天", "raw_message": "[CQ:at,qq=123] 查看今天"}),
            123
        ));
        assert!(!mentions_bot(&json!({"message": "查看今天"}), 123));
    }

    use chrono::{Duration as ChronoDuration, Local};
    use futures_util::{SinkExt, StreamExt};
    use std::time::Duration;
    use tokio::time::timeout;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    type TestSocket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

    fn private_event(user_id: i64, self_id: i64, message: &str) -> Value {
        json!({
            "post_type": "message", "message_type": "private", "sub_type": "friend",
            "message_id": 1, "user_id": user_id, "message": message, "raw_message": message,
            "font": 0, "self_id": self_id, "time": 0,
            "sender": {"user_id": user_id, "nickname": "小满妈妈", "sex": "unknown"}
        })
    }

    async fn send_and_wait(ws: &mut TestSocket, event: &Value) -> Value {
        ws.send(WsMessage::Text(event.to_string().into()))
            .await
            .expect("send event to gateway");
        loop {
            let next = timeout(Duration::from_secs(5), ws.next())
                .await
                .expect("timed out waiting for OneBot reply");
            let Some(frame) = next else { panic!("websocket closed before reply") };
            let frame = frame.expect("websocket read error");
            if let WsMessage::Text(text) = frame {
                let payload: Value = serde_json::from_str(text.as_str()).expect("action payload should be JSON");
                if payload.get("action").is_some() {
                    return payload;
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reverse_websocket_binds_records_and_queries() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("e2e.db");
        crate::db::init_db(&db_path).unwrap();
        let today = Local::now().date_naive();
        let birthday = (today - ChronoDuration::days(90)).format("%Y-%m-%d").to_string();
        {
            let conn = crate::db::connect(&db_path).unwrap();
            crate::db::create_baby(&conn, "小满", &birthday, "girl").unwrap();
        }
        let pending: PendingBindState = Arc::new(StdMutex::new(None));
        let code = crate::bot::service::generate_bind_code(&pending).code;
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let config = BotConfig {
            mode: "onebot".into(),
            official_app_id: String::new(),
            official_app_secret: String::new(),
            enabled: true,
            host: "127.0.0.1".into(),
            port,
            access_token: "e2e-token-123456".into(),
            allow_group: false,
        };
        let manager = BotManager::new();
        let started = manager.start(db_path.clone(), config.clone(), pending.clone()).await;
        assert!(started.running, "gateway should start: {:?}", started.last_error);

        // A wrong token must never upgrade to a WebSocket.
        let bad_url = format!("ws://127.0.0.1:{port}/onebot/v11/ws?access_token=wrong");
        assert!(tokio_tungstenite::connect_async(bad_url).await.is_err());

        let url = format!("ws://127.0.0.1:{port}/onebot/v11/ws?access_token={}", config.access_token);
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.expect("connect to OneBot gateway");
        let self_id = 10001_i64;
        let user_id = 123456_i64;
        let lifecycle = json!({"post_type": "meta_event", "meta_event_type": "lifecycle", "sub_type": "connect", "self_id": self_id, "time": 0});
        ws.send(WsMessage::Text(lifecycle.to_string().into())).await.unwrap();

        let reply = send_and_wait(&mut ws, &private_event(user_id, self_id, &format!("绑定 {code}"))).await;
        assert_eq!(reply["action"].as_str(), Some("send_private_msg"));
        assert_eq!(reply["params"]["user_id"].as_i64(), Some(user_id));
        let text = reply["params"]["message"].as_str().unwrap();
        assert!(text.contains("绑定成功"), "bind reply: {text}");
        assert!(pending.lock().unwrap().is_none(), "binding code must be one-time");

        let reply = send_and_wait(&mut ws, &private_event(user_id, self_id, "今天奶量180ml，大便2次，小便3次")).await;
        let text = reply["params"]["message"].as_str().unwrap();
        assert!(text.contains("已为小满记下 2 条记录"), "record reply: {text}");
        assert!(text.contains("奶量 180 ml"), "record reply: {text}");
        assert!(text.contains("大便 2 次"), "record reply: {text}");

        let conn = crate::db::connect(&db_path).unwrap();
        let data = crate::db::get_day_data(&conn, &today.format("%Y-%m-%d").to_string()).unwrap();
        assert_eq!(data.summary.milk_ml, 180.0);
        assert_eq!(data.summary.feeding_count, 1);
        assert_eq!(data.summary.pee_count, 3);
        assert_eq!(data.summary.poop_count, 2);
        assert_eq!(data.records.iter().find(|r| r.kind == "feeding").unwrap().source, "qq");
        drop(conn);

        let reply = send_and_wait(&mut ws, &private_event(user_id, self_id, "查看今天")).await;
        let text = reply["params"]["message"].as_str().unwrap();
        assert!(text.contains("奶量：180 ml"), "query reply: {text}");
        assert!(text.contains("小便：3 次"), "query reply: {text}");
        assert!(text.contains("大便：2 次"), "query reply: {text}");
        assert!(text.contains("记录明细"), "query reply: {text}");

        let reply = send_and_wait(&mut ws, &private_event(user_id, self_id, "体重7.8kg 身高65cm")).await;
        let text = reply["params"]["message"].as_str().unwrap();
        assert!(text.contains("已为小满记下 1 条记录"), "growth reply: {text}");
        let reply = send_and_wait(&mut ws, &private_event(user_id, self_id, "成长趋势")).await;
        let text = reply["params"]["message"].as_str().unwrap();
        assert!(text.contains("最新体重：7.8 kg"), "growth trend reply: {text}");
        assert!(text.contains("最新身高：65 cm"), "growth trend reply: {text}");

        let stopped = manager.stop().await;
        assert!(!stopped.running);
        let _ = ws.close(None).await;
    }
}
