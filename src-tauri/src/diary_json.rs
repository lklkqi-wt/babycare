//! Lossless import/export for the baby-diary JSON format (version 1).
//!
//! Shape:
//!   { "version": 1, "baby": { "name", "birthDate", "sex" },
//!     "entries": [ { "id", "kind", "at", "createdAt", ... } ], "exportedAt" }
//!
//! The JSON timestamps are UTC ISO-8601 strings. The app's existing columns store
//! local wall-clock strings, so this module converts at the boundary while
//! preserving milliseconds. Extra per-entry source details (original UUID,
//! breast/formula split, nursing minutes, supplement code) live under
//! `extra_json.diary` so a round trip does not lose them.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{json, Value};

use crate::db::{self, AppError, AppResult};
use crate::models::Baby;

const MAX_IMPORT_BYTES: u64 = 30 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;

// ---------------------------------------------------------------------------
// Wire format (public shape mirrors the supplied baby-diary JSON)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DiaryBaby {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub birth_date: String,
    #[serde(default)]
    pub sex: String,
}

fn serialize_opt_f64<S>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match value {
        Some(number) if number.is_finite() => {
            if number.fract() == 0.0 && *number >= i64::MIN as f64 && *number <= i64::MAX as f64 {
                serializer.serialize_i64(*number as i64)
            } else {
                serializer.serialize_f64(*number)
            }
        }
        _ => serializer.serialize_none(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DiaryEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pee: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poop: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "serialize_opt_f64")]
    pub breast_ml: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "serialize_opt_f64")]
    pub formula_ml: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "serialize_opt_f64")]
    pub nurse_min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grams: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mm: Option<i64>,
    /// Not present in every file of this format; emitted when the app has a
    /// medication dose that the simpler supplement format cannot otherwise carry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dose: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiaryFile {
    pub version: u32,
    pub baby: DiaryBaby,
    #[serde(default)]
    pub entries: Vec<DiaryEntry>,
    #[serde(default)]
    pub exported_at: Option<String>,
}

// ---------------------------------------------------------------------------
// Preview / result models for Tauri commands & UI
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct DiaryImportCounts {
    pub feed: usize,
    pub diaper: usize,
    pub supplement: usize,
    pub weight: usize,
    pub height: usize,
}

impl DiaryImportCounts {
    fn add(&mut self, kind: &str) {
        match kind {
            "feed" => self.feed += 1,
            "diaper" => self.diaper += 1,
            "supplement" => self.supplement += 1,
            "weight" => self.weight += 1,
            "height" => self.height += 1,
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiaryImportPreview {
    pub baby_name: String,
    pub birth_date: String,
    pub sex: String,
    pub baby_matches: bool,
    pub total_entries: usize,
    pub duplicate_entries: usize,
    pub new_entries: usize,
    pub counts: DiaryImportCounts,
    pub first_at: Option<String>,
    pub last_at: Option<String>,
    pub exported_at: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiaryImportResult {
    pub imported: usize,
    pub skipped: usize,
    pub replaced: bool,
    pub total_records: usize,
    pub baby_updated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiaryExportResult {
    pub path: String,
    pub file_name: String,
    pub entry_count: usize,
    pub byte_count: usize,
}

// ---------------------------------------------------------------------------
// Parsing + validation (UTF-8 timestamps -> app local storage strings)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct ParsedEntry {
    source_id: String,
    db_kind: &'static str,
    recorded_at: String,
    created_at_local: String,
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
    extra_json: String,
}

#[derive(Debug)]
struct ParsedDiary {
    baby_name: String,
    birth_date: String,
    sex: String,
    gender: String,
    exported_at: Option<String>,
    entries: Vec<ParsedEntry>,
    counts: DiaryImportCounts,
}

impl ParsedDiary {
    fn matches_baby(&self, baby: &Baby) -> bool {
        self.baby_name == baby.name.trim() && self.birth_date == baby.birthday.trim()
    }
}

fn validation(message: impl Into<String>) -> AppError {
    AppError::Validation(message.into())
}

fn entry_error(index: usize, kind: &str, message: &str) -> AppError {
    validation(format!("第 {} 条记录（{}）：{}", index + 1, if kind.is_empty() { "未知类型" } else { kind }, message))
}

fn normalize_sex(raw: &str) -> AppResult<(String, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "unknown" | "unspecified" => Ok(("unknown".to_string(), "unknown".to_string())),
        "male" | "m" | "boy" => Ok(("male".to_string(), "boy".to_string())),
        "female" | "f" | "girl" => Ok(("female".to_string(), "girl".to_string())),
        other => Err(validation(format!(
            "baby.sex 的值「{other}」无法识别，应为 male 或 female。"
        ))),
    }
}

fn sex_from_gender(gender: &str) -> &'static str {
    match gender {
        "boy" => "male",
        "girl" => "female",
        _ => "unknown",
    }
}

fn format_local_storage(value: &DateTime<Local>) -> String {
    if value.timestamp_subsec_nanos() == 0 {
        value.format("%Y-%m-%dT%H:%M:%S").to_string()
    } else {
        value.format("%Y-%m-%dT%H:%M:%S%.3f").to_string()
    }
}

fn parse_utc_to_local(value: &str, what: &str) -> Result<DateTime<Local>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(format!("{what} 不能为空，应为带时区的 ISO 时间。"));
    }
    let parsed = DateTime::parse_from_rfc3339(value)
        .map_err(|_| format!("{what} 不是有效的带时区 ISO 时间（例如 2026-12-20T02:44:45.647Z）。"))?;
    Ok(parsed.with_timezone(&Local))
}

