use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Core domain models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Baby {
    pub id: i64,
    pub name: String,
    pub birthday: String,
    pub gender: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecordItem {
    pub id: i64,
    pub baby_id: i64,
    pub kind: String,
    pub recorded_at: String,
    pub weight_kg: Option<f64>,
    pub height_cm: Option<f64>,
    pub amount_ml: Option<f64>,
    /// Breastfeeding (亲喂) duration in minutes; independent from bottle amount_ml.
    pub nurse_min: Option<f64>,
    /// "left" | "right" | "both" when the nursing session has a known side.
    pub side: Option<String>,
    pub pee_count: Option<i64>,
    pub poop_count: Option<i64>,
    pub med_name: Option<String>,
    pub dose: Option<String>,
    pub note: String,
    pub source: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Payload used for creating and updating a record from the desktop UI.
/// Every optional field may be omitted by JavaScript; irrelevant fields are
/// cleared on the server according to `kind`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecordInput {
    #[serde(default)]
    pub id: Option<i64>,
    pub kind: String,
    pub recorded_at: String,
    #[serde(default)]
    pub weight_kg: Option<f64>,
    #[serde(default)]
    pub height_cm: Option<f64>,
    #[serde(default)]
    pub amount_ml: Option<f64>,
    #[serde(default)]
    pub nurse_min: Option<f64>,
    #[serde(default)]
    pub side: Option<String>,
    #[serde(default)]
    pub pee_count: Option<i64>,
    #[serde(default)]
    pub poop_count: Option<i64>,
    #[serde(default)]
    pub med_name: Option<String>,
    #[serde(default)]
    pub dose: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct DailySummary {
    pub date: String,
    pub milk_ml: f64,
    pub feeding_count: i64,
    pub pee_count: i64,
    pub poop_count: i64,
    pub medication_count: i64,
    pub record_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DayData {
    pub date: String,
    pub summary: DailySummary,
    pub records: Vec<RecordItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DailyPoint {
    pub date: String,
    pub milk_ml: f64,
    pub feeding_count: i64,
    pub pee_count: i64,
    pub poop_count: i64,
    pub medication_count: i64,
}

// ---------------------------------------------------------------------------
// QQ bot models
// ---------------------------------------------------------------------------

fn default_bot_mode() -> String {
    "onebot".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BotConfig {
    /// "onebot" = reverse WebSocket gateway (NapCat/LLOneBot),
    /// "official" = QQ Open Platform official bot (AppID + AppSecret).
    #[serde(default = "default_bot_mode")]
    pub mode: String,
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub access_token: String,
    pub allow_group: bool,
    #[serde(default)]
    pub official_app_id: String,
    #[serde(default)]
    pub official_app_secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BotStatus {
    pub running: bool,
    pub connected_clients: usize,
    pub listening: Option<String>,
    pub started_at: Option<String>,
    pub last_event_at: Option<String>,
    pub self_id: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BotBinding {
    pub id: i64,
    pub provider: String,
    pub chat_type: String,
    pub group_id: i64,
    pub user_id: i64,
    pub display_name: String,
    pub baby_id: i64,
    pub baby_name: String,
    pub created_at: String,
    pub last_active_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BotLogEntry {
    pub id: i64,
    pub direction: String,
    pub peer: String,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PendingCodeInfo {
    pub code: String,
    pub expires_at: String,
    pub expires_in_seconds: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotOverview {
    pub config: BotConfig,
    pub status: BotStatus,
    pub bindings: Vec<BotBinding>,
    pub logs: Vec<BotLogEntry>,
    pub pending_code: Option<PendingCodeInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub db_path: String,
    pub data_dir: String,
    pub baby_count: i64,
    pub record_count: i64,
}
