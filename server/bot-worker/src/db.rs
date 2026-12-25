use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::Path;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Local, Months, NaiveDate, NaiveDateTime};
use rand::distributions::Alphanumeric;
use rand::Rng;
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::models::*;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub enum AppError {
    Db(rusqlite::Error),
    Io(std::io::Error),
    Validation(String),
    NotFound(String),
    Internal(String),
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::Db(err) => write!(f, "数据库操作失败：{err}"),
            AppError::Io(err) => write!(f, "文件读写失败：{err}"),
            AppError::Validation(msg) => write!(f, "{msg}"),
            AppError::NotFound(msg) => write!(f, "{msg}"),
            AppError::Internal(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for AppError {}

impl From<rusqlite::Error> for AppError {
    fn from(value: rusqlite::Error) -> Self {
        AppError::Db(value)
    }
}

impl From<std::io::Error> for AppError {
    fn from(value: std::io::Error) -> Self {
        AppError::Io(value)
    }
}

impl From<serde_json::Error> for AppError {
    fn from(value: serde_json::Error) -> Self {
        AppError::Internal(format!("配置数据读取失败：{value}"))
    }
}

pub type AppResult<T> = Result<T, AppError>;

fn invalid(message: impl Into<String>) -> AppError {
    AppError::Validation(message.into())
}

// ---------------------------------------------------------------------------
// Connection + schema
// ---------------------------------------------------------------------------

pub fn now_string() -> String {
    Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

pub fn connect(path: &Path) -> AppResult<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    Ok(conn)
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS babies (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL,
    birthday    TEXT NOT NULL,
    gender      TEXT NOT NULL DEFAULT 'unknown' CHECK (gender IN ('girl', 'boy', 'unknown')),
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

-- One unified, well-indexed timeline for all daily care events.
-- Fields that do not apply to a row's kind stay NULL. extra_json is reserved
-- for future record types (temperature, sleep, solids, ...).
CREATE TABLE IF NOT EXISTS care_records (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    baby_id      INTEGER NOT NULL REFERENCES babies(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL CHECK (kind IN ('growth', 'feeding', 'diaper', 'medication')),
    recorded_at  TEXT NOT NULL,
    weight_kg    REAL,
    height_cm    REAL,
    amount_ml    REAL,
    nurse_min    REAL,
    side         TEXT CHECK (side IS NULL OR side IN ('left', 'right', 'both')),
    pee_count    INTEGER,
    poop_count   INTEGER,
    med_name     TEXT,
    dose         TEXT,
    note         TEXT NOT NULL DEFAULT '',
    source       TEXT NOT NULL DEFAULT 'manual' CHECK (source IN ('manual', 'qq')),
    extra_json   TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_records_baby_time ON care_records (baby_id, recorded_at);
CREATE INDEX IF NOT EXISTS idx_records_baby_kind ON care_records (baby_id, kind);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS bot_bindings (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    provider       TEXT NOT NULL DEFAULT 'onebot' CHECK (provider IN ('onebot', 'official')),
    chat_type      TEXT NOT NULL CHECK (chat_type IN ('private', 'group')),
    group_id       INTEGER NOT NULL DEFAULT 0,
    user_id        INTEGER NOT NULL,
    display_name   TEXT NOT NULL DEFAULT '',
    baby_id        INTEGER NOT NULL REFERENCES babies(id) ON DELETE CASCADE,
    created_at     TEXT NOT NULL,
    last_active_at TEXT NOT NULL,
    UNIQUE (chat_type, group_id, user_id)
);

CREATE TABLE IF NOT EXISTS bot_logs (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    direction  TEXT NOT NULL CHECK (direction IN ('in', 'out', 'system')),
    peer       TEXT NOT NULL DEFAULT '',
    content    TEXT NOT NULL,
    created_at TEXT NOT NULL
);

-- v4: persistent one-off reminders. A bound QQ user schedules one from chat;
-- the official worker claims due rows, sends a proactive QQ message, then
-- marks the row sent/failed. due_at is local wall time YYYY-MM-DDTHH:MM:SS.
CREATE TABLE IF NOT EXISTS reminders (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    baby_id    INTEGER NOT NULL REFERENCES babies(id) ON DELETE CASCADE,
    provider   TEXT NOT NULL DEFAULT 'official',
    chat_type  TEXT NOT NULL,
    group_id   INTEGER NOT NULL DEFAULT 0,
    user_id    INTEGER NOT NULL,
    peer_label TEXT NOT NULL DEFAULT '',
    label      TEXT NOT NULL,
    due_at     TEXT NOT NULL,
    status     TEXT NOT NULL DEFAULT 'pending',
    created_at TEXT NOT NULL,
    sent_at    TEXT,
    error      TEXT NOT NULL DEFAULT '',
    repeat_rule TEXT NOT NULL DEFAULT '',
    sent_count  INTEGER NOT NULL DEFAULT 0,
    updated_at  TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_reminders_due ON reminders(status, due_at);
CREATE INDEX IF NOT EXISTS idx_reminders_scope ON reminders(chat_type, group_id, user_id, status);

-- Raw OpenIDs are needed only for proactive sends. Bindings keep hashed ids;
-- this maps the hash used by the service back to the official delivery target.
CREATE TABLE IF NOT EXISTS official_targets (
    chat_type     TEXT NOT NULL,
    chat_id       INTEGER NOT NULL,
    target_openid TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    PRIMARY KEY (chat_type, chat_id)
);

-- v5: event ids already handled, so worker reloads/reconnects cannot reply twice.
CREATE TABLE IF NOT EXISTS processed_messages (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    msg_id       TEXT NOT NULL UNIQUE,
    processed_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_processed_messages_at ON processed_messages(processed_at);

-- v6: 体检档案，附件文件本体放在 data_dir/checkup-files/<sha256>，这里只存元数据。
CREATE TABLE IF NOT EXISTS checkup_records (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    baby_id      INTEGER NOT NULL REFERENCES babies(id) ON DELETE CASCADE,
    checkup_date TEXT NOT NULL,
    title        TEXT NOT NULL DEFAULT '',
    checkup_type TEXT NOT NULL DEFAULT '',
    record_kind  TEXT NOT NULL DEFAULT 'exam_report',
    hospital     TEXT NOT NULL DEFAULT '',
    department   TEXT NOT NULL DEFAULT '',
    notes        TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_checkups_baby_date ON checkup_records(baby_id, checkup_date);
CREATE TABLE IF NOT EXISTS checkup_files (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    checkup_id    INTEGER NOT NULL REFERENCES checkup_records(id) ON DELETE CASCADE,
    sha256        TEXT NOT NULL,
    original_name TEXT NOT NULL,
    mime          TEXT NOT NULL DEFAULT '',
    size_bytes    INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL,
    sort_order    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_checkup_files_checkup ON checkup_files(checkup_id);
CREATE INDEX IF NOT EXISTS idx_checkup_files_sha ON checkup_files(sha256);
"#;

pub fn init_db(path: &Path) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let conn = connect(path)?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    conn.execute_batch(SCHEMA)?;

    // v2: bindings are tagged with the bot provider so OneBot and official QQ
    // bot conversations never mix. Older databases get the column in place.
    let has_provider = {
        let mut stmt = conn.prepare("PRAGMA table_info(bot_bindings)")?;
        let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
        let mut found = false;
        for name in names {
            if name? == "provider" {
                found = true;
                break;
            }
        }
        found
    };
    if !has_provider {
        conn.execute_batch("ALTER TABLE bot_bindings ADD COLUMN provider TEXT NOT NULL DEFAULT 'onebot';")?;
    }

    // v3: structured nursing fields. Existing records imported from baby-diary
    // JSON only had nurseMin/side in extra_json.diary; move those values into
    // real columns and remove the old appended nursing text from note.
    let mut record_columns: Vec<String> = Vec::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(care_records)")?;
        for name in stmt.query_map([], |row| row.get::<_, String>(1))? {
            record_columns.push(name?);
        }
    }
    let added_nurse_column = !record_columns.iter().any(|name| name == "nurse_min");
    let added_side_column = !record_columns.iter().any(|name| name == "side");
    if added_nurse_column {
        conn.execute_batch("ALTER TABLE care_records ADD COLUMN nurse_min REAL;")?;
    }
    if added_side_column {
        conn.execute_batch("ALTER TABLE care_records ADD COLUMN side TEXT;")?;
    }
    if added_nurse_column || added_side_column {
        backfill_nursing_fields(&conn)?;
    }
    // v5: reminders can repeat daily and track send count; processed QQ msg ids persist.
    let mut reminder_columns: Vec<String> = Vec::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(reminders)")?;
        for name in stmt.query_map([], |row| row.get::<_, String>(1))? { reminder_columns.push(name?); }
    }
    if !reminder_columns.iter().any(|name| name == "repeat_rule") {
        conn.execute_batch("ALTER TABLE reminders ADD COLUMN repeat_rule TEXT NOT NULL DEFAULT '';")?;
    }
    if !reminder_columns.iter().any(|name| name == "sent_count") {
        conn.execute_batch("ALTER TABLE reminders ADD COLUMN sent_count INTEGER NOT NULL DEFAULT 0;")?;
    }
    if !reminder_columns.iter().any(|name| name == "updated_at") {
        conn.execute_batch("ALTER TABLE reminders ADD COLUMN updated_at TEXT NOT NULL DEFAULT '';")?;
        conn.execute_batch("UPDATE reminders SET updated_at = COALESCE(sent_at, created_at) WHERE updated_at = '';")?;
    }
    // v7: 区分检查报告 / 病历。既有体检资料默认归为检查报告，用户可在编辑里改。
    let mut checkup_columns: Vec<String> = Vec::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(checkup_records)")?;
        for name in stmt.query_map([], |row| row.get::<_, String>(1))? { checkup_columns.push(name?); }
    }
    if !checkup_columns.iter().any(|name| name == "record_kind") {
        conn.execute_batch("ALTER TABLE checkup_records ADD COLUMN record_kind TEXT NOT NULL DEFAULT 'exam_report';")?;
    }
    conn.pragma_update(None, "user_version", 7)?;
    Ok(())
}

/// One-time v2 → v3 data migration. Reads extra_json.diary (written by the JSON
/// importer in v1.2.0–v1.3.3) and fills the new structured columns. No-op for
/// records without that metadata.
fn backfill_nursing_fields(conn: &Connection) -> AppResult<()> {
    let rows: Vec<(i64, String, String)> = {
        let mut stmt = conn.prepare("SELECT id, note, extra_json FROM care_records WHERE kind = 'feeding'")?;
        let mapped = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        mapped.collect::<Result<Vec<_>, _>>()?
    };
    for (id, note, extra) in rows {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&extra) else {
            continue;
        };
        let Some(diary) = value.get("diary") else {
            continue;
        };
        if diary.get("kind").and_then(|kind| kind.as_str()) != Some("feed") {
            continue;
        }
        let nurse_min = diary
            .get("nurseMin")
            .and_then(|value| value.as_f64())
            .filter(|minutes| *minutes > 0.0);
        let side = diary
            .get("side")
            .and_then(|value| value.as_str())
            .filter(|side| matches!(*side, "left" | "right" | "both"))
            .map(str::to_string);
        let original_note = diary.get("originalNote").and_then(|value| value.as_str());
        let display_note = diary.get("displayNote").and_then(|value| value.as_str());
        let cleaned_note = if display_note == Some(note.as_str()) {
            original_note.unwrap_or("").to_string()
        } else {
            note
        };
        conn.execute(
            "UPDATE care_records SET nurse_min = ?1, side = ?2, note = ?3 WHERE id = ?4",
            params![nurse_min, side, cleaned_note, id],
        )?;
    }
    Ok(())
}

pub fn random_access_token() -> String {
    let mut rng = rand::thread_rng();
    (0..32)
        .map(|_| rng.sample(Alphanumeric) as char)
        .collect::<String>()
}

// ---------------------------------------------------------------------------
// Row mapping helpers
// ---------------------------------------------------------------------------

fn row_to_baby(row: &Row<'_>) -> rusqlite::Result<Baby> {
    Ok(Baby {
        id: row.get("id")?,
        name: row.get("name")?,
        birthday: row.get("birthday")?,
        gender: row.get("gender")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn row_to_record(row: &Row<'_>) -> rusqlite::Result<RecordItem> {
    Ok(RecordItem {
        id: row.get("id")?,
        baby_id: row.get("baby_id")?,
        kind: row.get("kind")?,
        recorded_at: row.get("recorded_at")?,
        weight_kg: row.get("weight_kg")?,
        height_cm: row.get("height_cm")?,
        amount_ml: row.get("amount_ml")?,
        nurse_min: row.get("nurse_min")?,
        side: row.get("side")?,
        pee_count: row.get("pee_count")?,
        poop_count: row.get("poop_count")?,
        med_name: row.get("med_name")?,
        dose: row.get("dose")?,
        note: row.get("note")?,
        source: row.get("source")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn row_to_binding(row: &Row<'_>) -> rusqlite::Result<BotBinding> {
    Ok(BotBinding {
        id: row.get("id")?,
        provider: row.get("provider")?,
        chat_type: row.get("chat_type")?,
        group_id: row.get("group_id")?,
        user_id: row.get("user_id")?,
        display_name: row.get("display_name")?,
        baby_id: row.get("baby_id")?,
        baby_name: row.get("baby_name")?,
        created_at: row.get("created_at")?,
        last_active_at: row.get("last_active_at")?,
    })
}

fn row_to_log(row: &Row<'_>) -> rusqlite::Result<BotLogEntry> {
    Ok(BotLogEntry {
        id: row.get("id")?,
        direction: row.get("direction")?,
        peer: row.get("peer")?,
        content: row.get("content")?,
        created_at: row.get("created_at")?,
    })
}

// ---------------------------------------------------------------------------
// Baby profile
// ---------------------------------------------------------------------------

pub fn get_baby(conn: &Connection) -> AppResult<Option<Baby>> {
    let baby = conn
        .query_row(
            "SELECT id, name, birthday, gender, created_at, updated_at FROM babies ORDER BY id ASC LIMIT 1",
            [],
            row_to_baby,
        )
        .optional()?;
    Ok(baby)
}

pub fn require_baby(conn: &Connection) -> AppResult<Baby> {
    get_baby(conn)?.ok_or_else(|| AppError::NotFound("还没有创建宝宝档案。".into()))
}

fn normalize_gender(gender: &str) -> AppResult<String> {
    let value = gender.trim().to_lowercase();
    match value.as_str() {
        "girl" | "boy" | "unknown" => Ok(value),
        _ => Err(invalid("请选择宝宝的性别。")),
    }
}

fn validate_baby(name: &str, birthday: &str, gender: &str) -> AppResult<(String, String, String, NaiveDate)> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(invalid("请填写宝宝的名字。"));
    }
    if name.chars().count() > 20 {
        return Err(invalid("宝宝的名字请控制在 20 个字以内。"));
    }
    let date = NaiveDate::parse_from_str(birthday.trim(), "%Y-%m-%d")
        .map_err(|_| invalid("请选择正确的生日日期。"))?;
    let today = Local::now().date_naive();
    if date > today {
        return Err(invalid("生日不能晚于今天哦。"));
    }
    let oldest = today
        .checked_sub_months(Months::new(18 * 12))
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(2000, 1, 1).unwrap());
    if date < oldest {
        return Err(invalid("请检查宝宝的生日是否填写正确。"));
    }
    let gender = normalize_gender(gender)?;
    Ok((name, date.format("%Y-%m-%d").to_string(), gender, date))
}

pub fn create_baby(conn: &Connection, name: &str, birthday: &str, gender: &str) -> AppResult<Baby> {
    if get_baby(conn)?.is_some() {
        return Err(invalid("当前版本仅支持一个宝宝档案，可以在「宝宝档案」中修改资料。"));
    }
    let (name, birthday, gender, _) = validate_baby(name, birthday, gender)?;
    let now = now_string();
    conn.execute(
        "INSERT INTO babies (name, birthday, gender, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![name, birthday, gender, now, now],
    )?;
    require_baby(conn)
}

pub fn update_baby(conn: &Connection, id: i64, name: &str, birthday: &str, gender: &str) -> AppResult<Baby> {
    let existing = conn
        .query_row(
            "SELECT id, name, birthday, gender, created_at, updated_at FROM babies WHERE id = ?1",
            params![id],
            row_to_baby,
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound("宝宝档案不存在。".into()))?;
    let (name, birthday, gender, _) = validate_baby(name, birthday, gender)?;
    conn.execute(
        "UPDATE babies SET name = ?1, birthday = ?2, gender = ?3, updated_at = ?4 WHERE id = ?5",
        params![name, birthday, gender, now_string(), id],
    )?;
    let _ = existing;
    conn.query_row(
        "SELECT id, name, birthday, gender, created_at, updated_at FROM babies WHERE id = ?1",
        params![id],
        row_to_baby,
    )
    .map_err(AppError::from)
}

// ---------------------------------------------------------------------------
// Record validation + persistence
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct NormalizedFields {
    weight_kg: Option<f64>,
    height_cm: Option<f64>,
    amount_ml: Option<f64>,
    nurse_min: Option<f64>,
    side: Option<String>,
    pee_count: Option<i64>,
    poop_count: Option<i64>,
    med_name: Option<String>,
    dose: Option<String>,
    note: String,
}

fn finite_in_range(value: f64, min: f64, max: f64, message: &str) -> AppResult<f64> {
    if !value.is_finite() || value < min || value > max {
        return Err(invalid(message));
    }
    Ok(value)
}

fn clean_text(value: Option<&str>, max_chars: usize, label: &str) -> AppResult<Option<String>> {
    let Some(raw) = value else { return Ok(None) };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > max_chars {
        return Err(invalid(format!("{label}请控制在 {max_chars} 个字以内。")));
    }
    Ok(Some(trimmed.to_string()))
}

pub fn normalize_recorded_at(value: &str) -> AppResult<String> {
    let value = value.trim();
    for fmt in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(value, fmt) {
            return Ok(dt.format("%Y-%m-%dT%H:%M:%S").to_string());
        }
    }
    Err(invalid("记录时间格式不正确。"))
}

fn validate_record_for_baby(input: &RecordInput, recorded_at: &str, baby: &Baby) -> AppResult<NormalizedFields> {
    let date_part = recorded_at
        .get(0..10)
        .ok_or_else(|| invalid("记录时间格式不正确。"))?;
    let date = NaiveDate::parse_from_str(date_part, "%Y-%m-%d")
        .map_err(|_| invalid("记录时间格式不正确。"))?;
    let today = Local::now().date_naive();
    if date > today {
        return Err(invalid("还不能记录未来的时间哦。"));
    }
    let birthday = NaiveDate::parse_from_str(&baby.birthday, "%Y-%m-%d")
        .map_err(|_| AppError::Internal("宝宝生日数据异常。".into()))?;
    if date < birthday {
        return Err(invalid("记录时间不能早于宝宝的生日。"));
    }

    let mut fields = NormalizedFields::default();
    fields.note = clean_text(input.note.as_deref(), 200, "备注")?.unwrap_or_default();

    match input.kind.as_str() {
        "growth" => {
            let weight = input
                .weight_kg
                .map(|v| finite_in_range(v, 0.1, 300.0, "体重需要在 0.1–300 kg 之间。"))
                .transpose()?;
            let height = input
                .height_cm
                .map(|v| finite_in_range(v, 10.0, 250.0, "身高需要在 10–250 cm 之间。"))
                .transpose()?;
            if weight.is_none() && height.is_none() {
                return Err(invalid("请至少填写体重或身高中的一项。"));
            }
            fields.weight_kg = weight.map(|v| (v * 1000.0).round() / 1000.0);
            fields.height_cm = height.map(|v| (v * 10.0).round() / 10.0);
        }
        "feeding" => {
            // A feeding can be bottle milk, direct breastfeeding, or both in one record.
            let amount = match input.amount_ml {
                Some(value) if value > 0.0 => Some(finite_in_range(value, 0.5, 5000.0, "奶量需要在 0.5–5000 ml 之间。")?),
                _ => None,
            };
            let nurse = match input.nurse_min {
                Some(value) if value > 0.0 => Some(finite_in_range(value, 0.5, 1440.0, "亲喂时长需要在 0.5–1440 分钟之间。")?),
                _ => None,
            };
            let side = match input.side.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
                None => None,
                Some(raw) => match raw.to_ascii_lowercase().as_str() {
                    "left" => Some("left".to_string()),
                    "right" => Some("right".to_string()),
                    "both" => Some("both".to_string()),
                    _ => return Err(invalid("亲喂侧别只能是左侧、右侧或双侧。")),
                },
            };
            if side.is_some() && nurse.is_none() {
                return Err(invalid("请先填写亲喂时长，再选择左侧/右侧。") );
            }
            if amount.is_none() && nurse.is_none() {
                return Err(invalid("请至少填写奶量或亲喂时长中的一项。"));
            }
            fields.amount_ml = amount.map(|value| (value * 10.0).round() / 10.0);
            fields.nurse_min = nurse.map(|value| (value * 10.0).round() / 10.0);
            fields.side = side;
        }
        "diaper" => {
            let pee = input.pee_count.unwrap_or(0);
            let poop = input.poop_count.unwrap_or(0);
            if pee < 0 || poop < 0 || pee > 50 || poop > 50 {
                return Err(invalid("大小便次数需要在 0–50 次之间。"));
            }
            if pee == 0 && poop == 0 {
                return Err(invalid("请至少填写小便或大便次数中的一项。"));
            }
            fields.pee_count = Some(pee);
            fields.poop_count = Some(poop);
        }
        "medication" => {
            let name = clean_text(input.med_name.as_deref(), 40, "药品名称")?
                .ok_or_else(|| invalid("请填写药品名称。"))?;
            let dose = clean_text(input.dose.as_deref(), 40, "剂量")?;
            fields.med_name = Some(name);
            fields.dose = dose;
        }
        _ => return Err(invalid("不支持的记录类型。")),
    }
    Ok(fields)
}

pub fn get_record_by_id(conn: &Connection, id: i64) -> AppResult<Option<RecordItem>> {
    let record = conn
        .query_row(
            "SELECT id, baby_id, kind, recorded_at, weight_kg, height_cm, amount_ml, nurse_min, side, pee_count, poop_count, med_name, dose, note, source, created_at, updated_at FROM care_records WHERE id = ?1",
            params![id],
            row_to_record,
        )
        .optional()?;
    Ok(record)
}

/// Insert a new record or update an existing one belonging to the active baby.
/// `source` is used only when inserting (bot inserts use "qq", the UI "manual").
pub fn save_record(conn: &Connection, input: &RecordInput, source: &str) -> AppResult<RecordItem> {
    let baby = require_baby(conn)?;
    save_record_for_baby(conn, &baby, input, source)
}

pub fn save_record_for_baby(
    conn: &Connection,
    baby: &Baby,
    input: &RecordInput,
    source: &str,
) -> AppResult<RecordItem> {
    if !matches!(input.kind.as_str(), "growth" | "feeding" | "diaper" | "medication") {
        return Err(invalid("不支持的记录类型。"));
    }
    if !matches!(source, "manual" | "qq") {
        return Err(AppError::Internal("未知的记录来源。".into()));
    }
    let recorded_at = normalize_recorded_at(&input.recorded_at)?;
    let fields = validate_record_for_baby(input, &recorded_at, baby)?;
    let now = now_string();

    if let Some(id) = input.id {
        let existing = conn
            .query_row(
                "SELECT kind, source FROM care_records WHERE id = ?1 AND baby_id = ?2",
                params![id, baby.id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((existing_kind, existing_source)) = existing else {
            return Err(AppError::NotFound("这条记录不存在或已被删除。".into()));
        };
        if existing_kind != input.kind {
            return Err(invalid("编辑记录时不能修改记录类型。"));
        }
        let _ = existing_source;
        conn.execute(
            "UPDATE care_records SET recorded_at = ?1, weight_kg = ?2, height_cm = ?3, amount_ml = ?4, nurse_min = ?5, side = ?6, pee_count = ?7, poop_count = ?8, med_name = ?9, dose = ?10, note = ?11, updated_at = ?12 WHERE id = ?13 AND baby_id = ?14",
            params![
                recorded_at,
                fields.weight_kg,
                fields.height_cm,
                fields.amount_ml,
                fields.nurse_min,
                fields.side,
                fields.pee_count,
                fields.poop_count,
                fields.med_name,
                fields.dose,
                fields.note,
                now,
                id,
                baby.id
            ],
        )?;
        return get_record_by_id(conn, id)?.ok_or_else(|| AppError::Internal("保存后未能读取记录。".into()));
    }

    conn.execute(
        "INSERT INTO care_records (baby_id, kind, recorded_at, weight_kg, height_cm, amount_ml, nurse_min, side, pee_count, poop_count, med_name, dose, note, source, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            baby.id,
            input.kind,
            recorded_at,
            fields.weight_kg,
            fields.height_cm,
            fields.amount_ml,
            fields.nurse_min,
            fields.side,
            fields.pee_count,
            fields.poop_count,
            fields.med_name,
            fields.dose,
            fields.note,
            source,
            now,
            now
        ],
    )?;
    let id = conn.last_insert_rowid();
    get_record_by_id(conn, id)?.ok_or_else(|| AppError::Internal("保存后未能读取记录。".into()))
}

pub fn delete_record(conn: &Connection, id: i64) -> AppResult<()> {
    let baby = require_baby(conn)?;
    let changed = conn.execute(
        "DELETE FROM care_records WHERE id = ?1 AND baby_id = ?2",
        params![id, baby.id],
    )?;
    if changed == 0 {
        return Err(AppError::NotFound("这条记录不存在或已被删除。".into()));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Queries + aggregation
// ---------------------------------------------------------------------------

fn query_records(
    conn: &Connection,
    baby_id: i64,
    kind: Option<&str>,
    start_date: Option<&str>,
    end_date: Option<&str>,
    search: Option<&str>,
) -> AppResult<Vec<RecordItem>> {
    let search_pattern = search
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| format!("%{value}%"));
    let mut stmt = conn.prepare(
        "SELECT id, baby_id, kind, recorded_at, weight_kg, height_cm, amount_ml, nurse_min, side, pee_count, poop_count, med_name, dose, note, source, created_at, updated_at
         FROM care_records
         WHERE baby_id = ?1
           AND (?2 IS NULL OR kind = ?2)
           AND (?3 IS NULL OR substr(recorded_at, 1, 10) >= ?3)
           AND (?4 IS NULL OR substr(recorded_at, 1, 10) <= ?4)
           AND (?5 IS NULL OR note LIKE ?5 OR COALESCE(med_name, '') LIKE ?5 OR COALESCE(dose, '') LIKE ?5)
         ORDER BY recorded_at DESC, id DESC",
    )?;
    let rows = stmt.query_map(
        params![baby_id, kind, start_date, end_date, search_pattern],
        row_to_record,
    )?;
    let mut records = Vec::new();
    for row in rows {
        records.push(row?);
    }
    Ok(records)
}

fn check_optional_date(value: Option<&str>, label: &str) -> AppResult<Option<String>> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(raw) => NaiveDate::parse_from_str(raw, "%Y-%m-%d")
            .map(|date| Some(date.format("%Y-%m-%d").to_string()))
            .map_err(|_| invalid(format!("{label}格式不正确。"))),
    }
}

pub fn list_records(
    conn: &Connection,
    kind: Option<&str>,
    start_date: Option<&str>,
    end_date: Option<&str>,
    search: Option<&str>,
) -> AppResult<Vec<RecordItem>> {
    let baby = require_baby(conn)?;
    if let Some(kind) = kind {
        if !matches!(kind, "growth" | "feeding" | "diaper" | "medication") {
            return Err(invalid("不支持的记录类型。"));
        }
    }
    let start = check_optional_date(start_date, "开始日期")?;
    let end = check_optional_date(end_date, "结束日期")?;
    if let (Some(start), Some(end)) = (start.as_deref(), end.as_deref()) {
        if start > end {
            return Err(invalid("开始日期不能晚于结束日期。"));
        }
    }
    query_records(conn, baby.id, kind, start.as_deref(), end.as_deref(), search)
}

fn summarize_records(date: &str, records: &[RecordItem]) -> DailySummary {
    let mut summary = DailySummary {
        date: date.to_string(),
        ..Default::default()
    };
    for record in records {
        summary.record_count += 1;
        match record.kind.as_str() {
            "feeding" => {
                summary.feeding_count += 1;
                summary.milk_ml += record.amount_ml.unwrap_or(0.0);
            }
            "diaper" => {
                summary.pee_count += record.pee_count.unwrap_or(0);
                summary.poop_count += record.poop_count.unwrap_or(0);
            }
            "medication" => summary.medication_count += 1,
            _ => {}
        }
    }
    summary.milk_ml = (summary.milk_ml * 100.0).round() / 100.0;
    summary
}

pub fn get_day_data(conn: &Connection, date: &str) -> AppResult<DayData> {
    let date = check_optional_date(Some(date), "日期")?.ok_or_else(|| invalid("请选择日期。"))?;
    let baby = require_baby(conn)?;
    let records = query_records(conn, baby.id, None, Some(&date), Some(&date), None)?;
    let summary = summarize_records(&date, &records);
    Ok(DayData {
        date,
        summary,
        records,
    })
}

pub fn get_daily_series(conn: &Connection, start_date: &str, end_date: &str) -> AppResult<Vec<DailyPoint>> {
    let start = NaiveDate::parse_from_str(start_date, "%Y-%m-%d")
        .map_err(|_| invalid("开始日期格式不正确。"))?;
    let end = NaiveDate::parse_from_str(end_date, "%Y-%m-%d")
        .map_err(|_| invalid("结束日期格式不正确。"))?;
    if start > end {
        return Err(invalid("开始日期不能晚于结束日期。"));
    }
    if (end - start).num_days() > 366 {
        return Err(invalid("一次最多查看 366 天的数据。"));
    }
    let baby = require_baby(conn)?;
    let records = query_records(
        conn,
        baby.id,
        None,
        Some(&start.format("%Y-%m-%d").to_string()),
        Some(&end.format("%Y-%m-%d").to_string()),
        None,
    )?;
    let mut grouped: HashMap<String, Vec<RecordItem>> = HashMap::new();
    for record in records {
        let date = record.recorded_at.chars().take(10).collect::<String>();
        grouped.entry(date).or_default().push(record);
    }
    let mut points = Vec::new();
    let mut cursor = start;
    loop {
        let key = cursor.format("%Y-%m-%d").to_string();
        let summary = summarize_records(&key, grouped.get(&key).map(Vec::as_slice).unwrap_or(&[]));
        points.push(DailyPoint {
            date: key,
            milk_ml: summary.milk_ml,
            feeding_count: summary.feeding_count,
            pee_count: summary.pee_count,
            poop_count: summary.poop_count,
            medication_count: summary.medication_count,
        });
        if cursor == end {
            break;
        }
        cursor = cursor.succ_opt().ok_or_else(|| invalid("日期范围无效。"))?;
    }
    Ok(points)
}

/// The most recent feeding record (sqlite sorted newest first), for the
/// dashboard’s elapsed-since-last-feed indicator and the bot reminder.
pub fn get_last_feeding(conn: &Connection) -> AppResult<Option<RecordItem>> {
    let baby = require_baby(conn)?;
    Ok(query_records(conn, baby.id, Some("feeding"), None, None, None)?.into_iter().next())
}

/// Growth records ordered oldest → newest (for charts).
pub fn get_growth_records(conn: &Connection) -> AppResult<Vec<RecordItem>> {
    let baby = require_baby(conn)?;
    let mut records = query_records(conn, baby.id, Some("growth"), None, None, None)?;
    records.reverse();
    Ok(records)
}

// ---------------------------------------------------------------------------
// QQ bot persistence
// ---------------------------------------------------------------------------

pub fn default_bot_config() -> BotConfig {
    BotConfig {
        mode: "onebot".to_string(),
        enabled: false,
        host: "127.0.0.1".to_string(),
        port: 17300,
        access_token: random_access_token(),
        allow_group: false,
        official_app_id: String::new(),
        official_app_secret: String::new(),
    }
}

pub fn load_bot_config(conn: &Connection) -> AppResult<BotConfig> {
    let raw = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'bot_config'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    match raw {
        Some(value) => Ok(serde_json::from_str(&value)?),
        None => {
            let config = default_bot_config();
            save_bot_config(conn, &config)?;
            Ok(config)
        }
    }
}

pub fn save_bot_config(conn: &Connection, config: &BotConfig) -> AppResult<()> {
    let value = serde_json::to_string(config)?;
    conn.execute(
        "INSERT INTO settings (key, value) VALUES ('bot_config', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![value],
    )?;
    Ok(())
}

pub fn find_binding(
    conn: &Connection,
    provider: &str,
    chat_type: &str,
    group_id: i64,
    user_id: i64,
) -> AppResult<Option<BotBinding>> {
    let binding = conn
        .query_row(
            "SELECT b.id, b.provider, b.chat_type, b.group_id, b.user_id, b.display_name, b.baby_id, ba.name AS baby_name, b.created_at, b.last_active_at
             FROM bot_bindings b JOIN babies ba ON ba.id = b.baby_id
             WHERE b.provider = ?1 AND b.chat_type = ?2 AND b.group_id = ?3 AND b.user_id = ?4",
            params![provider, chat_type, group_id, user_id],
            row_to_binding,
        )
        .optional()?;
    Ok(binding)
}

pub fn upsert_binding(
    conn: &Connection,
    provider: &str,
    chat_type: &str,
    group_id: i64,
    user_id: i64,
    display_name: &str,
    baby_id: i64,
) -> AppResult<BotBinding> {
    let now = now_string();
    let display_name = if display_name.trim().is_empty() {
        if provider == "official" { "QQ 官方用户".to_string() } else { format!("QQ {user_id}") }
    } else {
        display_name.trim().chars().take(40).collect::<String>()
    };
    conn.execute(
        "INSERT INTO bot_bindings (provider, chat_type, group_id, user_id, display_name, baby_id, created_at, last_active_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(chat_type, group_id, user_id) DO UPDATE SET
             provider = excluded.provider,
             display_name = excluded.display_name,
             baby_id = excluded.baby_id,
             last_active_at = excluded.last_active_at",
        params![provider, chat_type, group_id, user_id, display_name, baby_id, now, now],
    )?;
    find_binding(conn, provider, chat_type, group_id, user_id)?
        .ok_or_else(|| AppError::Internal("保存绑定关系后未能读取。".into()))
}

pub fn touch_binding(conn: &Connection, id: i64, display_name: &str) -> AppResult<()> {
    let display_name = display_name.trim().chars().take(40).collect::<String>();
    conn.execute(
        "UPDATE bot_bindings SET display_name = CASE WHEN ?2 <> '' THEN ?2 ELSE display_name END, last_active_at = ?3 WHERE id = ?1",
        params![id, display_name, now_string()],
    )?;
    Ok(())
}

pub fn remove_binding(conn: &Connection, id: i64) -> AppResult<()> {
    let changed = conn.execute("DELETE FROM bot_bindings WHERE id = ?1", params![id])?;
    if changed == 0 {
        return Err(AppError::NotFound("这条绑定关系已经不存在了。".into()));
    }
    Ok(())
}

pub fn remove_binding_for_chat(
    conn: &Connection,
    provider: &str,
    chat_type: &str,
    group_id: i64,
    user_id: i64,
) -> AppResult<bool> {
    let changed = conn.execute(
        "DELETE FROM bot_bindings WHERE provider = ?1 AND chat_type = ?2 AND group_id = ?3 AND user_id = ?4",
        params![provider, chat_type, group_id, user_id],
    )?;
    Ok(changed > 0)
}

pub fn list_bindings(conn: &Connection, provider: Option<&str>) -> AppResult<Vec<BotBinding>> {
    let mut stmt = conn.prepare(
        "SELECT b.id, b.provider, b.chat_type, b.group_id, b.user_id, b.display_name, b.baby_id, ba.name AS baby_name, b.created_at, b.last_active_at
         FROM bot_bindings b JOIN babies ba ON ba.id = b.baby_id
         WHERE (?1 IS NULL OR b.provider = ?1)
         ORDER BY b.last_active_at DESC, b.id DESC",
    )?;
    let rows = stmt.query_map(params![provider], row_to_binding)?;
    let mut bindings = Vec::new();
    for row in rows {
        bindings.push(row?);
    }
    Ok(bindings)
}

pub fn insert_bot_log(conn: &Connection, direction: &str, peer: &str, content: &str) -> AppResult<()> {
    if !matches!(direction, "in" | "out" | "system") {
        return Ok(());
    }
    let content = truncate_chars(content.trim(), 3000);
    if content.is_empty() {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO bot_logs (direction, peer, content, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![direction, peer, content, now_string()],
    )?;
    // Keep the rolling log bounded so the database never grows without limit.
    conn.execute(
        "DELETE FROM bot_logs WHERE id <= (SELECT COALESCE(MAX(id), 0) - 250 FROM bot_logs)",
        [],
    )?;
    Ok(())
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn list_bot_logs(conn: &Connection, limit: usize) -> AppResult<Vec<BotLogEntry>> {
    let limit = limit.clamp(1, 250) as i64;
    let mut stmt = conn.prepare(
        "SELECT id, direction, peer, content, created_at FROM (
             SELECT id, direction, peer, content, created_at FROM bot_logs ORDER BY id DESC LIMIT ?1
         ) ORDER BY id ASC",
    )?;
    let rows = stmt.query_map(params![limit], row_to_log)?;
    let mut logs = Vec::new();
    for row in rows {
        logs.push(row?);
    }
    Ok(logs)
}

// ---------------------------------------------------------------------------
// App info + destructive actions
// ---------------------------------------------------------------------------

pub fn get_app_info(conn: &Connection, version: &str, db_path: &Path, data_dir: &Path) -> AppResult<AppInfo> {
    let baby_count: i64 = conn.query_row("SELECT COUNT(*) FROM babies", [], |row| row.get(0))?;
    let record_count: i64 = conn.query_row("SELECT COUNT(*) FROM care_records", [], |row| row.get(0))?;
    Ok(AppInfo {
        version: version.to_string(),
        db_path: db_path.to_string_lossy().to_string(),
        data_dir: data_dir.to_string_lossy().to_string(),
        baby_count,
        record_count,
    })
}

// ---------------------------------------------------------------------------
// Persistent chat reminders (v4)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    pub id: i64,
    pub baby_id: i64,
    pub provider: String,
    pub chat_type: String,
    pub group_id: i64,
    pub user_id: i64,
    pub peer_label: String,
    pub label: String,
    pub due_at: String,
    pub status: String,
    pub created_at: String,
    pub sent_at: Option<String>,
    pub error: String,
    pub repeat_rule: String,
    pub sent_count: i64,
    pub updated_at: String,
}

const REMINDER_COLUMNS: &str = "id, baby_id, provider, chat_type, group_id, user_id, peer_label, label, due_at, status, created_at, sent_at, error, repeat_rule, sent_count, updated_at";

fn row_to_reminder(row: &Row<'_>) -> rusqlite::Result<Reminder> {
    Ok(Reminder {
        id: row.get(0)?,
        baby_id: row.get(1)?,
        provider: row.get(2)?,
        chat_type: row.get(3)?,
        group_id: row.get(4)?,
        user_id: row.get(5)?,
        peer_label: row.get(6)?,
        label: row.get(7)?,
        due_at: row.get(8)?,
        status: row.get(9)?,
        created_at: row.get(10)?,
        sent_at: row.get(11)?,
        error: row.get(12)?,
        repeat_rule: row.get(13)?,
        sent_count: row.get(14)?,
        updated_at: row.get(15)?,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn create_reminder(
    conn: &Connection,
    baby_id: i64,
    provider: &str,
    chat_type: &str,
    group_id: i64,
    user_id: i64,
    peer_label: &str,
    label: &str,
    due_at: &str,
    created_at: &str,
    repeat_rule: &str,
) -> AppResult<i64> {
    conn.execute(
        "INSERT INTO reminders (baby_id, provider, chat_type, group_id, user_id, peer_label, label, due_at, status, created_at, repeat_rule, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9, ?10, ?9)",
        params![baby_id, provider, chat_type, group_id, user_id, peer_label, label, due_at, created_at, repeat_rule],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Pending reminders belonging to this exact chat + member scope, earliest first.
pub fn list_pending_reminders(
    conn: &Connection,
    baby_id: i64,
    chat_type: &str,
    group_id: i64,
    user_id: i64,
) -> AppResult<Vec<Reminder>> {
    let sql = format!(
        "SELECT {} FROM reminders
         WHERE baby_id = ?1 AND chat_type = ?2 AND group_id = ?3 AND user_id = ?4 AND status = 'pending'
         ORDER BY due_at ASC, id ASC",
        REMINDER_COLUMNS
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![baby_id, chat_type, group_id, user_id], row_to_reminder)?;
    let mut out = Vec::new();
    for row in rows { out.push(row?); }
    Ok(out)
}

pub fn cancel_reminder(
    conn: &Connection,
    id: i64,
    baby_id: i64,
    chat_type: &str,
    group_id: i64,
    user_id: i64,
) -> AppResult<bool> {
    let changed = conn.execute(
        "UPDATE reminders SET status = 'cancelled'
         WHERE id = ?1 AND baby_id = ?2 AND chat_type = ?3 AND group_id = ?4 AND user_id = ?5 AND status = 'pending'",
        params![id, baby_id, chat_type, group_id, user_id],
    )?;
    Ok(changed > 0)
}

/// Atomically-ish claim up to 20 due pending reminders by moving them to
/// 'sending'. The official worker is the only scheduler process.
pub fn claim_due_reminders(conn: &Connection, now: &str) -> AppResult<Vec<Reminder>> {
    let sql = format!(
        "SELECT {} FROM reminders WHERE status = 'pending' AND due_at <= ?1 ORDER BY due_at ASC, id ASC LIMIT 20",
        REMINDER_COLUMNS
    );
    let claimed = {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![now], row_to_reminder)?;
        let mut out = Vec::new();
        for row in rows { out.push(row?); }
        out
    };
    for reminder in &claimed {
        conn.execute("UPDATE reminders SET status = 'sending' WHERE id = ?1 AND status = 'pending'", params![reminder.id])?;
    }
    Ok(claimed)
}

pub fn mark_reminder_sent(conn: &Connection, id: i64, sent_at: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE reminders SET status = 'sent', sent_at = ?2, updated_at = ?2, sent_count = sent_count + 1, error = '' WHERE id = ?1",
        params![id, sent_at],
    )?;
    Ok(())
}

/// Recurring reminder: after a successful send, advance due_at to its next
/// occurrence and put it back to pending instead of marking it sent forever.
pub fn mark_reminder_recurred(conn: &Connection, id: i64, next_due_at: &str, sent_at: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE reminders SET status = 'pending', due_at = ?2, sent_at = ?3, updated_at = ?3, sent_count = sent_count + 1, error = '' WHERE id = ?1",
        params![id, next_due_at, sent_at],
    )?;
    Ok(())
}


pub fn get_reminder(conn: &Connection, id: i64) -> AppResult<Option<Reminder>> {
    let sql = format!("SELECT {} FROM reminders WHERE id = ?1", REMINDER_COLUMNS);
    Ok(conn.query_row(&sql, params![id], row_to_reminder).optional()?)
}

/// All reminders (newest due first), for the desktop reminders panel.
pub fn list_all_reminders(conn: &Connection) -> AppResult<Vec<Reminder>> {
    let sql = format!(
        "SELECT {} FROM reminders
         ORDER BY CASE status WHEN 'pending' THEN 0 WHEN 'sending' THEN 1 WHEN 'failed' THEN 2 ELSE 3 END, due_at DESC, id DESC LIMIT 120",
        REMINDER_COLUMNS
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], row_to_reminder)?;
    let mut out = Vec::new();
    for row in rows { out.push(row?); }
    Ok(out)
}

/// Most relevant reminder for a chat scope, used by「推迟10分钟」when no id is given.
pub fn latest_reminder_in_scope(conn: &Connection, baby_id: i64, chat_type: &str, group_id: i64, user_id: i64) -> AppResult<Option<Reminder>> {
    let sql = format!(
        "SELECT {} FROM reminders
         WHERE baby_id = ?1 AND chat_type = ?2 AND group_id = ?3 AND user_id = ?4 AND status != 'cancelled'
         ORDER BY CASE status WHEN 'pending' THEN 0 WHEN 'sending' THEN 1 ELSE 2 END, COALESCE(sent_at, created_at) DESC, id DESC LIMIT 1",
        REMINDER_COLUMNS
    );
    Ok(conn.query_row(&sql, params![baby_id, chat_type, group_id, user_id], row_to_reminder).optional()?)
}

pub fn cancel_reminder_by_id(conn: &Connection, id: i64) -> AppResult<bool> {
    let changed = conn.execute("UPDATE reminders SET status = 'cancelled', updated_at = ?2 WHERE id = ?1 AND status != 'cancelled'", params![id, now_string()])?;
    Ok(changed > 0)
}

/// Move a pending or already-sent reminder to a new due time.
pub fn reschedule_reminder(conn: &Connection, id: i64, due_at: &str) -> AppResult<bool> {
    let changed = conn.execute(
        "UPDATE reminders SET status = 'pending', due_at = ?2, sent_at = NULL, error = '', updated_at = ?3 WHERE id = ?1 AND status != 'cancelled'",
        params![id, due_at, now_string()],
    )?;
    Ok(changed > 0)
}

pub fn was_processed_message(conn: &Connection, msg_id: &str) -> AppResult<bool> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM processed_messages WHERE msg_id = ?1", params![msg_id], |row| row.get(0))?;
    Ok(count > 0)
}

pub fn remember_processed_message(conn: &Connection, msg_id: &str, processed_at: &str) -> AppResult<()> {
    conn.execute("INSERT OR IGNORE INTO processed_messages (msg_id, processed_at) VALUES (?1, ?2)", params![msg_id, processed_at])?;
    let cutoff = (Local::now() - ChronoDuration::days(3)).format("%Y-%m-%dT%H:%M:%S").to_string();
    let _ = conn.execute("DELETE FROM processed_messages WHERE processed_at < ?1", params![cutoff]);
    Ok(())
}

pub fn mark_reminder_failed(conn: &Connection, id: i64, error: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE reminders SET status = 'failed', error = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, error, now_string()],
    )?;
    Ok(())
}

/// After a crash/restart any 'sending' row was never confirmed; put it back so
/// the next connected scheduler tick can retry it.
pub fn reset_sending_reminders(conn: &Connection) -> AppResult<usize> {
    Ok(conn.execute("UPDATE reminders SET status = 'pending' WHERE status = 'sending'", [])?)
}

pub fn remember_official_target(
    conn: &Connection,
    chat_type: &str,
    chat_id: i64,
    target_openid: &str,
    updated_at: &str,
) -> AppResult<()> {
    conn.execute(
        "INSERT INTO official_targets (chat_type, chat_id, target_openid, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(chat_type, chat_id) DO UPDATE SET target_openid = excluded.target_openid, updated_at = excluded.updated_at",
        params![chat_type, chat_id, target_openid, updated_at],
    )?;
    Ok(())
}

pub fn lookup_official_target(conn: &Connection, chat_type: &str, chat_id: i64) -> AppResult<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT target_openid FROM official_targets WHERE chat_type = ?1 AND chat_id = ?2",
            params![chat_type, chat_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?)
}

pub fn clear_all_data(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        "DELETE FROM reminders;
         DELETE FROM official_targets;
         DELETE FROM processed_messages;
         DELETE FROM checkup_files;
         DELETE FROM checkup_records;
         DELETE FROM bot_logs;
         DELETE FROM bot_bindings;
         DELETE FROM care_records;
         DELETE FROM babies;",
    )?;
    // The gateway is stopped by the caller. Persist that it is disabled too, so
    // restarting the app does not silently bring a bot with no baby back up.
    let mut config = load_bot_config(conn)?;
    config.enabled = false;
    save_bot_config(conn, &config)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Demo data (used from the welcome screen so the app can be explored safely)
// ---------------------------------------------------------------------------

pub fn seed_demo_data(conn: &Connection) -> AppResult<Baby> {
    if get_baby(conn)?.is_some() {
        return Err(invalid("已经有宝宝档案了，不能再载入示例数据。"));
    }
    let now = Local::now();
    let today = now.date_naive();
    let birthday = today - ChronoDuration::days(138);
    let baby = create_baby(conn, "小满", &birthday.format("%Y-%m-%d").to_string(), "girl")?;

    let now_dt = now.naive_local();
    let at = |days_ago: i64, hour: u32, minute: u32| -> String {
        let date = today - ChronoDuration::days(days_ago);
        date.and_hms_opt(hour, minute, 0)
            .unwrap()
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string()
    };

    // Deterministic, realistic sample data for the past two weeks.
    let weight_plan = [(13_i64, 7.10_f64, 63.2_f64), (9, 7.24, 64.0), (5, 7.38, 64.6), (1, 7.52, 65.3)];
    for (days_ago, weight, height) in weight_plan {
        let input = RecordInput {
            id: None,
            kind: "growth".into(),
            recorded_at: at(days_ago, 9, 10),
            weight_kg: Some(weight),
            height_cm: Some(height),
            note: Some("晨起测量".into()),
            ..Default::default()
        };
        save_record_for_baby(conn, &baby, &input, if days_ago <= 1 { "qq" } else { "manual" })?;
    }

    let base_amounts = [160.0, 150.0, 170.0, 140.0, 160.0];
    let times = [(6, 40), (10, 10), (14, 0), (17, 30), (21, 10)];
    for days_ago in (1..=13_i64).rev() {
        let variation = ((days_ago * 7) % 5) as i64 - 2;
        for (index, (hour, minute)) in times.iter().enumerate() {
            let amount = base_amounts[index] + (variation * 5) as f64;
            let input = RecordInput {
                id: None,
                kind: "feeding".into(),
                recorded_at: at(days_ago, *hour, *minute),
                amount_ml: Some(amount),
                note: Some(if index == 4 { "睡前奶".into() } else { "配方奶".into() }),
                ..Default::default()
            };
            let source = if days_ago <= 2 && index == 4 { "qq" } else { "manual" };
            save_record_for_baby(conn, &baby, &input, source)?;
        }

        let pee_total = 5 + (days_ago % 3);
        let input = RecordInput {
            id: None,
            kind: "diaper".into(),
            recorded_at: at(days_ago, 20, 30),
            pee_count: Some(pee_total),
            poop_count: Some(if days_ago % 4 == 0 { 2 } else { 1 }),
            note: Some("全天汇总".into()),
            ..Default::default()
        };
        save_record_for_baby(conn, &baby, &input, if days_ago <= 2 { "qq" } else { "manual" })?;

        let input = RecordInput {
            id: None,
            kind: "medication".into(),
            recorded_at: at(days_ago, 8, 30),
            med_name: Some("维生素D3".into()),
            dose: Some("1 滴".into()),
            note: Some("奶后服用".into()),
            ..Default::default()
        };
        save_record_for_baby(conn, &baby, &input, "manual")?;
    }

    // Today: only generate a light morning so the dashboard shows a day in progress.
    let today_minutes = (now_dt.time().format("%H").to_string().parse::<i64>().unwrap_or(9) * 60
        + now_dt.time().format("%M").to_string().parse::<i64>().unwrap_or(0))
    .clamp(20, 23 * 60 + 59);
    let make_today = |minutes_ago: i64| -> String {
        let ts = now_dt - ChronoDuration::minutes(minutes_ago);
        ts.format("%Y-%m-%dT%H:%M:%S").to_string()
    };
    let bright = |value: i64| -> i64 { value.clamp(0, today_minutes.saturating_sub(2)) };

    let feed_time = make_today(bright(95));
    save_record_for_baby(
        conn,
        &baby,
        &RecordInput {
            id: None,
            kind: "feeding".into(),
            recorded_at: feed_time,
            amount_ml: Some(160.0),
            note: Some("配方奶".into()),
            ..Default::default()
        },
        "manual",
    )?;
    let feed_time_2 = make_today(bright(20));
    save_record_for_baby(
        conn,
        &baby,
        &RecordInput {
            id: None,
            kind: "feeding".into(),
            recorded_at: feed_time_2,
            amount_ml: Some(150.0),
            note: Some("配方奶".into()),
            ..Default::default()
        },
        "manual",
    )?;
    save_record_for_baby(
        conn,
        &baby,
        &RecordInput {
            id: None,
            kind: "diaper".into(),
            recorded_at: make_today(bright(55)),
            pee_count: Some(2),
            poop_count: Some(1),
            note: Some("黄色软便".into()),
            ..Default::default()
        },
        "qq",
    )?;
    save_record_for_baby(
        conn,
        &baby,
        &RecordInput {
            id: None,
            kind: "medication".into(),
            recorded_at: make_today(bright(35)),
            med_name: Some("维生素D3".into()),
            dose: Some("1 滴".into()),
            note: None,
            ..Default::default()
        },
        "manual",
    )?;

    Ok(baby)
}