fn local_storage_to_utc_iso(value: &str) -> AppResult<String> {
    let value = value.trim();
    let naive = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S"))
        .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M"))
        .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S"))
        .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M"))
        .map_err(|_| AppError::Internal(format!("无法解析已保存的时间「{value}」，暂时不能导出。")))?;
    let local = Local
        .from_local_datetime(&naive)
        .earliest()
        .ok_or_else(|| AppError::Internal(format!("无法将时间「{value}」转换到本机时区。")))?;
    Ok(local.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn display_local_time(value: &str) -> String {
    if value.len() >= 16 {
        format!("{} {}", &value[0..10], &value[11..16])
    } else {
        value.to_string()
    }
}

fn side_label(side: &str) -> &'static str {
    match side {
        "left" => "左侧",
        "right" => "右侧",
        "both" => "双侧",
        _ => "",
    }
}

fn feed_display_note(original: &str, nurse_min: f64, side: Option<&str>) -> String {
    let mut details: Vec<String> = Vec::new();
    if nurse_min > 0.0 {
        if nurse_min.fract() == 0.0 {
            details.push(format!("亲喂 {} 分钟", nurse_min as i64));
        } else {
            details.push(format!("亲喂 {nurse_min} 分钟"));
        }
    }
    if let Some(side) = side {
        let label = side_label(side);
        if !label.is_empty() {
            details.push(label.to_string());
        }
    }
    let original = original.trim();
    if details.is_empty() {
        original.to_string()
    } else if original.is_empty() {
        details.join(" · ")
    } else {
        format!("{original} · {}", details.join(" · "))
    }
}

fn supplement_med_name(item: &str) -> String {
    match item {
        "d3" => "维生素D3".to_string(),
        "probiotic" => "益生菌".to_string(),
        other => other.to_string(),
    }
}

fn supplement_item_from_med_name(name: &str) -> String {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "d3" | "vd3" | "维生素d3" | "维生素d3滴" => "d3".to_string(),
        "probiotic" | "益生菌" => "probiotic".to_string(),
        _ if trimmed.is_empty() => "supplement".to_string(),
        _ => trimmed.chars().take(40).collect(),
    }
}

fn parse_diary_json(text: &str) -> AppResult<ParsedDiary> {
    let text = text.trim_start_matches('﻿').trim();
    if text.is_empty() {
        return Err(validation("JSON 文件是空的。"));
    }
    let file: DiaryFile = serde_json::from_str(text)
        .map_err(|err| validation(format!("这不是有效的日记 JSON 文件：{err}")))?;
    if file.version != 1 {
        return Err(validation(format!(
            "暂不支持 version {} 的日记文件（目前支持 version 1）。",
            file.version
        )));
    }

    let baby_name = file.baby.name.trim().to_string();
    if baby_name.is_empty() || baby_name.chars().count() > 20 {
        return Err(validation("baby.name 需要填写 1–20 个字的宝宝名字。"));
    }
    let birth_date = file.baby.birth_date.trim().to_string();
    let birth = NaiveDate::parse_from_str(&birth_date, "%Y-%m-%d")
        .map_err(|_| validation("baby.birthDate 应为 YYYY-MM-DD 格式的日期。"))?;
    let today = Local::now().date_naive();
    if birth > today {
        return Err(validation("baby.birthDate 不能晚于今天。"));
    }
    let (sex, gender) = normalize_sex(&file.baby.sex)?;

    if file.entries.len() > MAX_ENTRIES {
        return Err(validation(format!("日记条目太多（最多支持 {MAX_ENTRIES} 条）。")));
    }

    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut entries: Vec<ParsedEntry> = Vec::with_capacity(file.entries.len());
    let mut counts = DiaryImportCounts::default();

    for (index, entry) in file.entries.iter().enumerate() {
        let kind = entry.kind.trim().to_ascii_lowercase();
        let id = entry.id.trim().to_string();
        if id.is_empty() {
            return Err(entry_error(index, &kind, "id 不能为空。"));
        }
        if id.chars().count() > 128 {
            return Err(entry_error(index, &kind, "id 太长。"));
        }
        if !seen_ids.insert(id.clone()) {
            return Err(entry_error(index, &kind, "id 在文件里重复出现。"));
        }

        let at = parse_utc_to_local(&entry.at, "at").map_err(|message| entry_error(index, &kind, &message))?;
        let created_raw = entry.created_at.as_deref().unwrap_or(entry.at.as_str());
        let created = parse_utc_to_local(created_raw, "createdAt").map_err(|message| entry_error(index, &kind, &message))?;
        let at_date = at.date_naive();
        if at_date < birth || at_date > today {
            return Err(entry_error(
                index,
                &kind,
                &format!("at 对应的日期 {at_date} 不在宝宝生日与今天之间。"),
            ));
        }
        let recorded_at = format_local_storage(&at);
        let created_at_local = format_local_storage(&created);

        let note = entry.note.as_deref().unwrap_or("").trim().to_string();
        if note.chars().count() > 200 {
            return Err(entry_error(index, &kind, "note 请控制在 200 个字以内。"));
        }

        match kind.as_str() {
            "feed" => {
                let breast = entry.breast_ml.unwrap_or(0.0);
                let formula = entry.formula_ml.unwrap_or(0.0);
                let nurse = entry.nurse_min.unwrap_or(0.0);
                if !breast.is_finite() || !formula.is_finite() || !nurse.is_finite() {
                    return Err(entry_error(index, &kind, "奶量或亲喂时长不是有效数字。"));
                }
                if breast < 0.0 || formula < 0.0 || nurse < 0.0 {
                    return Err(entry_error(index, &kind, "奶量和亲喂时长不能是负数。"));
                }
                if nurse > 1440.0 {
                    return Err(entry_error(index, &kind, "亲喂时长超过一天，请检查 nurseMin。"));
                }
                let total = breast + formula;
                if total > 5000.0 {
                    return Err(entry_error(index, &kind, "奶量合计超过 5000 ml。"));
                }
                if total <= 0.0 && nurse <= 0.0 {
                    return Err(entry_error(index, &kind, "既没有奶量（breastMl + formulaMl）也没有亲喂时长（nurseMin）。"));
                }
                let side = match entry.side.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    None => None,
                    Some(raw) => match raw.to_ascii_lowercase().as_str() {
                        "left" | "right" | "both" => Some(raw.to_ascii_lowercase()),
                        _ => return Err(entry_error(index, &kind, "side 只能是 left、right 或 both。")),
                    },
                };
                let display_note = feed_display_note(&note, nurse, side.as_deref());
                if display_note.chars().count() > 200 {
                    return Err(entry_error(index, &kind, "note 加上亲喂信息后超过 200 字，请精简备注。"));
                }
                let amount_ml = (total * 10.0).round() / 10.0;
                let meta = json!({
                    "diary": {
                        "id": id,
                        "kind": "feed",
                        "breastMl": breast,
                        "formulaMl": formula,
                        "nurseMin": nurse,
                        "side": side,
                        "amountMl": amount_ml,
                        "originalNote": note.clone(),
                        "displayNote": display_note
                    }
                });
                entries.push(ParsedEntry {
                    source_id: id.clone(),
                    db_kind: "feeding",
                    recorded_at,
                    created_at_local,
                    weight_kg: None,
                    height_cm: None,
                    amount_ml: Some(amount_ml),
                    nurse_min: if nurse > 0.0 { Some(nurse) } else { None },
                    side: side.clone(),
                    pee_count: None,
                    poop_count: None,
                    med_name: None,
                    dose: None,
                    // Structured nurse_min/side are the source of truth now.
                    note,
                    extra_json: serde_json::to_string(&meta).map_err(|err| AppError::Internal(format!("保存导入元数据失败：{err}")))?,
                });
            }
            "diaper" => {
                let pee = entry.pee.unwrap_or(0);
                let poop = entry.poop.unwrap_or(0);
                if !(0..=50).contains(&pee) || !(0..=50).contains(&poop) {
                    return Err(entry_error(index, &kind, "pee / poop 次数需要在 0–50 次之间。"));
                }
                if pee == 0 && poop == 0 {
                    return Err(entry_error(index, &kind, "pee 和 poop 不能同时为 0。"));
                }
                let meta = json!({"diary": {"id": id, "kind": "diaper"}});
                entries.push(ParsedEntry {
                    source_id: id.clone(),
                    db_kind: "diaper",
                    recorded_at,
                    created_at_local,
                    weight_kg: None,
                    height_cm: None,
                    amount_ml: None,
                    nurse_min: None,
                    side: None,
                    pee_count: Some(pee),
                    poop_count: Some(poop),
                    med_name: None,
                    dose: None,
                    note,
                    extra_json: serde_json::to_string(&meta).map_err(|err| AppError::Internal(format!("保存导入元数据失败：{err}")))?,
                });
            }
            "supplement" => {
                let item = entry.item.as_deref().unwrap_or("").trim().to_string();
                if item.is_empty() || item.chars().count() > 40 {
                    return Err(entry_error(index, &kind, "item 需要填写 1–40 个字的补充剂标识（如 d3、probiotic）。"));
                }
                let dose = entry.dose.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                if dose.as_ref().is_some_and(|value| value.chars().count() > 40) {
                    return Err(entry_error(index, &kind, "dose 请控制在 40 个字以内。"));
                }
                let med_name = supplement_med_name(&item);
                let meta = json!({"diary": {"id": id, "kind": "supplement", "item": item, "medName": med_name}});
                entries.push(ParsedEntry {
                    source_id: id.clone(),
                    db_kind: "medication",
                    recorded_at,
                    created_at_local,
                    weight_kg: None,
                    height_cm: None,
                    amount_ml: None,
                    nurse_min: None,
                    side: None,
                    pee_count: None,
                    poop_count: None,
                    med_name: Some(med_name),
                    dose,
                    note,
                    extra_json: serde_json::to_string(&meta).map_err(|err| AppError::Internal(format!("保存导入元数据失败：{err}")))?,
                });
            }
            "weight" => {
                let grams = entry.grams.ok_or_else(|| entry_error(index, &kind, "缺少 grams（体重，克）。"))?;
                if grams <= 0 {
                    return Err(entry_error(index, &kind, "grams 必须大于 0。"));
                }
                let kg = (grams as f64 / 1000.0 * 1000.0).round() / 1000.0;
                if !(0.1..=300.0).contains(&kg) {
                    return Err(entry_error(index, &kind, "grams 换算后不在 0.1–300 kg 之间。"));
                }
                let meta = json!({"diary": {"id": id, "kind": "weight"}});
                entries.push(ParsedEntry {
                    source_id: id.clone(),
                    db_kind: "growth",
                    recorded_at,
                    created_at_local,
                    weight_kg: Some(kg),
                    height_cm: None,
                    amount_ml: None,
                    nurse_min: None,
                    side: None,
                    pee_count: None,
                    poop_count: None,
                    med_name: None,
                    dose: None,
                    note,
                    extra_json: serde_json::to_string(&meta).map_err(|err| AppError::Internal(format!("保存导入元数据失败：{err}")))?,
                });
            }
            "height" => {
                let mm = entry.mm.ok_or_else(|| entry_error(index, &kind, "缺少 mm（身高，毫米）。"))?;
                if mm <= 0 {
                    return Err(entry_error(index, &kind, "mm 必须大于 0。"));
                }
                let cm = (mm as f64 / 10.0 * 10.0).round() / 10.0;
                if !(10.0..=250.0).contains(&cm) {
                    return Err(entry_error(index, &kind, "mm 换算后不在 10–250 cm 之间。"));
                }
                let meta = json!({"diary": {"id": id, "kind": "height"}});
                entries.push(ParsedEntry {
                    source_id: id.clone(),
                    db_kind: "growth",
                    recorded_at,
                    created_at_local,
                    weight_kg: None,
                    height_cm: Some(cm),
                    amount_ml: None,
                    nurse_min: None,
                    side: None,
                    pee_count: None,
                    poop_count: None,
                    med_name: None,
                    dose: None,
                    note,
                    extra_json: serde_json::to_string(&meta).map_err(|err| AppError::Internal(format!("保存导入元数据失败：{err}")))?,
                });
            }
            other => {
                return Err(entry_error(index, &kind, &format!("不支持的记录类型「{other}」（支持 feed / diaper / supplement / weight / height）。")));
            }
        }
        counts.add(&kind);
    }

    Ok(ParsedDiary {
        baby_name,
        birth_date,
        sex,
        gender,
        exported_at: file.exported_at,
        entries,
        counts,
    })
}

// ---------------------------------------------------------------------------
// Preview
// ---------------------------------------------------------------------------

fn existing_export_ids(conn: &Connection, baby: &Baby) -> AppResult<HashSet<String>> {
    Ok(build_export_entries(conn, baby)?.into_iter().map(|entry| entry.id).collect())
}

fn preview_from_parsed(parsed: &ParsedDiary, conn: &Connection, baby: &Baby) -> AppResult<DiaryImportPreview> {
    let baby_matches = parsed.matches_baby(baby);
    let mut warnings: Vec<String> = Vec::new();
    let duplicate_entries = if baby_matches {
        let existing = existing_export_ids(conn, baby)?;
        parsed.entries.iter().filter(|entry| existing.contains(&entry.source_id)).count()
    } else {
        0
    };
    let total_entries = parsed.entries.len();
    let new_entries = total_entries.saturating_sub(duplicate_entries);

    if !baby_matches {
        warnings.push(format!(
            "文件里的宝宝是「{}」（{}），与当前档案「{}」（{}）不一致；只能替换全部数据，不能合并。",
            parsed.baby_name, parsed.birth_date, baby.name, baby.birthday
        ));
    } else if parsed.gender != baby.gender {
        warnings.push("文件里的性别与当前档案不同；合并导入只新增记录，不会修改现有宝宝档案。".to_string());
    }
    if duplicate_entries > 0 {
        warnings.push(format!("已有 {duplicate_entries} 条相同来源 ID 的记录；合并时会自动跳过，不会重复。"));
    }
    if total_entries == 0 {
        warnings.push("文件里没有记录（0 条）。".to_string());
    }

    let first_at = parsed.entries.iter().map(|entry| entry.recorded_at.as_str()).min();
    let last_at = parsed.entries.iter().map(|entry| entry.recorded_at.as_str()).max();
    Ok(DiaryImportPreview {
        baby_name: parsed.baby_name.clone(),
        birth_date: parsed.birth_date.clone(),
        sex: parsed.sex.clone(),
        baby_matches,
        total_entries,
        duplicate_entries,
        new_entries,
        counts: parsed.counts.clone(),
        first_at: first_at.map(display_local_time),
        last_at: last_at.map(display_local_time),
        exported_at: parsed.exported_at.clone(),
        warnings,
    })
}

pub fn preview_import_text(text: &str, conn: &Connection) -> AppResult<DiaryImportPreview> {
    let parsed = parse_diary_json(text)?;
    let baby = db::require_baby(conn)?;
    preview_from_parsed(&parsed, conn, &baby)
}

fn read_import_file(path: &Path) -> AppResult<String> {
    let metadata = fs::metadata(path)
        .map_err(|err| validation(format!("无法读取 JSON 文件 {}：{err}", path.display())))?;
    if metadata.len() > MAX_IMPORT_BYTES {
        return Err(validation(format!(
            "JSON 文件太大（{:.1} MB）；目前最多支持导入 30 MB 的文件。",
            metadata.len() as f64 / 1024.0 / 1024.0
        )));
    }
    if !metadata.is_file() {
        return Err(validation("请选择一个 JSON 文件（不是文件夹）。"));
    }
    fs::read_to_string(path).map_err(|err| validation(format!("无法以 UTF-8 读取 JSON 文件 {}：{err}", path.display())))
}

pub fn preview_import_file(path: &Path, conn: &Connection) -> AppResult<DiaryImportPreview> {
    let text = read_import_file(path)?;
    preview_import_text(&text, conn)
}

// ---------------------------------------------------------------------------
// Import (merge / replace)
// ---------------------------------------------------------------------------

fn insert_entry(tx: &rusqlite::Transaction<'_>, baby_id: i64, entry: &ParsedEntry, imported_at: &str) -> AppResult<()> {
    tx.execute(
        "INSERT INTO care_records (baby_id, kind, recorded_at, weight_kg, height_cm, amount_ml, nurse_min, side, pee_count, poop_count, med_name, dose, note, source, extra_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'manual', ?14, ?15, ?16)",
        params![
            baby_id,
            entry.db_kind,
            entry.recorded_at,
            entry.weight_kg,
            entry.height_cm,
            entry.amount_ml,
            entry.nurse_min,
            entry.side.as_deref(),
            entry.pee_count,
            entry.poop_count,
            entry.med_name.as_deref(),
            entry.dose.as_deref(),
            entry.note,
            entry.extra_json,
            entry.created_at_local,
            imported_at,
        ],
    )?;
    Ok(())
}

pub fn import_diary_text(text: &str, conn: &mut Connection, mode: &str) -> AppResult<DiaryImportResult> {
    let parsed = parse_diary_json(text)?;
    let current_baby = db::require_baby(conn)?;
    let imported_at = db::now_string();
    match mode.trim().to_ascii_lowercase().as_str() {
        "merge" => {
            if !parsed.matches_baby(&current_baby) {
                return Err(validation(format!(
                    "文件里的宝宝（{}，{}）与当前档案（{}，{}）不一致，不能合并到当前宝宝；请选择「替换全部数据」，或取消导入。",
                    parsed.baby_name, parsed.birth_date, current_baby.name, current_baby.birthday
                )));
            }
            let existing_ids = existing_export_ids(conn, &current_baby)?;
            let tx = conn.transaction()?;
            let mut imported = 0usize;
            let mut skipped = 0usize;
            for entry in &parsed.entries {
                if existing_ids.contains(&entry.source_id) {
                    skipped += 1;
                    continue;
                }
                insert_entry(&tx, current_baby.id, entry, &imported_at)?;
                imported += 1;
            }
            let total_records: i64 = tx.query_row(
                "SELECT COUNT(*) FROM care_records WHERE baby_id = ?1",
                params![current_baby.id],
                |row| row.get(0),
            )?;
            tx.commit()?;
            Ok(DiaryImportResult {
                imported,
                skipped,
                replaced: false,
                total_records: total_records as usize,
                baby_updated: false,
            })
        }
        "replace" => {
            let tx = conn.transaction()?;
            db::update_baby(&tx, current_baby.id, &parsed.baby_name, &parsed.birth_date, &parsed.gender)?;
            tx.execute("DELETE FROM care_records WHERE baby_id = ?1", params![current_baby.id])?;
            for entry in &parsed.entries {
                insert_entry(&tx, current_baby.id, entry, &imported_at)?;
            }
            let total_records: i64 = tx.query_row(
                "SELECT COUNT(*) FROM care_records WHERE baby_id = ?1",
                params![current_baby.id],
                |row| row.get(0),
            )?;
            tx.commit()?;
            Ok(DiaryImportResult {
                imported: parsed.entries.len(),
                skipped: 0,
                replaced: true,
                total_records: total_records as usize,
                baby_updated: true,
            })
        }
        _ => Err(validation("不支持的导入方式。")),
    }
}

pub fn import_diary_file(path: &Path, conn: &mut Connection, mode: &str) -> AppResult<DiaryImportResult> {
    let text = read_import_file(path)?;
    import_diary_text(&text, conn, mode)
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

fn fnv1a(seed: u64, bytes: &[u8]) -> u64 {
    let mut hash = seed;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// A stable, UUID-shaped id for records created inside this app (which only
/// have integer ids). The same record+part always gets the same exported id,
/// which also lets export -> merge import recognize its own entries.
fn synthetic_entry_id(namespace: &str, record_id: i64) -> String {
    let input = format!("{namespace}:{record_id}");
    let high = fnv1a(0xcbf29ce484222325, input.as_bytes());
    let low = fnv1a(0x84222325cbf29ce4, input.as_bytes());
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&high.to_be_bytes());
    bytes[8..].copy_from_slice(&low.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

struct ExportRow {
    id: i64,
    kind: String,
    recorded_at: String,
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
    extra_json: String,
    created_at: String,
}

fn string_or_none(value: &str) -> Option<String> {
    if value.trim().is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn meta_text<'a>(meta: Option<&'a Value>, key: &str) -> Option<&'a str> {
    meta.and_then(|value| value.get(key)).and_then(Value::as_str)
}

fn meta_number(meta: Option<&Value>, key: &str) -> Option<f64> {
    meta.and_then(|value| value.get(key)).and_then(Value::as_f64)
}

fn meta_kind(meta: Option<&Value>) -> Option<&str> {
    meta_text(meta, "kind")
}

fn meta_id(meta: Option<&Value>, fallback: String) -> String {
    meta_text(meta, "id").filter(|id| !id.trim().is_empty()).unwrap_or(&fallback).to_string()
}

fn note_for_feed_export(meta: Option<&Value>, current_note: &str) -> Option<String> {
    if let Some(display_note) = meta_text(meta, "displayNote") {
        let original_note = meta_text(meta, "originalNote").unwrap_or("");
        if !display_note.is_empty() && current_note == display_note {
            return string_or_none(original_note);
        }
    }
    string_or_none(current_note)
}

fn build_export_entries(conn: &Connection, baby: &Baby) -> AppResult<Vec<DiaryEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, recorded_at, weight_kg, height_cm, amount_ml, nurse_min, side, pee_count, poop_count, med_name, dose, note, extra_json, created_at
         FROM care_records WHERE baby_id = ?1 ORDER BY recorded_at ASC, id ASC",
    )?;
    let rows = stmt.query_map(params![baby.id], |row| {
        Ok(ExportRow {
            id: row.get(0)?,
            kind: row.get(1)?,
            recorded_at: row.get(2)?,
            weight_kg: row.get(3)?,
            height_cm: row.get(4)?,
            amount_ml: row.get(5)?,
            nurse_min: row.get(6)?,
            side: row.get(7)?,
            pee_count: row.get(8)?,
            poop_count: row.get(9)?,
            med_name: row.get(10)?,
            dose: row.get(11)?,
            note: row.get(12)?,
            extra_json: row.get(13)?,
            created_at: row.get(14)?,
        })
    })?;

    let mut output: Vec<DiaryEntry> = Vec::new();
    for row in rows {
        let row = row?;
        let at = local_storage_to_utc_iso(&row.recorded_at).map_err(|err| {
            AppError::Internal(format!("记录 #{} 的发生时间无法导出：{err}", row.id))
        })?;
        let created_at = local_storage_to_utc_iso(&row.created_at).map_err(|err| {
            AppError::Internal(format!("记录 #{} 的创建时间无法导出：{err}", row.id))
        })?;
        let extra: Value = serde_json::from_str(&row.extra_json).unwrap_or(Value::Null);
        let meta = extra.get("diary");
        let fallback_id = synthetic_entry_id(&row.kind, row.id);

        match row.kind.as_str() {
            "feeding" => {
                let amount = row.amount_ml.unwrap_or(0.0);
                let mut breast_ml = 0.0;
                let mut formula_ml = amount;
                // Nurse minutes and side are first-class columns now (editable in the app).
                // The import metadata is only needed for the original breast/formula split.
                let nurse_min = row.nurse_min.unwrap_or(0.0);
                let side = row.side.clone();
                let id = meta_id(meta, fallback_id);
                if meta_kind(meta) == Some("feed") {
                    let snapshot_total = meta_number(meta, "amountMl").unwrap_or(amount);
                    if (amount - snapshot_total).abs() < 0.05 {
                        breast_ml = meta_number(meta, "breastMl").unwrap_or(0.0);
                        formula_ml = meta_number(meta, "formulaMl").unwrap_or(amount - breast_ml);
                    } else {
                        // The user edited the amount in the app. Preserve the total
                        // and nursing data, but use formula for the edited amount.
                        formula_ml = amount;
                    }
                }
                let note = note_for_feed_export(meta, &row.note);
                output.push(DiaryEntry {
                    id,
                    kind: "feed".to_string(),
                    at: at.clone(),
                    created_at: Some(created_at),
                    breast_ml: Some(breast_ml),
                    formula_ml: Some(formula_ml),
                    nurse_min: Some(nurse_min),
                    side,
                    note,
                    ..Default::default()
                });
            }
            "diaper" => {
                let id = meta_id(meta, fallback_id);
                output.push(DiaryEntry {
                    id,
                    kind: "diaper".to_string(),
                    at: at.clone(),
                    created_at: Some(created_at),
                    pee: Some(row.pee_count.unwrap_or(0)),
                    poop: Some(row.poop_count.unwrap_or(0)),
                    note: string_or_none(&row.note),
                    ..Default::default()
                });
            }
            "medication" => {
                let fallback = synthetic_entry_id("supplement", row.id);
                let source_item = meta_text(meta, "item");
                let source_med_name = meta_text(meta, "medName");
                let item = if meta_kind(meta) == Some("supplement") {
                    match source_item {
                        Some(item) if row.med_name.as_deref() == source_med_name => item.to_string(),
                        _ => supplement_item_from_med_name(row.med_name.as_deref().unwrap_or("")),
                    }
                } else {
                    supplement_item_from_med_name(row.med_name.as_deref().unwrap_or(""))
                };
                output.push(DiaryEntry {
                    id: meta_id(meta, fallback),
                    kind: "supplement".to_string(),
                    at: at.clone(),
                    created_at: Some(created_at),
                    item: Some(item),
                    note: string_or_none(&row.note),
                    dose: row.dose.as_deref().and_then(|value| string_or_none(value)),
                    ..Default::default()
                });
            }
            "growth" => {
                if let Some(weight) = row.weight_kg {
                    let id = if meta_kind(meta) == Some("weight") {
                        meta_id(meta, synthetic_entry_id("weight", row.id))
                    } else {
                        synthetic_entry_id("weight", row.id)
                    };
                    output.push(DiaryEntry {
                        id,
                        kind: "weight".to_string(),
                        at: at.clone(),
                        created_at: Some(created_at.clone()),
                        grams: Some((weight * 1000.0).round() as i64),
                        note: string_or_none(&row.note),
                        ..Default::default()
                    });
                }
                if let Some(height) = row.height_cm {
                    let id = if meta_kind(meta) == Some("height") {
                        meta_id(meta, synthetic_entry_id("height", row.id))
                    } else {
                        synthetic_entry_id("height", row.id)
                    };
                    output.push(DiaryEntry {
                        id,
                        kind: "height".to_string(),
                        at: at.clone(),
                        created_at: Some(created_at.clone()),
                        mm: Some((height * 10.0).round() as i64),
                        note: string_or_none(&row.note),
                        ..Default::default()
                    });
                }
            }
            _ => {}
        }
    }
    Ok(output)
}

pub fn export_diary_json(conn: &Connection) -> AppResult<String> {
    let baby = db::get_baby(conn)?
        .ok_or_else(|| validation("还没有宝宝档案，暂时没有可以导出的内容。"))?;
    let entries = build_export_entries(conn, &baby)?;
    let file = DiaryFile {
        version: 1,
        baby: DiaryBaby {
            name: baby.name.clone(),
            birth_date: baby.birthday.clone(),
            sex: sex_from_gender(&baby.gender).to_string(),
        },
        entries,
        exported_at: Some(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
    };
    let mut text = serde_json::to_string_pretty(&file)
        .map_err(|err| AppError::Internal(format!("生成导出 JSON 失败：{err}")))?;
    text.push('\n');
    Ok(text)
}

pub fn export_diary_file(path: &Path, conn: &Connection) -> AppResult<DiaryExportResult> {
    let mut target: PathBuf = path.to_path_buf();
    if target.extension().is_none() {
        target.set_extension("json");
    }
    let text = export_diary_json(conn)?;
    fs::write(&target, text.as_bytes()).map_err(|err| {
        validation(format!("保存 JSON 文件失败（{}）：{err}", target.display()))
    })?;
    Ok(DiaryExportResult {
        path: target.to_string_lossy().to_string(),
        file_name: target
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "baby-diary.json".to_string()),
        entry_count: {
            let parsed: DiaryFile = serde_json::from_str(&text).map_err(|err| AppError::Internal(format!("导出内容校验失败：{err}")))?;
            parsed.entries.len()
        },
        byte_count: text.len(),
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RecordInput;

    fn db_with_baby(name: &str, birthday: &str, gender: &str) -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("diary-test.db");
        db::init_db(&path).unwrap();
        let conn = db::connect(&path).unwrap();
        db::create_baby(&conn, name, birthday, gender).unwrap();
        (dir, conn)
    }

    fn sample_file_json() -> String {
        let entries = vec![
            json!({"id":"11111111-1111-4111-8111-111111111111","kind":"feed","at":"2026-11-17T18:30:00.000Z","createdAt":"2026-11-07T18:30:00.000Z","breastMl":40,"formulaMl":40,"nurseMin":0}),
            json!({"id":"22222222-2222-4222-8222-222222222222","kind":"feed","at":"2026-11-20T08:00:00.000Z","createdAt":"2026-11-20T08:00:00.000Z","breastMl":0,"formulaMl":0,"nurseMin":2,"side":"right"}),
            json!({"id":"33333333-3333-4333-8333-333333333333","kind":"feed","at":"2026-12-14T12:42:36.587Z","createdAt":"2026-12-14T12:53:43.317Z","breastMl":0,"formulaMl":60,"nurseMin":40,"side":"both","note":"亲喂"}),
            json!({"id":"44444444-4444-4444-8444-444444444444","kind":"diaper","at":"2026-11-18T01:27:00.000Z","createdAt":"2026-11-18T01:27:00.000Z","pee":2,"poop":1}),
            json!({"id":"55555555-5555-4555-8555-555555555555","kind":"supplement","at":"2026-11-18T01:56:00.000Z","createdAt":"2026-11-18T01:56:00.000Z","item":"probiotic"}),
            json!({"id":"66666666-6666-4666-8666-666666666666","kind":"weight","at":"2026-11-19T23:55:00.000Z","createdAt":"2026-11-19T23:55:00.000Z","grams":3550}),
            json!({"id":"77777777-7777-4777-8777-777777777777","kind":"height","at":"2026-11-21T07:35:00.000Z","createdAt":"2026-11-21T07:35:00.000Z","mm":550}),
        ];
        let file = json!({
            "version": 1,
            "baby": {"name":"小满","birthDate":"2026-11-02","sex":"female"},
            "entries": entries,
            "exportedAt": "2026-12-20T02:44:45.647Z"
        });
        serde_json::to_string_pretty(&file).unwrap()
    }

    #[test]
    fn diary_roundtrip_and_merge_dedupe() {
        let (_dir, mut conn) = db_with_baby("小满", "2026-11-02", "girl");
        let text = sample_file_json();
        let preview = preview_import_text(&text, &conn).unwrap();
        assert!(preview.baby_matches);
        assert_eq!(preview.total_entries, 7);
        assert_eq!(preview.duplicate_entries, 0);
        assert_eq!(preview.new_entries, 7);
        assert_eq!(preview.counts, DiaryImportCounts { feed: 3, diaper: 1, supplement: 1, weight: 1, height: 1 });
        assert_eq!(preview.first_at.as_deref(), Some("2026-11-18 02:30"));

        let result = import_diary_text(&text, &mut conn, "merge").unwrap();
        assert_eq!(result.imported, 7);
        assert_eq!(result.skipped, 0);
        assert_eq!(result.total_records, 7);

        let nurse_only: (f64, Option<f64>, Option<String>, String) = conn
            .query_row("SELECT amount_ml, nurse_min, side, note FROM care_records WHERE kind='feeding' AND amount_ml=0", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
            .unwrap();
        assert_eq!(nurse_only.0, 0.0);
        assert_eq!(nurse_only.1, Some(2.0));
        assert_eq!(nurse_only.2.as_deref(), Some("right"));
        assert_eq!(nurse_only.3, "", "nurse info is structured now, not duplicated in note");
        let combined: (Option<f64>, Option<String>, String) = conn
            .query_row("SELECT nurse_min, side, note FROM care_records WHERE kind='feeding' AND amount_ml=60", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap();
        assert_eq!(combined.0, Some(40.0));
        assert_eq!(combined.1.as_deref(), Some("both"));
        assert_eq!(combined.2, "亲喂", "original note is preserved");
        let med: String = conn.query_row("SELECT med_name FROM care_records WHERE kind='medication'", [], |row| row.get(0)).unwrap();
        assert_eq!(med, "益生菌");

        let exported = export_diary_json(&conn).unwrap();
        let exported_value: Value = serde_json::from_str(&exported).unwrap();
        let original_value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(exported_value["version"], 1);
        assert_eq!(exported_value["baby"], original_value["baby"]);
        let mut exported_entries = exported_value["entries"].as_array().unwrap().clone();
        let mut original_entries = original_value["entries"].as_array().unwrap().clone();
        exported_entries.sort_by_key(|e| e["id"].as_str().unwrap().to_string());
        original_entries.sort_by_key(|e| e["id"].as_str().unwrap().to_string());
        assert_eq!(exported_entries, original_entries, "exported entries should match the source semantics");

        let preview_again = preview_import_text(&exported, &conn).unwrap();
        assert_eq!(preview_again.duplicate_entries, 7);
        assert_eq!(preview_again.new_entries, 0);
        let again = import_diary_text(&exported, &mut conn, "merge").unwrap();
        assert_eq!(again.imported, 0);
        assert_eq!(again.skipped, 7);
        assert_eq!(again.total_records, 7);
    }

    #[test]
    fn diary_replace_updates_profile_and_replaces_records() {
        let (_dir, mut conn) = db_with_baby("旧名字", "2026-01-01", "boy");
        let today = Local::now().date_naive();
        let now = format!("{}T10:00:00", today.format("%Y-%m-%d"));
        db::save_record(
            &conn,
            &RecordInput { kind: "diaper".into(), recorded_at: now, pee_count: Some(1), poop_count: Some(1), ..Default::default() },
            "manual",
        )
        .unwrap();
        let text = sample_file_json();
        let preview = preview_import_text(&text, &conn).unwrap();
        assert!(!preview.baby_matches);
        assert_eq!(preview.duplicate_entries, 0);
        let err = import_diary_text(&text, &mut conn, "merge").unwrap_err().to_string();
        assert!(err.contains("不一致"), "{err}");
        let result = import_diary_text(&text, &mut conn, "replace").unwrap();
        assert!(result.replaced);
        assert!(result.baby_updated);
        assert_eq!(result.imported, 7);
        assert_eq!(result.total_records, 7);
        let baby = db::require_baby(&conn).unwrap();
        assert_eq!(baby.name, "小满");
        assert_eq!(baby.birthday, "2026-11-02");
        assert_eq!(baby.gender, "girl");
        let exported: Value = serde_json::from_str(&export_diary_json(&conn).unwrap()).unwrap();
        assert_eq!(exported["baby"]["sex"], "female");
        assert_eq!(exported["entries"].as_array().unwrap().len(), 7);
    }

    #[test]
    fn diary_exports_app_records_and_recognises_own_entries() {
        let (_dir, mut conn) = db_with_baby("小满", "2026-11-02", "girl");
        let today = Local::now().date_naive();
        let now = format!("{}T10:00:00", today.format("%Y-%m-%d"));
        db::save_record(&conn, &RecordInput { kind: "feeding".into(), recorded_at: now.clone(), amount_ml: Some(180.0), note: Some("睡前".into()), ..Default::default() }, "manual").unwrap();
        db::save_record(&conn, &RecordInput { kind: "growth".into(), recorded_at: now.clone(), weight_kg: Some(7.8), height_cm: Some(64.5), ..Default::default() }, "qq").unwrap();
        db::save_record(&conn, &RecordInput { kind: "diaper".into(), recorded_at: now.clone(), pee_count: Some(2), poop_count: Some(1), ..Default::default() }, "manual").unwrap();
        db::save_record(&conn, &RecordInput { kind: "medication".into(), recorded_at: now.clone(), med_name: Some("维生素D3".into()), dose: Some("1滴".into()), ..Default::default() }, "manual").unwrap();

        let text = export_diary_json(&conn).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let entries = value["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 5, "growth with both measurements splits into weight + height");
        let kinds: Vec<&str> = entries.iter().map(|entry| entry["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds.iter().filter(|kind| **kind == "weight").count(), 1);
        assert_eq!(kinds.iter().filter(|kind| **kind == "height").count(), 1);
        assert_eq!(kinds.iter().filter(|kind| **kind == "feed").count(), 1);
        assert_eq!(kinds.iter().filter(|kind| **kind == "diaper").count(), 1);
        assert_eq!(kinds.iter().filter(|kind| **kind == "supplement").count(), 1);
        let weight = entries.iter().find(|entry| entry["kind"] == "weight").unwrap();
        assert_eq!(weight["grams"], 7800);
        let height = entries.iter().find(|entry| entry["kind"] == "height").unwrap();
        assert_eq!(height["mm"], 645);
        let supplement = entries.iter().find(|entry| entry["kind"] == "supplement").unwrap();
        assert_eq!(supplement["item"], "d3");
        assert_eq!(supplement["dose"], "1滴");
        let feed = entries.iter().find(|entry| entry["kind"] == "feed").unwrap();
        assert_eq!(feed["formulaMl"], 180);
        assert_eq!(feed["breastMl"], 0);
        assert_eq!(feed["nurseMin"], 0);
        assert_eq!(feed["note"], "睡前");
        let ids: HashSet<&str> = entries.iter().map(|entry| entry["id"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), 5);
        for id in &ids {
            let parts: Vec<&str> = id.split('-').collect();
            assert_eq!(parts.iter().map(|part| part.len()).collect::<Vec<_>>(), vec![8, 4, 4, 4, 12], "{id}");
        }

        let preview = preview_import_text(&text, &conn).unwrap();
        assert_eq!(preview.duplicate_entries, 5);
        let result = import_diary_text(&text, &mut conn, "merge").unwrap();
        assert_eq!(result.imported, 0);
        assert_eq!(result.skipped, 5);
        assert_eq!(result.total_records, 4, "four database rows exist, one growth row carries two fields");
    }

    #[test]
    fn diary_rejects_invalid_files() {
        let (_dir, conn) = db_with_baby("小满", "2026-11-02", "girl");

        let bad_version = json!({"version": 2, "baby": {"name":"小满","birthDate":"2026-11-02","sex":"female"}, "entries": []});
        assert!(parse_diary_json(&bad_version.to_string()).unwrap_err().to_string().contains("version 2"));

        let bad_kind = json!({"version": 1, "baby": {"name":"小满","birthDate":"2026-11-02","sex":"female"}, "entries": [{"id":"a","kind":"unknown","at":"2026-12-19T00:00:00.000Z"}]});
        let message = parse_diary_json(&bad_kind.to_string()).unwrap_err().to_string();
        assert!(message.contains("第 1 条记录") && message.contains("unknown"), "{message}");

        let zero_feed = json!({"version": 1, "baby": {"name":"小满","birthDate":"2026-11-02","sex":"female"}, "entries": [{"id":"a","kind":"feed","at":"2026-12-19T00:00:00.000Z","createdAt":"2026-12-19T00:00:00.000Z","breastMl":0,"formulaMl":0,"nurseMin":0}]});
        assert!(parse_diary_json(&zero_feed.to_string()).unwrap_err().to_string().contains("既没有奶量"));

        let duplicate = json!({"version": 1, "baby": {"name":"小满","birthDate":"2026-11-02","sex":"female"}, "entries": [
            {"id":"dup","kind":"diaper","at":"2026-12-19T00:00:00.000Z","createdAt":"2026-12-19T00:00:00.000Z","pee":1,"poop":0},
            {"id":"dup","kind":"diaper","at":"2026-12-19T00:01:00.000Z","createdAt":"2026-12-19T00:01:00.000Z","pee":1,"poop":0}
        ]});
        assert!(parse_diary_json(&duplicate.to_string()).unwrap_err().to_string().contains("重复"));

        let bad_time = json!({"version": 1, "baby": {"name":"小满","birthDate":"2026-11-02","sex":"female"}, "entries": [{"id":"a","kind":"diaper","at":"not-a-date","createdAt":"2026-12-19T00:00:00.000Z","pee":1,"poop":0}]});
        assert!(parse_diary_json(&bad_time.to_string()).unwrap_err().to_string().contains("at"));
        assert!(preview_import_text("{not json", &conn).is_err());
    }

    /// Manual probe against a real supplied diary file. It uses a brand-new
    /// temporary SQLite database and never touches the live app database.
    /// PowerShell: $env:BABY_GROWTH_REAL_DIARY_JSON=...; cargo test --lib real_diary_file_probe -- --ignored --nocapture
    #[test]
    #[ignore = "manual probe: set BABY_GROWTH_REAL_DIARY_JSON to a diary JSON path"]
    fn real_diary_file_probe() {
        let file_path = std::env::var("BABY_GROWTH_REAL_DIARY_JSON").expect("set BABY_GROWTH_REAL_DIARY_JSON");
        let text = fs::read_to_string(&file_path).unwrap();
        let parsed = parse_diary_json(&text).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("real-diary-probe.db");
        db::init_db(&path).unwrap();
        let mut conn = db::connect(&path).unwrap();
        db::create_baby(&conn, &parsed.baby_name, &parsed.birth_date, &parsed.gender).unwrap();

        let preview = preview_import_text(&text, &conn).unwrap();
        println!("real_diary: entries={} counts={:?} first={:?} last={:?} matches={}", preview.total_entries, preview.counts, preview.first_at, preview.last_at, preview.baby_matches);
        assert!(preview.baby_matches);
        assert_eq!(preview.total_entries, parsed.entries.len());
        assert_eq!(preview.counts, parsed.counts);
        assert_eq!(preview.duplicate_entries, 0);
        assert_eq!(preview.new_entries, preview.total_entries);

        let result = import_diary_text(&text, &mut conn, "merge").unwrap();
        println!("real_diary: imported={} skipped={} total_db_records={}", result.imported, result.skipped, result.total_records);
        assert_eq!(result.imported, preview.total_entries);
        assert_eq!(result.skipped, 0);
        assert_eq!(result.total_records, preview.total_entries);
        let mut stmt = conn.prepare("SELECT kind, COUNT(*) FROM care_records GROUP BY kind ORDER BY kind").unwrap();
        let db_counts: Vec<(String, i64)> = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().map(Result::unwrap).collect();
        drop(stmt);
        println!("real_diary: db_counts={db_counts:?}");
        let db_map: std::collections::HashMap<&str, i64> = db_counts.iter().map(|(kind, count)| (kind.as_str(), *count)).collect();
        assert_eq!(db_map.get("feeding").copied(), Some(preview.counts.feed as i64));
        assert_eq!(db_map.get("diaper").copied(), Some(preview.counts.diaper as i64));
        assert_eq!(db_map.get("medication").copied(), Some(preview.counts.supplement as i64));
        assert_eq!(db_map.get("growth").copied(), Some((preview.counts.weight + preview.counts.height) as i64));

        let exported = export_diary_json(&conn).unwrap();
        let exported_value: Value = serde_json::from_str(&exported).unwrap();
        let original_value: Value = serde_json::from_str(&text).unwrap();
        let mut exported_entries = exported_value["entries"].as_array().unwrap().clone();
        let mut original_entries = original_value["entries"].as_array().unwrap().clone();
        exported_entries.sort_by_key(|entry| entry["id"].as_str().unwrap().to_string());
        original_entries.sort_by_key(|entry| entry["id"].as_str().unwrap().to_string());
        assert_eq!(exported_entries.len(), preview.total_entries);
        assert_eq!(exported_value["baby"], original_value["baby"]);
        assert_eq!(exported_entries, original_entries, "every exported entry must match the source semantics");
        println!("real_diary: re-export entries={} EXACT match including id/at/createdAt/breastMl/formulaMl/nurseMin/side/note/grams/mm", exported_entries.len());

        let preview2 = preview_import_text(&exported, &conn).unwrap();
        assert_eq!(preview2.duplicate_entries, preview.total_entries);
        assert_eq!(preview2.new_entries, 0);
        let again = import_diary_text(&exported, &mut conn, "merge").unwrap();
        assert_eq!(again.imported, 0);
        assert_eq!(again.skipped, preview.total_entries);
        assert_eq!(again.total_records, preview.total_entries);
        println!("real_diary: second merge skipped all {} entries (no duplicates)", again.skipped);
    }

    #[test]
    fn init_db_backfills_structured_nurse_fields_from_v2_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v2-nursing.db");
        db::init_db(&path).unwrap();
        {
            let conn = db::connect(&path).unwrap();
            db::create_baby(&conn, "小满", "2026-11-02", "girl").unwrap();
            // Simulate the v1.3.3 schema: only extra_json.diary has the nursing values.
            conn.execute_batch("ALTER TABLE care_records DROP COLUMN nurse_min; ALTER TABLE care_records DROP COLUMN side;").unwrap();
            let extra = r#"{"diary":{"kind":"feed","nurseMin":7,"side":"left","amountMl":0,"breastMl":0,"formulaMl":0,"originalNote":"亲喂","displayNote":"亲喂 7 分钟 · 左侧"}}"#;
            conn.execute(
                "INSERT INTO care_records (baby_id, kind, recorded_at, amount_ml, note, source, extra_json, created_at, updated_at) VALUES (1, 'feeding', '2026-12-20T10:00:00', 0, ?1, 'manual', ?2, '2026-12-20T10:00:00', '2026-12-20T10:00:00')",
                rusqlite::params!["亲喂 7 分钟 · 左侧", extra],
            ).unwrap();
        }
        db::init_db(&path).unwrap();
        let conn = db::connect(&path).unwrap();
        let row: (f64, Option<String>, String) = conn
            .query_row("SELECT nurse_min, side, note FROM care_records ORDER BY id LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        assert_eq!(row.0, 7.0);
        assert_eq!(row.1.as_deref(), Some("left"));
        assert_eq!(row.2, "亲喂", "appended nurse text removed after moving it to structured fields");
    }
}
