use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, Weekday};
use rand::Rng;
use rusqlite::{params, Connection};

use super::parser::{self, ParsedCommand, RecordDraft};
use crate::db::{self, AppError, AppResult};
use crate::models::*;

/// A short-lived, one-time binding code held in memory by the desktop app.
#[derive(Debug, Clone)]
pub struct PendingBind {
    pub code: String,
    pub expires_at: DateTime<Local>,
}

pub type PendingBindState = Arc<StdMutex<Option<PendingBind>>>;

pub struct ChatContext<'a> {
    /// "onebot" or "official" — keeps bindings and logs of both channels apart.
    pub provider: &'a str,
    pub chat_type: &'a str,
    pub group_id: i64,
    pub user_id: i64,
    pub display_name: &'a str,
}

impl ChatContext<'_> {
    pub fn peer_label(&self) -> String {
        let name = if self.display_name.trim().is_empty() { "QQ 用户" } else { self.display_name.trim() };
        if self.provider == "official" {
            if self.chat_type == "group" {
                format!("QQ 官方群聊 · {name}")
            } else {
                format!("QQ 官方私聊 · {name}")
            }
        } else if self.chat_type == "group" {
            if self.display_name.trim().is_empty() {
                format!("群 {} · QQ {}", self.group_id, self.user_id)
            } else {
                format!("群 {} · {}", self.group_id, self.display_name)
            }
        } else if self.display_name.trim().is_empty() {
            format!("QQ {}", self.user_id)
        } else {
            format!("QQ {} · {}", self.user_id, self.display_name)
        }
    }
}

// ---------------------------------------------------------------------------
// Binding code helpers
// ---------------------------------------------------------------------------

pub fn pending_code_info(state: &PendingBindState) -> Option<PendingCodeInfo> {
    let mut guard = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(pending) = guard.as_ref() else { return None };
    let remaining = (pending.expires_at - Local::now()).num_seconds();
    if remaining <= 0 {
        *guard = None;
        return None;
    }
    Some(PendingCodeInfo {
        code: pending.code.clone(),
        expires_at: pending.expires_at.to_rfc3339(),
        expires_in_seconds: remaining,
    })
}

pub fn generate_bind_code(state: &PendingBindState) -> PendingCodeInfo {
    let code = rand::thread_rng().gen_range(100_000..=999_999).to_string();
    let expires_at = Local::now() + Duration::minutes(5);
    {
        let mut guard = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(PendingBind {
            code: code.clone(),
            expires_at,
        });
    }
    pending_code_info(state).unwrap_or(PendingCodeInfo {
        code,
        expires_at: expires_at.to_rfc3339(),
        expires_in_seconds: 300,
    })
}

// ---------------------------------------------------------------------------
// Message entry point
// ---------------------------------------------------------------------------

/// Handle one inbound text message and return the text that should be sent
/// back through QQ. Never panics on user input or database errors.
pub fn respond(
    db_path: &Path,
    pending: &PendingBindState,
    chat: &ChatContext<'_>,
    text: &str,
) -> String {
    respond_internal(db_path, pending, chat, text, false).0
}

/// QQ 官方机器人用：文字回复之外，同时取出当前页可直传的体检附件。
/// 仅对已绑定且确实解析为体检查询的消息返回附件，避免任何未绑定聊天读到文件。
pub fn respond_with_attachments(
    db_path: &Path,
    pending: &PendingBindState,
    chat: &ChatContext<'_>,
    text: &str,
) -> (String, Vec<QqCheckupAttachment>) {
    respond_internal(db_path, pending, chat, text, true)
}

fn respond_internal(
    db_path: &Path,
    pending: &PendingBindState,
    chat: &ChatContext<'_>,
    text: &str,
    deliver_checkup_attachments: bool,
) -> (String, Vec<QqCheckupAttachment>) {
    let reply = (|| -> String {
    let now = Local::now();
    let today = now.date_naive();
    let command = parser::parse_command(text, today);

    let conn = match db::connect(db_path) {
        Ok(conn) => conn,
        Err(err) => return format!("数据库暂时不可用，请稍后再试。（{err}）"),
    };
    let existing = match db::find_binding(&conn, chat.provider, chat.chat_type, chat.group_id, chat.user_id) {
        Ok(binding) => binding,
        Err(err) => return format!("读取绑定信息失败，请稍后再试。（{err}）"),
    };

    match command {
        ParsedCommand::Bind(code) => handle_bind(&conn, pending, chat, &code, existing.as_ref(), now),
        ParsedCommand::Help => help_text(existing.is_some()),
        ParsedCommand::Unbind => match existing {
            Some(binding) => match db::remove_binding_for_chat(&conn, chat.provider, chat.chat_type, chat.group_id, chat.user_id) {
                Ok(_) => format!(
                    "已解除这个 QQ 与「{}」的绑定。之后将无法再查看或记录数据；需要时可在电脑端重新生成绑定码。",
                    binding.baby_name
                ),
                Err(err) => format!("解绑失败，请稍后再试。（{err}）"),
            },
            None => "这个 QQ 还没有绑定宝宝档案，不需要解绑哦。".to_string(),
        },
        other => {
            let Some(binding) = existing else {
                return unbound_prompt(chat.chat_type);
            };
            let _ = db::touch_binding(&conn, binding.id, chat.display_name);
            let baby = match db::require_baby(&conn) {
                Ok(baby) => baby,
                Err(err) => return format!("读取宝宝档案失败，请稍后再试。（{err}）"),
            };
            match other {
                ParsedCommand::Add { drafts } => save_drafts_and_reply(&conn, &baby, &drafts, now),
                ParsedCommand::QueryDate { date } => match format_query_date(&conn, &baby, date, today) {
                    Ok(reply) => reply,
                    Err(err) => format!("查看记录时出了点问题，请稍后再试。（{err}）"),
                },
                ParsedCommand::QueryRange { start, end, label } => {
                    match format_query_range(&conn, &baby, start, end, &label, today) {
                        Ok(reply) => reply,
                        Err(err) => format!("查看记录时出了点问题，请稍后再试。（{err}）"),
                    }
                }
                ParsedCommand::MilkAverage { start, end, label } => {
                    match format_milk_average(&conn, &baby, start, end, &label, today) {
                        Ok(reply) => reply,
                        Err(err) => format!("计算平均吃奶量时出了点问题，请稍后再试。（{err}）"),
                    }
                }
                ParsedCommand::DailyMetric { date, metric } => {
                    match format_daily_metric(&conn, &baby, date, &metric, today) {
                        Ok(reply) => reply,
                        Err(err) => format!("查看这项记录时出了点问题，请稍后再试。（{err}）"),
                    }
                }
                ParsedCommand::EditMedication { date, time, old_name, new_name } => {
                    match format_medication_edit(&conn, &baby, date, time, &old_name, &new_name, today) {
                        Ok(reply) => reply,
                        Err(err) => format!("修改用药记录时出了点问题：{err}"),
                    }
                }
                ParsedCommand::ReminderSet { seconds, label } => {
                    format_reminder_set(&conn, &baby, chat, seconds, &label, now)
                }
                ParsedCommand::ReminderAt { date, hour, minute, label } => {
                    format_reminder_at(&conn, &baby, chat, date, hour, minute, &label, now)
                }
                ParsedCommand::ReminderDaily { hour, minute, label } => {
                    format_reminder_daily(&conn, &baby, chat, hour, minute, &label, now)
                }
                ParsedCommand::ReminderSnooze { seconds } => {
                    format_reminder_snooze(&conn, &baby, chat, seconds, now)
                }
                ParsedCommand::ReminderList => format_reminder_list(&conn, &baby, chat, now),
                ParsedCommand::ReminderCancel { id } => format_reminder_cancel(&conn, &baby, chat, id, now),
                ParsedCommand::Checkups { kind, page } => match format_checkups_reply(&conn, &baby, kind.as_deref(), page, chat.chat_type, deliver_checkup_attachments) {
                    Ok(reply) => reply,
                    Err(err) => format!("查看体检档案时出了点问题，请稍后再试。（{err}）"),
                },
                ParsedCommand::Growth => match format_growth_reply(&conn, &baby, today) {
                    Ok(reply) => reply,
                    Err(err) => format!("查看成长足迹时出了点问题，请稍后再试。（{err}）"),
                },
                ParsedCommand::LastFeed => match format_last_feed(&conn, &baby, now, text) {
                    Ok(reply) => reply,
                    Err(err) => format!("计算上次喂养时间时出了点问题，请稍后再试。（{err}）"),
                },
                ParsedCommand::Age => match format_age_reply(&baby, today) {
                    Ok(reply) => reply,
                    Err(err) => format!("计算宝宝年龄时出了点问题，请稍后再试。（{err}）"),
                },
                ParsedCommand::Unknown => unknown_prompt(),
                ParsedCommand::Help | ParsedCommand::Bind(_) | ParsedCommand::Unbind => unreachable!(),
            }
        }
    }
    })();
    if !deliver_checkup_attachments { return (reply, Vec::new()); }
    let ParsedCommand::Checkups { kind, page } = parser::parse_command(text, Local::now().date_naive()) else {
        return (reply, Vec::new());
    };
    let Ok(conn) = db::connect(db_path) else { return (reply, Vec::new()); };
    if !matches!(db::find_binding(&conn, chat.provider, chat.chat_type, chat.group_id, chat.user_id), Ok(Some(_))) {
        return (reply, Vec::new());
    }
    let Ok(baby) = db::require_baby(&conn) else { return (reply, Vec::new()); };
    let Ok(files) = qq_checkup_unique_files(&conn, baby.id, kind.as_deref()) else { return (reply, Vec::new()); };
    let page_size = qq_checkup_page_size(chat.chat_type);
    let start = page.saturating_sub(1).saturating_mul(page_size);
    let attachments = files.into_iter()
        .filter(|file| file.size_bytes > 0 && file.size_bytes <= QQ_CHECKUP_DIRECT_UPLOAD_MAX_BYTES as i64)
        .skip(start).take(page_size)
        .map(|file| QqCheckupAttachment { sha256: file.sha256, original_name: file.original_name, mime: file.mime, size_bytes: file.size_bytes })
        .collect();
    (reply, attachments)
}

fn handle_bind(
    conn: &Connection,
    pending: &PendingBindState,
    chat: &ChatContext<'_>,
    code: &str,
    existing: Option<&BotBinding>,
    now: DateTime<Local>,
) -> String {
    if let Some(binding) = existing {
        return format!(
            "这个 QQ 已经绑定「{}」啦，直接告诉我宝宝今天的情况就可以。
发送「查看今天」或「帮助」试试看。",
            binding.baby_name
        );
    }
    let baby = match db::require_baby(conn) {
        Ok(baby) => baby,
        Err(_) => {
            return "电脑上还没有创建宝宝档案，请先在「宝宝成长记录」中完成引导，再来绑定 QQ。".to_string()
        }
    };

    let mut guard = pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(current) = guard.as_ref() else {
        return "还没有生成绑定码。
请打开电脑上的「宝宝成长记录」→「QQ 机器人」，点击「生成绑定码」，再发送「绑定 123456」。".to_string();
    };
    if now > current.expires_at {
        *guard = None;
        return "这个绑定码已经过期了，请在电脑端重新生成一个，再发送「绑定 新绑定码」哦。".to_string();
    }
    if current.code != code {
        return "绑定码不正确。请核对电脑上显示的 6 位数字，再发送一次「绑定 123456」；多次输入错误请重新生成。".to_string();
    }

    match db::upsert_binding(
        conn,
        chat.provider,
        chat.chat_type,
        chat.group_id,
        chat.user_id,
        chat.display_name,
        baby.id,
    ) {
        Ok(_) => {
            *guard = None;
            format!(
                "绑定成功！这里是{}的专属成长小助手 🌱

以后可以直接这样对我说：
· 记录 体重8.4kg 身高68cm
· 今天奶量480ml 大便2次 小便6次
· 奶粉 50 12:00 / 亲喂 15min 左侧
· 吃药 维生素D3 1滴
· 查看今天 / 查看最近7天 / 成长趋势
· 距离上次喝奶多久了 / 今日奶量
· 30分钟后提醒我温奶

发送「帮助」可以随时再看一遍用法。",
                baby.name
            )
        }
        Err(err) => format!("绑定没有成功，请稍后再试。（{err}）"),
    }
}

fn unbound_prompt(chat_type: &str) -> String {
    let group_hint = if chat_type == "group" {
        "\n\n群聊需要单独绑定：即使私聊已经绑定过，也要在这个群里 @机器人 再发送一次绑定码。"
    } else {
        ""
    };
    format!(
        "这个 QQ 还没有绑定宝宝档案。{group_hint}\n\n请打开电脑上的「宝宝成长记录」→「QQ 机器人」→ 点击「生成绑定码」，然后在这里发送：\n绑定 123456\n\n绑定成功后，就可以在 QQ 里记录和查看宝宝的日常啦。私聊和每个群要分别绑定。"
    )
}

fn help_text(bound: bool) -> String {
    let body = "👶 宝宝成长记录 · QQ 小助手

【记录】直接说一句话就行：
· 记录 体重8.4kg 身高68cm
· 今天奶量480ml 大便2次 小便6次
· 奶粉 50 12:00（50 ml，记在 12:00）
· 亲喂 15min 左侧（亲喂时长 + 左侧/右侧/双侧）
· 吃药 维生素D3 1滴
· 昨天 8:30 奶量180ml
· 大便 1，量多 黄色，微量奶瓣（后面的描述会存成备注）

【查看】
· 查看今天 / 查看昨天 / 查看12月19日
· 查看最近7天 / 查看最近30天 / 本月汇总
· 今日奶量（今日喂养汇总）
· 平均奶量（默认近7天已完成日，不含今天）/ 本月平均奶量（截至昨天）
· 直接问：大便几次了 / 小便几次了 / 吃过什么药了 / 今天奶量多少
· 宝宝多大了 / 出生多少天了
· 成长趋势
· 查看检查报告 / 查看病历 / 查看体检档案（QQ 官方机器人逐页发附件）

【时间提醒】
· 距离上次喝奶多久了
· 吃饭多久了（按最近一组喂养记录计算，30 分钟内分开喂的会合并）
· 上次喂奶是什么时候

【更正输入】
· 修改 12月20日 20:39 硫酸亚铁 更改为甘氨酸亚铁

【定时提醒】
· 30分钟后提醒我温奶 / 1小时后提醒我吃药
· 明天早上8点提醒我吃药 / 今晚8点提醒我温奶
· 每天20:00提醒我吃维生素D3（每天重复）
· 我的提醒 / 取消提醒 3 / 推迟10分钟

【其他】
· 解绑：解除当前 QQ 的绑定
· 帮助：再次查看这份说明

小提示：奶量用 ml，亲喂时长用 min（左侧/右侧/双侧），体重用 kg，身高用 cm；带“记录”两个字时一定会按记录处理。没认出的说法可以换个方式，或在句首加「记录」/「查看」。";
    if bound {
        body.to_string()
    } else {
        format!("{}

使用前请先完成绑定：在电脑端「QQ 机器人」生成 6 位绑定码，然后发送「绑定 123456」。", body)
    }
}

fn unknown_prompt() -> String {
    "这句我暂时没认出 😅 没听懂的句子不会被乱记。

可以试试这样说：
· 问上次喂养：「距离上次喝奶多久了」「吃饭多久了」
· 问宝宝年龄：「出生多少天了」「宝宝多大了」
· 看今天：「今日奶量」「查看今天」
· 算日均：「平均奶量」「本月平均奶量」
· 设提醒：「30分钟后提醒我温奶」「1小时后提醒我吃药」；发「我的提醒」查看
· 记一笔：句首加「记录」，如「记录 奶量120ml 大便1次」
· 记亲喂：「亲喂 15min 左侧」；记奶粉可带时间：「奶粉 50 12:00」
· 看体检：「查看检查报告」「查看病历」
· 更多说法：「帮助」

如果还是没反应，换一个上面的说法试试。".to_string()
}

// ---------------------------------------------------------------------------
// Recording
// ---------------------------------------------------------------------------

fn save_drafts_and_reply(conn: &Connection, baby: &Baby, drafts: &[RecordDraft], now: DateTime<Local>) -> String {
    let today = now.date_naive();
    let mut inputs = Vec::with_capacity(drafts.len());
    for draft in drafts {
        let time = draft.time.unwrap_or_else(|| {
            if draft.date == today {
                now.time()
            } else {
                NaiveTime::from_hms_opt(12, 0, 0).unwrap()
            }
        });
        let recorded_at = NaiveDateTime::new(draft.date, time)
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string();
        inputs.push(RecordInput {
            id: None,
            kind: draft.kind.clone(),
            recorded_at,
            weight_kg: draft.weight_kg,
            height_cm: draft.height_cm,
            amount_ml: draft.amount_ml,
            nurse_min: draft.nurse_min,
            side: draft.side.clone(),
            pee_count: draft.pee_count,
            poop_count: draft.poop_count,
            med_name: draft.med_name.clone(),
            dose: draft.dose.clone(),
            note: draft.note.clone(),
        });
    }

    let saved: AppResult<Vec<RecordItem>> = (|| {
        let tx = conn.unchecked_transaction()?;
        let mut saved = Vec::with_capacity(inputs.len());
        for input in &inputs {
            saved.push(db::save_record_for_baby(&tx, baby, input, "qq")?);
        }
        tx.commit()?;
        Ok(saved)
    })();

    let saved = match saved {
        Ok(items) => items,
        Err(err) => {
            return format!("这笔记录没有保存：{err}
可以检查一下数字后再说一次～");
        }
    };

    let date = drafts.first().map(|d| d.date).unwrap_or(today);
    let date_key = date.format("%Y-%m-%d").to_string();
    let label = day_label(date, today);
    let mut reply = format!("已为{}记下 {} 条记录 ✓
", baby.name, saved.len());
    for item in &saved {
        reply.push_str(&format!("· {}\n", describe_record(item)));
    }

    if let Ok(data) = db::get_day_data(conn, &date_key) {
        let s = &data.summary;
        reply.push_str(&format!(
            "
{}累计：奶量 {} ml · 小便 {} 次 · 大便 {} 次 · 用药 {} 次
",
            label,
            fmt_num(s.milk_ml, 1),
            s.pee_count,
            s.poop_count,
            s.medication_count
        ));
    }
    if date == today {
        reply.push_str("发送「查看今天」可以查看全部记录。");
    } else {
        reply.push_str(&format!("发送「查看 {}月{}日」可以查看当天汇总。", date.month(), date.day()));
    }
    reply
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

pub fn fmt_num(value: f64, decimals: usize) -> String {
    let mut text = format!("{:.*}", decimals, value);
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" {
        text = "0".to_string();
    }
    text
}

fn fmt_signed(value: f64, decimals: usize) -> String {
    let rounded = (value * 10_f64.powi(decimals as i32)).round();
    if rounded == 0.0 {
        return "持平".to_string();
    }
    let abs_text = fmt_num(value.abs(), decimals);
    if value > 0.0 {
        format!("+{abs_text}")
    } else {
        format!("-{abs_text}")
    }
}

fn day_label(date: NaiveDate, today: NaiveDate) -> String {
    if date == today {
        "今天".to_string()
    } else if date == today - Duration::days(1) {
        "昨天".to_string()
    } else if date == today - Duration::days(2) {
        "前天".to_string()
    } else if date.year() == today.year() {
        format!("{}月{}日", date.month(), date.day())
    } else {
        format!("{}年{}月{}日", date.year(), date.month(), date.day())
    }
}

fn full_date(date: NaiveDate, today: NaiveDate) -> String {
    let weekday = match date.weekday() {
        Weekday::Mon => "星期一",
        Weekday::Tue => "星期二",
        Weekday::Wed => "星期三",
        Weekday::Thu => "星期四",
        Weekday::Fri => "星期五",
        Weekday::Sat => "星期六",
        Weekday::Sun => "星期日",
    };
    if date.year() == today.year() {
        format!("{}月{}日 {weekday}", date.month(), date.day())
    } else {
        format!("{}年{}月{}日 {weekday}", date.year(), date.month(), date.day())
    }
}

fn short_md(date: NaiveDate) -> String {
    format!("{}月{}日", date.month(), date.day())
}

fn side_label_zh(side: Option<&str>) -> &'static str {
    match side {
        Some("left") => " · 左侧",
        Some("right") => " · 右侧",
        Some("both") => " · 双侧",
        _ => "",
    }
}

pub fn describe_record(record: &RecordItem) -> String {
    match record.kind.as_str() {
        "growth" => {
            let mut parts = Vec::new();
            if let Some(weight) = record.weight_kg {
                parts.push(format!("体重 {} kg", fmt_num(weight, 2)));
            }
            if let Some(height) = record.height_cm {
                parts.push(format!("身高 {} cm", fmt_num(height, 1)));
            }
            parts.join(" · ")
        }
        "feeding" => {
            let amount = record.amount_ml.unwrap_or(0.0);
            let nurse = record.nurse_min.unwrap_or(0.0);
            let mut parts: Vec<String> = Vec::new();
            if amount > 0.0 {
                parts.push(format!("奶量 {} ml", fmt_num(amount, 1)));
            }
            if nurse > 0.0 {
                parts.push(format!("亲喂 {} min{}", fmt_num(nurse, 1), side_label_zh(record.side.as_deref())));
            }
            if parts.is_empty() {
                // Legacy/fallback record without measures: keep a readable label.
                if record.note.trim().is_empty() { "亲喂".to_string() } else { record.note.trim().to_string() }
            } else {
                parts.join(" · ")
            }
        }
        "diaper" => {
            let mut parts = Vec::new();
            let pee = record.pee_count.unwrap_or(0);
            let poop = record.poop_count.unwrap_or(0);
            if pee > 0 {
                parts.push(format!("小便 {pee} 次"));
            }
            if poop > 0 {
                parts.push(format!("大便 {poop} 次"));
            }
            if parts.is_empty() {
                "大小便 0 次".to_string()
            } else {
                parts.join(" · ")
            }
        }
        "medication" => {
            let name = record.med_name.as_deref().unwrap_or("用药").to_string();
            match record.dose.as_deref().filter(|dose| !dose.trim().is_empty()) {
                Some(dose) => format!("{name} {dose}"),
                None => name,
            }
        }
        _ => record.kind.clone(),
    }
}

fn record_date(record: &RecordItem) -> &str {
    record.recorded_at.get(0..10).unwrap_or("")
}

fn record_time(record: &RecordItem) -> &str {
    record.recorded_at.get(11..16).unwrap_or("--:--")
}

fn latest_growth_line(conn: &Connection, max_date: Option<NaiveDate>) -> AppResult<String> {
    let records = db::get_growth_records(conn)?;
    let max_key = max_date.map(|d| d.format("%Y-%m-%d").to_string());
    let filtered: Vec<&RecordItem> = records
        .iter()
        .filter(|record| match &max_key {
            Some(key) => record_date(record) <= key.as_str(),
            None => true,
        })
        .collect();
    let Some(last) = filtered.last() else {
        return Ok("📏 生长记录：还没有，说「记录 体重8.4kg 身高68cm」就能记下。".to_string());
    };
    let latest_weight = filtered.iter().rev().find(|r| r.weight_kg.is_some());
    let latest_height = filtered.iter().rev().find(|r| r.height_cm.is_some());
    let mut parts = Vec::new();
    if let Some(record) = latest_weight {
        parts.push(format!("体重 {} kg", fmt_num(record.weight_kg.unwrap(), 2)));
    }
    if let Some(record) = latest_height {
        parts.push(format!("身高 {} cm", fmt_num(record.height_cm.unwrap(), 1)));
    }
    if parts.is_empty() {
        return Ok("📏 生长记录：还没有，说「记录 体重8.4kg 身高68cm」就能记下。".to_string());
    }
    let date = record_date(last);
    Ok(format!("📏 最新生长：{}（截至 {}）", parts.join(" · "), date))
}

// ---------------------------------------------------------------------------
// Query replies
// ---------------------------------------------------------------------------

fn format_query_date(conn: &Connection, baby: &Baby, date: NaiveDate, today: NaiveDate) -> AppResult<String> {
    let key = date.format("%Y-%m-%d").to_string();
    let data = db::get_day_data(conn, &key)?;
    let s = &data.summary;
    let mut out = format!("{} · {} 的记录\n", baby.name, full_date(date, today));

    if data.records.is_empty() {
        out.push_str("这一天还没有记录哦。\n\n可以这样告诉我：\n「今天奶量 180ml 大便 1 次」\n「体重 8.4kg 身高 68cm」\n\n");
    } else {
        let medications: Vec<&RecordItem> = data.records.iter().filter(|r| r.kind == "medication").collect();
        out.push_str(&format!("🍼 奶量：{} ml（{} 次）\n", fmt_num(s.milk_ml, 1), s.feeding_count));
        let nursing_records: Vec<&RecordItem> = data.records.iter().filter(|r| r.kind == "feeding" && r.nurse_min.unwrap_or(0.0) > 0.0).collect();
        if !nursing_records.is_empty() {
            let minutes: f64 = nursing_records.iter().map(|r| r.nurse_min.unwrap_or(0.0)).sum();
            out.push_str(&format!("🤱 亲喂：{} min（{} 次）\n", fmt_num(minutes, 1), nursing_records.len()));
        }
        out.push_str(&format!("💧 小便：{} 次 · 💩 大便：{} 次\n", s.pee_count, s.poop_count));
        if medications.is_empty() {
            out.push_str("💊 用药：暂无\n");
        } else {
            let mut names: Vec<String> = Vec::new();
            for record in &medications {
                let text = describe_record(record);
                if !names.contains(&text) {
                    names.push(text);
                }
            }
            out.push_str(&format!("💊 用药：{} 次（{}）\n", s.medication_count, names.join("、")));
        }
        out.push_str("\n—— 记录明细 ——\n");
        // Show up to 20 most recent entries, oldest first for a natural reading order.
        for record in data.records.iter().take(20).rev() {
            out.push_str(&format!("{}  {}\n", record_time(record), describe_record(record)));
            if !record.note.trim().is_empty() {
                out.push_str(&format!("       备注：{}\n", record.note.trim()));
            }
        }
        if data.records.len() > 20 {
            out.push_str(&format!("（还有 {} 条较早的记录未显示）\n", data.records.len() - 20));
        }
        out.push('\n');
    }
    out.push_str(&latest_growth_line(conn, Some(date))?);
    Ok(out)
}

fn format_query_range(
    conn: &Connection,
    baby: &Baby,
    start: NaiveDate,
    end: NaiveDate,
    label: &str,
    today: NaiveDate,
) -> AppResult<String> {
    let today_key = today.format("%Y-%m-%d").to_string();
    let start_key = start.format("%Y-%m-%d").to_string();
    let end_key = end.format("%Y-%m-%d").to_string();
    let series = db::get_daily_series(conn, &start_key, &end_key)?;
    let mut out = format!("{} · {}（{} 至 {}）\n", baby.name, label, short_md(start), short_md(end));
    let active: Vec<&DailyPoint> = series
        .iter()
        .filter(|p| p.milk_ml > 0.0 || p.pee_count > 0 || p.poop_count > 0 || p.medication_count > 0)
        .collect();

    if active.is_empty() {
        out.push_str("这段时间还没有记录哦。\n");
    } else {
        let total_milk: f64 = series.iter().map(|p| p.milk_ml).sum();
        let feed_count: i64 = series.iter().map(|p| p.feeding_count).sum();
        let pee: i64 = series.iter().map(|p| p.pee_count).sum();
        let poop: i64 = series.iter().map(|p| p.poop_count).sum();
        let meds: i64 = series.iter().map(|p| p.medication_count).sum();
        // A range that reaches today contains an incomplete day. Keep today in
        // the totals/details, but do not let its partial intake lower the daily
        // average. Average only over the completed days in the range.
        let range_has_today = end >= today;
        let completed: Vec<&DailyPoint> = series.iter().filter(|p| !range_has_today || p.date.as_str() < today_key.as_str()).collect();
        let average_days = completed.len() as f64;
        let average_total: f64 = completed.iter().map(|p| p.milk_ml).sum();
        if average_days > 0.0 {
            out.push_str(&format!(
                "🍼 奶量合计：{} ml（{} 次），日均 {} ml/天{}\n",
                fmt_num(total_milk, 1),
                feed_count,
                fmt_num(average_total / average_days, 0),
                if range_has_today { format!("（不含今天，按已过 {} 天算）", completed.len()) } else { String::new() }
            ));
        } else {
            out.push_str(&format!("🍼 奶量合计：{} ml（{} 次）\n", fmt_num(total_milk, 1), feed_count));
            out.push_str("（今天还没过完，暂时没有已过的完整日可算日均。）\n");
        }
        out.push_str(&format!("💧 小便合计：{pee} 次 · 💩 大便合计：{poop} 次 · 💊 用药：{meds} 次\n"));
        out.push_str("\n—— 每日明细 ——\n");
        for point in active.iter().rev().take(14) {
            let date = NaiveDate::parse_from_str(&point.date, "%Y-%m-%d").unwrap_or(end);
            out.push_str(&format!(
                "{}  奶{}ml · 尿{} · 便{} · 药{}\n",
                short_md(date),
                fmt_num(point.milk_ml, 1),
                point.pee_count,
                point.poop_count,
                point.medication_count
            ));
        }
        if active.len() > 14 {
            out.push_str(&format!("（另有 {} 天有记录，未逐日列出）\n", active.len() - 14));
        }
        out.push('\n');
    }
    out.push_str(&latest_growth_line(conn, Some(end))?);
    Ok(out)
}

/// (total ml, number of feedings with ml > 0, nursing count, nursing minutes)
fn feeding_milk_stats(conn: &Connection, start: NaiveDate, end: NaiveDate) -> AppResult<(f64, usize, usize, f64)> {
    let start_key = start.format("%Y-%m-%d").to_string();
    let end_key = end.format("%Y-%m-%d").to_string();
    let records = db::list_records(conn, Some("feeding"), Some(&start_key), Some(&end_key), None)?;
    let mut total_ml = 0.0_f64;
    let mut milk_count = 0_usize;
    let mut nursing_count = 0_usize;
    let mut nursing_minutes = 0.0_f64;
    for record in &records {
        let amount = record.amount_ml.unwrap_or(0.0);
        if amount > 0.0 {
            total_ml += amount;
            milk_count += 1;
        }
        let nurse = record.nurse_min.unwrap_or(0.0);
        if nurse > 0.0 {
            nursing_count += 1;
            nursing_minutes += nurse;
        }
    }
    Ok((total_ml, milk_count, nursing_count, nursing_minutes))
}

/// Daily average milk amount across the requested date window. Volumes only
/// include feedings with an ml amount; nursing duration is reported separately.
fn format_milk_average(
    conn: &Connection,
    baby: &Baby,
    start: NaiveDate,
    end: NaiveDate,
    label: &str,
    today: NaiveDate,
) -> AppResult<String> {
    // Daily averages only use complete days. Today is still being recorded, so
    // exclude it: shift a rolling 近N天 window back by one day, and stop 本月 at yesterday.
    let mut start = start;
    let mut end = end;
    let excl_today = end >= today;
    if excl_today {
        if label.starts_with("近") { start = start - Duration::days(1); }
        end = today - Duration::days(1);
        if start > end {
            return Ok(format!("{} · {}\n📊 日均奶量\n今天还没结束，今天不纳入日均奶量。\n想看日均，可以问「昨天平均奶量」「最近7天平均奶量」或「本月平均奶量」。", baby.name, short_md(today)));
        }
    }
    let (total_ml, milk_count, nursing_count, nursing_minutes) = feeding_milk_stats(conn, start, end)?;
    let start_key = start.format("%Y-%m-%d").to_string();
    let end_key = end.format("%Y-%m-%d").to_string();
    let series = db::get_daily_series(conn, &start_key, &end_key)?;
    let days = (end - start).num_days().max(0) + 1;
    let milk_days = series.iter().filter(|point| point.milk_ml > 0.0).count();
    let period = if start == end {
        full_date(start, today)
    } else if label.is_empty() {
        format!("{} 至 {}（{days} 天）", short_md(start), short_md(end))
    } else {
        format!("{}（{} 至 {}，共 {days} 天）", label, short_md(start), short_md(end))
    };
    let mut out = format!("{} · {}\n📊 日均奶量\n", baby.name, period);
    if milk_count == 0 {
        out.push_str("这段时间还没有带 ml 奶量的喂养记录，暂时算不出日均奶量。\n亲喂时长没有 ml，不会按 0 ml 计入。可以这样记：「奶粉120ml」或「奶量 90ml」。\n");
        if start == end { out.push_str("\n想看多日平均，可以说「最近7天平均奶量」或「本月平均奶量」。"); }
        if excl_today { out.push_str("\n（不含今天：今天还没过完，未完成的一天不参与日均。）\n"); }
        return Ok(out);
    }
    let average_daily = total_ml / days as f64;
    out.push_str(&format!("🍼 日均奶量：{} ml/天\n", fmt_num(average_daily, 1)));
    out.push_str(&format!(
        "{}奶量合计 {} ml ÷ {days} 天；有奶量的喂养 {} 次，其中有记录的有 {} 天。\n",
        if days == 1 { "当日" } else { "区间" },
        fmt_num(total_ml, 1),
        milk_count,
        milk_days
    ));
    if nursing_count > 0 {
        out.push_str(&format!(
            "另有 {} 次亲喂（共 {} min）没有记录 ml，未计入奶量统计。\n",
            nursing_count, fmt_num(nursing_minutes, 1)
        ));
    }
    if start == end {
        out.push_str("\n想看多日平均，可以说「最近7天平均奶量」或「本月平均奶量」。");
    }
    if excl_today { out.push_str("\n（不含今天：今天还没过完，未完成的一天不参与日均。）\n"); }
    Ok(out)
}


/// Short, focused answers for single-metric questions so「大便几次了」does not
/// dump the whole-day report. Date is interpreted by the parser just like a
/// normal QueryDate (今天/昨天/具体日期).
fn format_daily_metric(
    conn: &Connection,
    baby: &Baby,
    date: NaiveDate,
    metric: &str,
    today: NaiveDate,
) -> AppResult<String> {
    let key = date.format("%Y-%m-%d").to_string();
    let date_label = full_date(date, today);
    if metric == "weight" || metric == "height" || metric == "body" {
        let records = db::get_growth_records(conn)?;
        let latest_weight = records.iter().rev().find(|r| record_date(r) <= key.as_str() && r.weight_kg.is_some());
        let latest_height = records.iter().rev().find(|r| record_date(r) <= key.as_str() && r.height_cm.is_some());
        let mut parts: Vec<String> = Vec::new();
        if metric != "height" {
            if let Some(record) = latest_weight {
                parts.push(format!("体重 {} kg（{}）", fmt_num(record.weight_kg.unwrap(), 2), record_date(record)));
            }
        }
        if metric != "weight" {
            if let Some(record) = latest_height {
                parts.push(format!("身高 {} cm（{}）", fmt_num(record.height_cm.unwrap(), 1), record_date(record)));
            }
        }
        if parts.is_empty() {
            let what = if metric == "weight" { "体重" } else if metric == "height" { "身高" } else { "身高体重" };
            return Ok(format!("还没有{what}记录。可以这样说：「记录 体重8.4kg 身高68cm」。"));
        }
        return Ok(format!("📏 {} · 最新{}：{}", baby.name, if metric == "body" { "生长" } else { "" }, parts.join(" · ")));
    }

    let data = db::get_day_data(conn, &key)?;
    let s = &data.summary;
    let day = format!("{} · {}", baby.name, date_label);

    let reply = match metric {
        "poop" => {
            if s.poop_count == 0 { format!("💩 {day}：还没有大便记录。") }
            else { format!("💩 {day}：大便 {} 次。", s.poop_count) }
        }
        "pee" => {
            if s.pee_count == 0 { format!("💧 {day}：还没有小便记录。") }
            else { format!("💧 {day}：小便 {} 次。", s.pee_count) }
        }
        "diaper" => format!("💧 {day}：小便 {} 次 · 💩 大便 {} 次。", s.pee_count, s.poop_count),
        "medication" => {
            let meds: Vec<&RecordItem> = data.records.iter().filter(|r| r.kind == "medication").collect();
            if meds.is_empty() {
                format!("💊 {day}：还没有用药记录。")
            } else {
                let mut out = format!("💊 {day}：用药 {} 次\n", s.medication_count);
                for record in meds.iter().rev().take(20) {
                    out.push_str(&format!("· {} {}\n", record_time(record), describe_record(record)));
                }
                out.trim_end().to_string()
            }
        }
        "feeding" => {
            let milk_feed_count = data.records.iter().filter(|r| r.kind == "feeding" && r.amount_ml.unwrap_or(0.0) > 0.0).count();
            let nursing: Vec<&RecordItem> = data.records.iter().filter(|r| r.kind == "feeding" && r.nurse_min.unwrap_or(0.0) > 0.0).collect();
            if s.feeding_count == 0 {
                format!("🍼 {day}：还没有喂奶记录。")
            } else if milk_feed_count == 0 {
                let minutes: f64 = nursing.iter().map(|r| r.nurse_min.unwrap_or(0.0)).sum();
                format!("🍼 {day}：奶量 0 ml（{milk_feed_count} 次有奶量的喂养）；亲喂 {} 次共 {} min。", nursing.len(), fmt_num(minutes, 1))
            } else {
                let mut out = format!("🍼 {day}：奶量 {} ml（{} 次有奶量的喂养）", fmt_num(s.milk_ml, 1), milk_feed_count);
                if !nursing.is_empty() {
                    let minutes: f64 = nursing.iter().map(|r| r.nurse_min.unwrap_or(0.0)).sum();
                    out.push_str(&format!("；另亲喂 {} 次共 {} min", nursing.len(), fmt_num(minutes, 1)));
                }
                out.push('。');
                out
            }
        }
        _ => return Ok(format!("{} · {}：这条指标暂时还不会单独统计。发「查看今天」可以看全天记录。", baby.name, date_label)),
    };
    Ok(reply)
}


/// Rename the medication on a matching existing record, preserving its dose,
/// note, timestamp and source. The parser already canonicalizes both names.
fn format_medication_edit(
    conn: &Connection,
    baby: &Baby,
    date: NaiveDate,
    time: Option<NaiveTime>,
    old_name: &str,
    new_name: &str,
    today: NaiveDate,
) -> AppResult<String> {
    let date_key = date.format("%Y-%m-%d").to_string();
    let records = db::list_records(conn, Some("medication"), Some(&date_key), Some(&date_key), None)?;
    let wanted = old_name.trim().to_lowercase();
    let mut matches: Vec<&RecordItem> = records
        .iter()
        .filter(|record| record.med_name.as_deref().unwrap_or("").trim().to_lowercase() == wanted)
        .filter(|record| time.map(|t| record_time(record) == t.format("%H:%M").to_string()).unwrap_or(true))
        .collect();
    if matches.is_empty() {
        return Ok(format!(
            "没有找到 {} 的「{}」用药记录。可以发「查看{}」核对日期和时间，或发「吃过什么药了」看看当天用药。",
            full_date(date, today), old_name, format!("{}月{}日", date.month(), date.day())
        ));
    }
    if time.is_none() && matches.len() > 1 {
        matches.sort_by(|a, b| a.recorded_at.cmp(&b.recorded_at));
        let times: Vec<String> = matches.iter().map(|r| record_time(r).to_string()).collect();
        return Ok(format!(
            "{} 有 {} 条「{}」记录（{}）。请带上时间再改，例如「修改 {} {} {} 更改为{}」。",
            full_date(date, today), matches.len(), old_name, times.join("、"),
            format!("{}月{}日", date.month(), date.day()), "20:39", old_name, new_name
        ));
    }
    if matches.len() > 1 {
        // Same minute + same old name: treat as duplicates of the same record.
        matches.sort_by(|a, b| a.recorded_at.cmp(&b.recorded_at));
    }
    let mut changed = 0usize;
    let mut last_dose: Option<String> = None;
    for record in matches {
        let input = RecordInput {
            id: Some(record.id),
            kind: record.kind.clone(),
            recorded_at: record.recorded_at.clone(),
            weight_kg: record.weight_kg,
            height_cm: record.height_cm,
            amount_ml: record.amount_ml,
            nurse_min: record.nurse_min,
            side: record.side.clone(),
            pee_count: record.pee_count,
            poop_count: record.poop_count,
            med_name: Some(new_name.to_string()),
            dose: record.dose.clone(),
            note: if record.note.trim().is_empty() { None } else { Some(record.note.clone()) },
        };
        db::save_record_for_baby(conn, baby, &input, "qq")?;
        changed += 1;
        last_dose = record.dose.clone();
    }
    let when = if let Some(time) = time {
        format!("{} {}", full_date(date, today), time.format("%H:%M"))
    } else {
        full_date(date, today)
    };
    let dose_note = last_dose.filter(|d| !d.trim().is_empty()).map(|d| format!("（剂量 {d} 保持不变）")).unwrap_or_default();
    Ok(format!("✅ 已更正 {} 的用药：{} → {}，共 {} 条。{}", when, old_name, new_name, changed, dose_note))
}

fn format_growth_reply(conn: &Connection, baby: &Baby, _today: NaiveDate) -> AppResult<String> {
    let records = db::get_growth_records(conn)?;
    let growth_records: Vec<&RecordItem> = records.iter().filter(|r| r.kind == "growth").collect();
    if growth_records.is_empty() {
        return Ok(format!(
            "{}还没有身高体重记录哦。\n可以这样告诉我：\n「记录 体重8.4kg 身高68cm」",
            baby.name
        ));
    }

    let mut out = format!("{}的成长足迹 🌱\n", baby.name);
    let latest_weight = growth_records.iter().rev().find(|r| r.weight_kg.is_some());
    let prev_weight = latest_weight.and_then(|latest| {
        growth_records
            .iter()
            .rev()
            .filter(|r| r.weight_kg.is_some() && r.id != latest.id)
            .next()
    });
    if let Some(record) = latest_weight {
        let value = record.weight_kg.unwrap();
        let date = short_md(record_date(record).parse::<NaiveDate>().unwrap_or_default());
        let delta = prev_weight.and_then(|p| p.weight_kg).map(|prev| value - prev);
        let delta_text = match delta {
            Some(d) => format!("，较上次 {} kg", fmt_signed(d, 2)),
            None => String::new(),
        };
        out.push_str(&format!("最新体重：{} kg（{date}{delta_text}）\n", fmt_num(value, 2)));
    }
    let latest_height = growth_records.iter().rev().find(|r| r.height_cm.is_some());
    let prev_height = latest_height.and_then(|latest| {
        growth_records
            .iter()
            .rev()
            .filter(|r| r.height_cm.is_some() && r.id != latest.id)
            .next()
    });
    if let Some(record) = latest_height {
        let value = record.height_cm.unwrap();
        let date = short_md(record_date(record).parse::<NaiveDate>().unwrap_or_default());
        let delta = prev_height.and_then(|p| p.height_cm).map(|prev| value - prev);
        let delta_text = match delta {
            Some(d) => format!("，较上次 {} cm", fmt_signed(d, 1)),
            None => String::new(),
        };
        out.push_str(&format!("最新身高：{} cm（{date}{delta_text}）\n", fmt_num(value, 1)));
    }
    out.push_str("\n最近测量：\n");
    for record in growth_records.iter().rev().take(6) {
        let date = short_md(record_date(record).parse::<NaiveDate>().unwrap_or_default());
        out.push_str(&format!("· {date}  {}\n", describe_record(record)));
    }
    Ok(out.trim_end().to_string())
}
fn parse_local_recorded_at(value: &str) -> Option<NaiveDateTime> {
    let value = value.trim();
    NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S"))
        .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M"))
        .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S"))
        .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M"))
        .ok()
}

fn format_elapsed_human(elapsed: Duration) -> String {
    let minutes = elapsed.num_seconds().max(0) / 60;
    if minutes < 1 {
        return "不到 1 分钟".to_string();
    }
    let days = minutes / (24 * 60);
    let hours = (minutes % (24 * 60)) / 60;
    let mins = minutes % 60;
    let mut parts: Vec<String> = Vec::new();
    if days > 0 {
        parts.push(format!("{days} 天"));
    }
    if hours > 0 {
        parts.push(format!("{hours} 小时"));
    }
    if mins > 0 {
        parts.push(format!("{mins} 分钟"));
    }
    parts.join(" ")
}

/// Reply to 「出生多少天了」「宝宝多大了」「几个月了」 with calendar age.
/// Days are the date difference; days+1 is the inclusive “出生第几天” convention
/// used by the dashboard heading.
fn format_age_reply(baby: &Baby, today: NaiveDate) -> AppResult<String> {
    let birth = NaiveDate::parse_from_str(&baby.birthday, "%Y-%m-%d")
        .map_err(|_| AppError::Internal("宝宝生日格式不正确。".into()))?;
    if today < birth {
        return Err(AppError::Internal("宝宝生日晚于今天。".into()));
    }
    let days = today.signed_duration_since(birth).num_days();
    let birth_text = format!("{} 年 {} 月 {} 日", birth.year(), birth.month(), birth.day());
    if days == 0 {
        return Ok(format!("👶 {} 出生于 {birth_text}。\n今天就是出生第 1 天，刚刚来到这个世界 🌱", baby.name));
    }
    let mut months_total: u32 = 0;
    while birth
        .checked_add_months(chrono::Months::new(months_total + 1))
        .is_some_and(|anchor| anchor <= today)
    {
        months_total += 1;
    }
    let anchor = birth.checked_add_months(chrono::Months::new(months_total)).unwrap_or(birth);
    let extra_days = today.signed_duration_since(anchor).num_days();
    let years = months_total / 12;
    let months = months_total % 12;
    let age_text = if years > 0 {
        if months > 0 { format!("{years} 岁 {months} 个月") } else { format!("{years} 岁") }
    } else if months > 0 {
        if extra_days > 0 { format!("{months} 个月 {extra_days} 天") } else { format!("{months} 个月") }
    } else {
        format!("{days} 天")
    };
    let weeks = days / 7;
    let week_days = days % 7;
    let weeks_text = if weeks > 0 {
        if week_days > 0 { format!("{weeks} 周 {week_days} 天") } else { format!("{weeks} 周") }
    } else {
        format!("{week_days} 天")
    };
    Ok(format!(
        "👶 {} 已经出生 {days} 天了（出生于 {birth_text}）。\n按日历算：{age_text}，约 {weeks_text}。\n按“含出生当天”的习惯，今天是出生第 {} 天。",
        baby.name,
        days + 1
    ))
}

/// Reply to 「距离上次喝奶多久了」「吃饭多久了」「上次喂奶是什么时候」.
/// “吃饭” has no separate food log in this app, so it intentionally uses the
/// most recent feeding record and says so in the reply.
fn recent_feeding_session(records: &[RecordItem]) -> Vec<&RecordItem> {
    let Some(latest) = records.first() else { return Vec::new(); };
    let Some(latest_time) = parse_local_recorded_at(&latest.recorded_at) else { return vec![latest]; };
    let mut session = vec![latest];
    let mut previous_time = latest_time;
    for older in &records[1..] {
        let Some(older_time) = parse_local_recorded_at(&older.recorded_at) else { break; };
        let gap = previous_time.signed_duration_since(older_time);
        let span = latest_time.signed_duration_since(older_time);
        // Adjacent small feeds within 30 minutes are one feeding; cap the whole
        // session at 60 minutes so an all-day grazing pattern cannot chain forever.
        if gap < Duration::zero() || gap > Duration::minutes(30) || span > Duration::minutes(60) { break; }
        session.push(older);
        previous_time = older_time;
    }
    session
}

fn describe_feeding_session(session: &[&RecordItem]) -> String {
    let amount: f64 = session.iter().filter_map(|record| record.amount_ml).filter(|value| *value > 0.0).sum();
    let nurse: f64 = session.iter().filter_map(|record| record.nurse_min).filter(|value| *value > 0.0).sum();
    let mut parts: Vec<String> = Vec::new();
    if amount > 0.0 { parts.push(format!("奶量共 {} ml", fmt_num(amount, 1))); }
    if nurse > 0.0 {
        let mut sides: Vec<&'static str> = Vec::new();
        for record in session.iter().rev() {
            let label = match record.side.as_deref() { Some("left") => Some("左侧"), Some("right") => Some("右侧"), Some("both") => Some("双侧"), _ => None };
            if let Some(label) = label { if !sides.contains(&label) { sides.push(label); } }
        }
        let side_text = if sides.is_empty() { String::new() } else { format!("（{}）", sides.join("、")) };
        parts.push(format!("亲喂共 {} min{}", fmt_num(nurse, 1), side_text));
    }
    if parts.is_empty() {
        if let Some(last) = session.first() { parts.push(describe_record(last)); }
    }
    let mut detail = parts.join(" · ");
    let mut notes: Vec<String> = Vec::new();
    for record in session.iter().rev() {
        let note = record.note.trim();
        if !note.is_empty() && !notes.iter().any(|existing| existing == note) { notes.push(note.to_string()); }
    }
    if !notes.is_empty() && !notes.iter().all(|note| detail.contains(note.as_str())) {
        detail.push_str(&format!("（{}）", notes.join("；")));
    }
    detail
}

fn format_last_feed(conn: &Connection, baby: &Baby, now: DateTime<Local>, text: &str) -> AppResult<String> {
    let meal_wording = text.contains("饭") || text.contains("餐") || text.contains("辅食");
    let feed_word = if meal_wording { "吃饭" } else { "喝奶" };
    let feeding_records = db::list_records(conn, Some("feeding"), None, None, None)?;
    let Some(last) = feeding_records.first() else {
        return Ok(format!(
            "还没有{}的喂养记录，暂时算不出距离上次{}多久了。\n先记一笔吧，例如发送「奶量 120ml」或「记录 奶粉120ml」。",
            baby.name, feed_word
        ));
    };
    let Some(last_time) = parse_local_recorded_at(&last.recorded_at) else {
        return Ok("最近一次喂养记录的时间格式有点异常，暂时算不出间隔。可以在电脑端查看或重新记一笔。".to_string());
    };
    let elapsed = now.naive_local().signed_duration_since(last_time);
    let when = format!("{} {}", day_label(last_time.date(), now.date_naive()), last_time.format("%H:%M"));
    let base_detail = describe_record(last);
    let mut detail = base_detail.clone();
    let note = last.note.trim();
    if !note.is_empty() && !base_detail.contains(note) {
        detail.push_str(&format!("（{note}）"));
    }
    if elapsed.num_seconds() < 0 {
        return Ok(format!(
            "最近一次喂养记录写的是 {when}，比现在还晚；请检查这条记录的时间。\n然后可以发送「查看今天」核对记录。"
        ));
    }
    let elapsed_text = format_elapsed_human(elapsed);
    // 「吃饭多久了」/「距离上次喝奶多久了」把一段分开喂的奶当成一顿：
    // e.g. 10:33 30ml + 10:44 30ml = 10:33–10:44，共60ml，2笔合并。
    let session = recent_feeding_session(&feeding_records);
    let mut out = if session.len() > 1 {
        let start_time = parse_local_recorded_at(&session[session.len() - 1].recorded_at).unwrap_or(last_time);
        let time_range = if start_time.date() == last_time.date() {
            format!("{} {}–{}", day_label(start_time.date(), now.date_naive()), start_time.format("%H:%M"), last_time.format("%H:%M"))
        } else {
            format!("{} {}–{} {}", day_label(start_time.date(), now.date_naive()), start_time.format("%H:%M"), day_label(last_time.date(), now.date_naive()), last_time.format("%H:%M"))
        };
        format!("⏱ 距离上次{feed_word}已经 {elapsed_text} 了。\n上次喂养：{time_range} · {}（{} 笔合并为同一顿）\n（相邻间隔不超过 30 分钟的分开喂养会合并，间隔按最后一口 {} 计算。）", describe_feeding_session(&session), session.len(), last_time.format("%H:%M"))
    } else {
        format!("⏱ 距离上次{feed_word}已经 {elapsed_text} 了。\n上次喂养：{when} · {detail}")
    };
    if meal_wording {
        out.push_str("\n（目前没有单独的辅食/吃饭记录，这里按最近一组奶量喂养记录计算。）");
    }
    out.push_str("\n\n发送「查看今天」可以看今天的全部记录。");
    Ok(out)
}


// ---------------------------------------------------------------------------
// One-off QQ reminders (persisted; delivered by the official worker scheduler)
// ---------------------------------------------------------------------------

fn reminder_time_text(naive: NaiveDateTime, now: &DateTime<Local>) -> String {
    let date = naive.date();
    let today = now.date_naive();
    let hm = naive.format("%H:%M").to_string();
    if date == today {
        format!("今天 {hm}")
    } else if date == today + Duration::days(1) {
        format!("明天 {hm}")
    } else {
        format!("{}月{}日 {hm}", date.month(), date.day())
    }
}

fn reminder_duration_text(seconds: i64) -> String {
    if seconds % 3600 == 0 {
        format!("{} 小时", seconds / 3600)
    } else if seconds > 3600 {
        let hours = seconds / 3600;
        let mins = (seconds % 3600 + 59) / 60;
        format!("{hours} 小时 {mins} 分钟")
    } else if seconds % 60 == 0 {
        format!("{} 分钟", seconds / 60)
    } else {
        format!("{seconds} 秒")
    }
}

fn format_reminder_set(
    conn: &Connection,
    baby: &Baby,
    chat: &ChatContext<'_>,
    seconds: i64,
    label: &str,
    now: DateTime<Local>,
) -> String {
    if chat.provider != "official" {
        return "倒计时提醒目前只支持 QQ 官方机器人；这个通道暂时不能主动发提醒。".to_string();
    }
    if !(1..=30 * 24 * 3600).contains(&seconds) {
        return "提醒时间要在 30 天以内。可以说「30分钟后提醒我温奶」或「1小时后提醒我吃药」。".to_string();
    }
    let label: String = label.trim().chars().take(80).collect();
    if label.is_empty() {
        return "要提醒你做什么呢？可以这样说：「30分钟后提醒我温奶」或「1小时后提醒我吃药」。".to_string();
    }
    let due = now + Duration::seconds(seconds);
    let due_at = due.format("%Y-%m-%dT%H:%M:%S").to_string();
    let created_at = now.format("%Y-%m-%dT%H:%M:%S").to_string();
    let peer = chat.peer_label();
    let id = match db::create_reminder(conn, baby.id, &chat.provider, chat.chat_type, chat.group_id, chat.user_id, &peer, &label, &due_at, &created_at, "") {
        Ok(id) => id,
        Err(err) => return format!("提醒没有保存成功，请稍后再试。（{err}）"),
    };
    format!(
        "⏳ 倒计时开始：{}后（{}）会在这里提醒你「{}」。\n提醒编号 #{}。发「我的提醒」可以查看，发「取消提醒 {}」可以取消。",
        reminder_duration_text(seconds),
        reminder_time_text(due.naive_local(), &now),
        label,
        id,
        id
    )
}


fn format_reminder_at(
    conn: &Connection,
    baby: &Baby,
    chat: &ChatContext<'_>,
    date: Option<NaiveDate>,
    hour: u32,
    minute: u32,
    label: &str,
    now: DateTime<Local>,
) -> String {
    if chat.provider != "official" {
        return "定时提醒目前只支持 QQ 官方机器人；这个通道暂时不能主动发提醒。".to_string();
    }
    let Some(time) = chrono::NaiveTime::from_hms_opt(hour, minute, 0) else { return "提醒时间不正确，请换一个时间。".to_string(); };
    let label: String = label.trim().chars().take(80).collect();
    if label.is_empty() { return "要提醒你做什么呢？例如「明天早上8点提醒我吃药」。".to_string(); }
    let now_naive = now.naive_local();
    let mut due = date.unwrap_or(now.date_naive()).and_time(time);
    if due <= now_naive {
        if date.is_some() {
            return format!("{} 已经过了，无法设置这次提醒。请改成之后的时间，例如「明天{}点提醒我{}」。", due.format("%H:%M"), hour, label);
        }
        due += Duration::days(1);
    }
    let due_at = due.format("%Y-%m-%dT%H:%M:%S").to_string();
    let created_at = now.format("%Y-%m-%dT%H:%M:%S").to_string();
    let peer = chat.peer_label();
    let id = match db::create_reminder(conn, baby.id, &chat.provider, chat.chat_type, chat.group_id, chat.user_id, &peer, &label, &due_at, &created_at, "") {
        Ok(id) => id,
        Err(err) => return format!("提醒没有保存成功，请稍后再试。（{err}）"),
    };
    format!("⏰ 已设置提醒：{}（{}）提醒你「{}」。\n提醒编号 #{}。发「我的提醒」查看，发「取消提醒 {}」取消。", reminder_time_text(due, &now), due.format("%m月%d日").to_string(), label, id, id)
}

fn format_reminder_daily(
    conn: &Connection,
    baby: &Baby,
    chat: &ChatContext<'_>,
    hour: u32,
    minute: u32,
    label: &str,
    now: DateTime<Local>,
) -> String {
    if chat.provider != "official" {
        return "定时提醒目前只支持 QQ 官方机器人；这个通道暂时不能主动发提醒。".to_string();
    }
    let Some(time) = chrono::NaiveTime::from_hms_opt(hour, minute, 0) else { return "提醒时间不正确，请换一个时间。".to_string(); };
    let label: String = label.trim().chars().take(80).collect();
    if label.is_empty() { return "要每天提醒你做什么呢？例如「每天20:00提醒我吃维生素D3」。".to_string(); }
    let now_naive = now.naive_local();
    let mut due = now.date_naive().and_time(time);
    if due <= now_naive { due += Duration::days(1); }
    let due_at = due.format("%Y-%m-%dT%H:%M:%S").to_string();
    let created_at = now.format("%Y-%m-%dT%H:%M:%S").to_string();
    let peer = chat.peer_label();
    let id = match db::create_reminder(conn, baby.id, &chat.provider, chat.chat_type, chat.group_id, chat.user_id, &peer, &label, &due_at, &created_at, "daily") {
        Ok(id) => id,
        Err(err) => return format!("提醒没有保存成功，请稍后再试。（{err}）"),
    };
    format!("🔁 已设置每天 {:02}:{:02} 的提醒「{}」。\n下一次：{}。提醒编号 #{}；发「取消提醒 {}」可取消。", hour, minute, label, reminder_time_text(due, &now), id, id)
}

fn format_reminder_snooze(conn: &Connection, baby: &Baby, chat: &ChatContext<'_>, seconds: i64, now: DateTime<Local>) -> String {
    if chat.provider != "official" { return "提醒目前只支持 QQ 官方机器人。".to_string(); }
    if !(1..=24 * 3600).contains(&seconds) { return "可以这样说：「推迟10分钟」或「推迟半小时」。".to_string(); }
    let pending = db::list_pending_reminders(conn, baby.id, chat.chat_type, chat.group_id, chat.user_id).unwrap_or_default();
    let target = pending.first().cloned().or_else(|| db::latest_reminder_in_scope(conn, baby.id, chat.chat_type, chat.group_id, chat.user_id).ok().flatten());
    let Some(reminder) = target else { return "这个聊天里还没有可以推迟的提醒。".to_string(); };
    if reminder.repeat_rule == "daily" { return "重复提醒不支持推迟；可以发「取消提醒 #编号」后重新设置。".to_string(); }
    let now_naive = now.naive_local();
    let old_due = NaiveDateTime::parse_from_str(&reminder.due_at, "%Y-%m-%dT%H:%M:%S").unwrap_or(now_naive);
    let due_naive = old_due.max(now_naive) + Duration::seconds(seconds);
    let due_at = due_naive.format("%Y-%m-%dT%H:%M:%S").to_string();
    match db::reschedule_reminder(conn, reminder.id, &due_at) {
        Ok(true) => format!("⏰ 已把提醒 #{}「{}」推迟到 {}。", reminder.id, reminder.label, reminder_time_text(due_naive, &now)),
        Ok(false) => "这条提醒已经取消，不能推迟。".to_string(),
        Err(err) => format!("推迟提醒失败：{err}"),
    }
}

fn format_reminder_list(conn: &Connection, baby: &Baby, chat: &ChatContext<'_>, now: DateTime<Local>) -> String {
    if chat.provider != "official" {
        return "提醒列表目前只支持 QQ 官方机器人。".to_string();
    }
    let items = match db::list_pending_reminders(conn, baby.id, chat.chat_type, chat.group_id, chat.user_id) {
        Ok(items) => items,
        Err(err) => return format!("读取提醒失败：{err}"),
    };
    if items.is_empty() {
        return "🔔 这个聊天里还没有待提醒的事项。\n可以这样说：「30分钟后提醒我温奶」或「1小时后提醒我吃药」。".to_string();
    }
    let mut out = format!("🔔 待提醒（{} 条）：\n", items.len());
    for reminder in items.iter().take(20) {
        let when = NaiveDateTime::parse_from_str(&reminder.due_at, "%Y-%m-%dT%H:%M:%S")
            .map(|naive| reminder_time_text(naive, &now))
            .unwrap_or_else(|_| reminder.due_at.clone());
        let repeat = if reminder.repeat_rule == "daily" { "🔁 " } else { "" };
        out.push_str(&format!("· #{}  {}  {}{}\n", reminder.id, when, repeat, reminder.label));
    }
    out.push_str("\n发「取消提醒 编号」可以取消，例如「取消提醒 3」；发「推迟10分钟」可稍后提醒。");
    out
}

fn format_reminder_cancel(
    conn: &Connection,
    baby: &Baby,
    chat: &ChatContext<'_>,
    id: Option<i64>,
    now: DateTime<Local>,
) -> String {
    if chat.provider != "official" {
        return "提醒目前只支持 QQ 官方机器人。".to_string();
    }
    let Some(id) = id else {
        return "请带上提醒编号：发「我的提醒」查看编号，然后说「取消提醒 3」。".to_string();
    };
    let items = match db::list_pending_reminders(conn, baby.id, chat.chat_type, chat.group_id, chat.user_id) {
        Ok(items) => items,
        Err(err) => return format!("读取提醒失败：{err}"),
    };
    let Some(reminder) = items.iter().find(|item| item.id == id) else {
        return format!("这个聊天里没有找到待提醒的 #{id}（可能已经发送或取消）。发「我的提醒」查看当前待提醒。");
    };
    match db::cancel_reminder(conn, id, baby.id, chat.chat_type, chat.group_id, chat.user_id) {
        Ok(true) => {
            let when = NaiveDateTime::parse_from_str(&reminder.due_at, "%Y-%m-%dT%H:%M:%S")
                .map(|naive| reminder_time_text(naive, &now))
                .unwrap_or_else(|_| reminder.due_at.clone());
            format!("已取消提醒 #{id}「{}」（原定 {when}）。", reminder.label)
        }
        Ok(false) => format!("提醒 #{id} 已经不在待提醒状态了。"),
        Err(err) => format!("取消提醒失败：{err}"),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// QQ 官方机器人：体检档案（检查报告 / 病历）查询与附件分页
// ---------------------------------------------------------------------------

/// 官方机器人直传附件的上限（QQ 文档：file_data 直接上传必须小于等于 5MB）。
pub const QQ_CHECKUP_DIRECT_UPLOAD_MAX_BYTES: usize = 5 * 1024 * 1024;

/// 要发给 QQ 官方接口的一份体检附件（二进制由官方适配器从本机附件库读取）。
#[derive(Debug, Clone, PartialEq)]
pub struct QqCheckupAttachment {
    pub sha256: String,
    pub original_name: String,
    pub mime: String,
    pub size_bytes: i64,
}

#[derive(Debug, Clone)]
struct QqCheckupFileRow {
    sha256: String,
    original_name: String,
    mime: String,
    size_bytes: i64,
    checkup_date: String,
    title: String,
    hospital: String,
}

/// 一条用户消息的被动回复额度 = 1 条文字 + 若干附件。QQ 官方文档目前写的是
/// 单聊最多 4 次、群聊最多 5 次，所以每页分别放 3 个 / 4 个附件。
fn qq_checkup_page_size(chat_type: &str) -> usize {
    if chat_type == "group" { 4 } else { 3 }
}

/// 按体检日期从新到旧、同一次体检内按原顺序取附件，并按 SHA-256 去重。
/// 与 App 的「检查报告/病历」文件夹一样：同一个文件出现在多条记录里只展示/发送一次。
fn qq_checkup_unique_files(conn: &Connection, baby_id: i64, kind: Option<&str>) -> AppResult<Vec<QqCheckupFileRow>> {
    let mut stmt = conn.prepare("SELECT f.sha256, f.original_name, f.mime, f.size_bytes, r.checkup_date, r.title, r.hospital FROM checkup_files f JOIN checkup_records r ON r.id = f.checkup_id WHERE r.baby_id = ?1 AND (?2 IS NULL OR COALESCE(NULLIF(r.record_kind, ''), 'exam_report') = ?2) ORDER BY r.checkup_date DESC, r.id DESC, f.sort_order ASC, f.id ASC")?;
    let mapped = stmt.query_map(params![baby_id, kind], |row| Ok(QqCheckupFileRow {
        sha256: row.get(0)?,
        original_name: row.get(1)?,
        mime: row.get(2)?,
        size_bytes: row.get(3)?,
        checkup_date: row.get(4)?,
        title: row.get(5)?,
        hospital: row.get(6)?,
    }))?;
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for row in mapped {
        let row = row?;
        if seen.insert(row.sha256.clone()) { files.push(row); }
    }
    Ok(files)
}

fn clip_checkup_label(value: &str, max_chars: usize) -> String {
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= max_chars { return normalized; }
    let mut out: String = normalized.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn qq_checkup_date_label(raw: &str) -> String {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .map(|date| format!("{}年{}月{}日", date.year(), date.month(), date.day()))
        .unwrap_or_else(|_| raw.to_string())
}

/// 附件的文字清单按页生成；真正附加的原始文件由 official 适配器发送。
/// deliver_checkup_attachments=false 时（如 OneBot 渠道）只给说明，不会承诺发送文件。
fn format_checkups_reply(conn: &Connection, baby: &Baby, kind: Option<&str>, page: usize, chat_type: &str, deliver_checkup_attachments: bool) -> AppResult<String> {
    let label = match kind { Some("medical_record") => "病历", Some("exam_report") => "检查报告", _ => "体检档案" };
    let record_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM checkup_records WHERE baby_id = ?1 AND (?2 IS NULL OR COALESCE(NULLIF(record_kind, ''), 'exam_report') = ?2)",
        params![baby.id, kind],
        |row| row.get(0),
    )?;
    if record_count == 0 {
        return Ok(format!("{}的{}里还没有记录。\n请先在电脑端的「体检档案」添加并保存，再来 QQ 查看。", baby.name, label));
    }
    let all_files = qq_checkup_unique_files(conn, baby.id, kind)?;
    let eligible: Vec<&QqCheckupFileRow> = all_files.iter()
        .filter(|file| file.size_bytes > 0 && file.size_bytes <= QQ_CHECKUP_DIRECT_UPLOAD_MAX_BYTES as i64)
        .collect();
    let oversized = all_files.len().saturating_sub(eligible.len());
    let mut out = format!("{}的{} · QQ 查看\n共 {} 条记录 · {} 个附件。", baby.name, label, record_count, all_files.len());
    if all_files.is_empty() {
        out.push_str("\n已有记录，但还没有上传附件。请先在电脑端「体检档案」添加附件并同步。");
        return Ok(out);
    }
    if !deliver_checkup_attachments {
        out.push_str("\n当前接入方式不支持直接发送附件，请在电脑端「体检档案」查看完整文件。");
        return Ok(out);
    }
    if eligible.is_empty() {
        out.push_str("\n这些附件都超过 QQ 直传的 5MB 上限，暂时不能在 QQ 直接发送；请在电脑端「体检档案」查看。");
        return Ok(out);
    }
    let page = page.max(1);
    let page_size = qq_checkup_page_size(chat_type);
    let total_pages = (eligible.len() + page_size - 1) / page_size;
    if page > total_pages {
        out.push_str(&format!("\n没有第 {page} 页了，共 {total_pages} 页。发「查看{label}」从第一页开始。"));
        return Ok(out);
    }
    let start = (page - 1) * page_size;
    let end = (start + page_size).min(eligible.len());
    out.push_str(&format!("\n第 {page}/{total_pages} 页（第 {}–{} 个可发送附件）：", start + 1, end));
    for (offset, file) in eligible[start..end].iter().enumerate() {
        let name = { let value = clip_checkup_label(&file.original_name, 42); if value.is_empty() { "未命名附件".to_string() } else { value } };
        let title = { let value = clip_checkup_label(&file.title, 24); if value.is_empty() { "未填写标题".to_string() } else { value } };
        let hospital = { let value = clip_checkup_label(&file.hospital, 20); if value.is_empty() { "未填写医院".to_string() } else { value } };
        out.push_str(&format!("\n{}. {} — {} · {} · {}", start + offset + 1, name, qq_checkup_date_label(&file.checkup_date), title, hospital));
    }
    if oversized > 0 {
        out.push_str(&format!("\n另有 {oversized} 个附件超过 5MB，QQ 无法直传，请在电脑端查看。"));
    }
    if page < total_pages {
        out.push_str(&format!("\n回复「查看{label} {}」看下一页。", page + 1));
    } else if page > 1 {
        out.push_str("\n这是最后一页。");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn setup() -> (TempDir, std::path::PathBuf, PendingBindState) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        db::init_db(&path).unwrap();
        let conn = db::connect(&path).unwrap();
        let today = Local::now().date_naive();
        db::create_baby(&conn, "小满", &(today - Duration::days(100)).format("%Y-%m-%d").to_string(), "girl").unwrap();
        (dir, path, Arc::new(StdMutex::new(None)))
    }

    fn chat() -> ChatContext<'static> {
        ChatContext {
            provider: "onebot",
            chat_type: "private",
            group_id: 0,
            user_id: 123456,
            display_name: "测试用户",
        }
    }

    #[test]
    fn bind_requires_code_then_records_and_queries() {
        let (_dir, path, pending) = setup();
        let unbound = respond(&path, &pending, &chat(), "今天奶量180ml");
        assert!(unbound.contains("还没有绑定"));
        assert!(respond(&path, &pending, &chat(), "绑定 123456").contains("还没有生成绑定码"));
        let info = generate_bind_code(&pending);
        assert_eq!(info.code.len(), 6);
        assert!(respond(&path, &pending, &chat(), "绑定 000000").contains("不正确"));
        let bound = respond(&path, &pending, &chat(), &format!("绑定 {}", info.code));
        assert!(bound.contains("绑定成功"), "{bound}");
        assert!(pending_code_info(&pending).is_none(), "code must be one-time");

        let saved = respond(&path, &pending, &chat(), "记录 体重7.6kg 身高65.2cm");
        assert!(saved.contains("已为小满记下"), "{saved}");
        let saved = respond(&path, &pending, &chat(), "今天奶量180ml 大便2次 小便3次");
        assert!(saved.contains("已为小满记下 2 条记录") || saved.contains("已为小满记下 3 条记录"), "{saved}");
        assert!(saved.contains("180"), "{saved}");

        let today_reply = respond(&path, &pending, &chat(), "查看今天");
        assert!(today_reply.contains("奶量：180 ml"), "{today_reply}");
        assert!(today_reply.contains("体重 7.6 kg"), "{today_reply}");
        assert!(today_reply.contains("身高 65.2 cm"), "{today_reply}");

        let growth = respond(&path, &pending, &chat(), "成长趋势");
        assert!(growth.contains("成长足迹"), "{growth}");
        assert!(growth.contains("最新体重：7.6 kg"), "{growth}");

        let unbind = respond(&path, &pending, &chat(), "解绑");
        assert!(unbind.contains("已解除"), "{unbind}");
        assert!(respond(&path, &pending, &chat(), "查看今天").contains("还没有绑定"));
    }

    #[test]
    fn rejects_invalid_values_without_saving() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        respond(&path, &pending, &chat(), &format!("绑定 {}", info.code));
        let reply = respond(&path, &pending, &chat(), "体重999kg");
        assert!(reply.contains("没有保存"), "{reply}");
        let conn = db::connect(&path).unwrap();
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM care_records", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 0);
    }


    #[test]
    fn average_milk_uses_only_ml_feedings_and_reports_nursing_separately() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        respond(&path, &pending, &chat(), &format!("绑定 {}", info.code));

        assert!(respond(&path, &pending, &chat(), "今天奶量90ml").contains("已为小满记下"));
        assert!(respond(&path, &pending, &chat(), "奶粉120").contains("已为小满记下"));
        assert!(respond(&path, &pending, &chat(), "昨天亲喂 15min 左侧").contains("已为小满记下"));
        respond(&path, &pending, &chat(), "昨天奶量60ml");

        let avg = respond(&path, &pending, &chat(), "平均吃奶量");
        assert!(avg.contains("日均奶量：8.6 ml/天"), "{avg}");
        assert!(avg.contains("不含今天"), "{avg}");
        assert!(avg.contains("近7天") && avg.contains("共 7 天"), "{avg}");
        assert!(avg.contains("区间奶量合计 60 ml ÷ 7 天"), "today 210ml must not be in average: {avg}");
        assert!(avg.contains("有奶量的喂养 1 次") && avg.contains("有记录的有 1 天"), "{avg}");
        assert!(avg.contains("另有 1 次亲喂（共 15 min）"), "nursing must not be counted as 0 ml: {avg}");
        assert!(!avg.contains("ml/次"), "average must not be per feeding: {avg}");

        let yesterday = respond(&path, &pending, &chat(), "昨天平均奶量");
        assert!(yesterday.contains("日均奶量：60 ml/天"), "{yesterday}");
        let week = respond(&path, &pending, &chat(), "最近7天平均吃奶量");
        assert!(week.contains("日均奶量：8.6 ml/天"), "{week}");
        assert!(week.contains("区间奶量合计 60 ml ÷ 7 天"), "{week}");
        let today_avg = respond(&path, &pending, &chat(), "今天平均奶量");
        assert!(today_avg.contains("今天还没结束") && today_avg.contains("不纳入日均奶量"), "{today_avg}");
        let month = respond(&path, &pending, &chat(), "本月平均奶量");
        assert!(month.contains("本月") && month.contains("不含今天") && !month.contains("270 ml ÷"), "month average should stop yesterday: {month}");

        let today = respond(&path, &pending, &chat(), "查看今天");
        assert!(!today.contains("平均吃奶量") && !today.contains("ml/次"), "day report should not show per-feed average: {today}");
        let range = respond(&path, &pending, &chat(), "查看最近7天");
        assert!(range.contains("奶量合计：270 ml（4 次）"), "totals still include today (including nursing record count): {range}");
        assert!(range.contains("日均 10 ml/天（不含今天，按已过 6 天算）"), "{range}");
        assert!(!range.contains("ml/次"), "{range}");
        let help = respond(&path, &pending, &chat(), "帮助");
        assert!(help.contains("平均奶量（默认近7天已完成日，不含今天）"), "{help}");
    }



    #[test]
    fn focused_metric_questions_return_short_answers_not_the_whole_day() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        respond(&path, &pending, &chat(), &format!("绑定 {}", info.code));
        respond(&path, &pending, &chat(), "今天奶量90ml 小便4次 大便1次");
        respond(&path, &pending, &chat(), "吃药 维生素D3 1滴");
        respond(&path, &pending, &chat(), "体重7.8kg");

        let pee = respond(&path, &pending, &chat(), "小便几次了");
        assert!(pee.contains("小便 4 次"), "{pee}");
        assert!(!pee.contains("记录明细") && !pee.contains("用药"), "must not dump full day: {pee}");
        let poop = respond(&path, &pending, &chat(), "大便几次了");
        assert!(poop.contains("大便 1 次"), "{poop}");
        assert!(!poop.contains("记录明细"), "{poop}");
        let both = respond(&path, &pending, &chat(), "大小便几次");
        assert!(both.contains("小便 4 次") && both.contains("大便 1 次"), "{both}");
        let meds = respond(&path, &pending, &chat(), "吃过什么药了");
        assert!(meds.contains("用药 1 次") && meds.contains("维生素D3 1滴"), "{meds}");
        assert!(!meds.contains("记录明细"), "{meds}");
        let milk = respond(&path, &pending, &chat(), "今天奶量多少");
        assert!(milk.contains("奶量 90 ml") && !milk.contains("记录明细"), "{milk}");
        let weight = respond(&path, &pending, &chat(), "今天体重多少");
        assert!(weight.contains("体重 7.8 kg") && !weight.contains("记录明细"), "{weight}");
        let full = respond(&path, &pending, &chat(), "查看今天");
        assert!(full.contains("记录明细"), "explicit full-day view still works: {full}");
    }


    #[test]
    fn qq_records_diaper_note_and_edits_medication_by_time() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        respond(&path, &pending, &chat(), &format!("绑定 {}", info.code));

        let reply = respond(&path, &pending, &chat(), "大便 1，量多 黄色，微量奶瓣");
        assert!(reply.contains("已为小满记下 1 条记录") && reply.contains("大便 1 次"), "{reply}");
        let note = {
            let conn = db::connect(&path).unwrap();
            let latest = db::list_records(&conn, Some("diaper"), None, None, None).unwrap().remove(0);
            latest.note
        };
        assert_eq!(note, "量多 黄色,微量奶瓣");

        let date = Local::now().date_naive() - Duration::days(1);
        let when = format!("{}T20:39:00", date.format("%Y-%m-%d"));
        let med_id = {
            let conn = db::connect(&path).unwrap();
            db::save_record(&conn, &RecordInput {
                kind: "medication".into(), recorded_at: when.clone(),
                med_name: Some("硫酸亚铁".into()), dose: Some("1ml".into()),
                note: Some("饭后".into()), ..Default::default()
            }, "manual").unwrap().id
        };
        let ask = format!("修改 {}月{}日 20:39 硫酸亚铁 更改为甘氨酸亚铁", date.month(), date.day());
        let changed = respond(&path, &pending, &chat(), &ask);
        assert!(changed.contains("已更正") && changed.contains("硫酸亚铁 → 甘氨酸亚铁"), "{changed}");
        let conn = db::connect(&path).unwrap();
        let updated = db::get_record_by_id(&conn, med_id).unwrap().unwrap();
        assert_eq!(updated.med_name.as_deref(), Some("甘氨酸亚铁"));
        assert_eq!(updated.dose.as_deref(), Some("1ml"));
        assert_eq!(updated.note, "饭后");
        assert_eq!(updated.recorded_at, when);
        let missing = respond(&path, &pending, &chat(), &ask);
        assert!(missing.contains("没有找到"), "second rename should report no matching old name: {missing}");
    }

    #[test]
    fn reminder_set_list_cancel_persists_in_the_chat_scope() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        let official = ChatContext { provider: "official", chat_type: "private", group_id: 0, user_id: 123456, display_name: "测试用户" };
        respond(&path, &pending, &official, &format!("绑定 {}", info.code));

        let created = respond(&path, &pending, &official, "30min 后提醒我温奶");
        assert!(created.contains("倒计时开始") && created.contains("30 分钟") && created.contains("温奶"), "{created}");
        let (reminder_id, baby_id, due_before) = {
            let conn = db::connect(&path).unwrap();
            let baby = db::require_baby(&conn).unwrap();
            let items = db::list_pending_reminders(&conn, baby.id, "private", 0, 123456).unwrap();
            assert_eq!(items.len(), 1, "{items:?}");
            assert_eq!(items[0].label, "温奶");
            assert_eq!(items[0].status, "pending");
            assert_eq!(items[0].due_at.len(), 19);
            (items[0].id, baby.id, items[0].due_at.clone())
        };
        let listed = respond(&path, &pending, &official, "我的提醒");
        assert!(listed.contains("温奶") && listed.contains(&format!("#{reminder_id}")), "{listed}");
        let snoozed = respond(&path, &pending, &official, "推迟10分钟");
        assert!(snoozed.contains("已把提醒") && snoozed.contains("温奶"), "{snoozed}");
        let due_after = db::list_pending_reminders(&db::connect(&path).unwrap(), baby_id, "private", 0, 123456).unwrap()[0].due_at.clone();
        assert!(due_after > due_before, "snooze should move due time later: {due_before} -> {due_after}");
        let cancelled = respond(&path, &pending, &official, &format!("取消提醒 {reminder_id}"));
        assert!(cancelled.contains("已取消提醒") && cancelled.contains("温奶"), "{cancelled}");
        assert!(respond(&path, &pending, &official, "我的提醒").contains("还没有待提醒"));
        let conn = db::connect(&path).unwrap();
        assert!(db::list_pending_reminders(&conn, baby_id, "private", 0, 123456).unwrap().is_empty());
    }


    #[test]
    fn absolute_and_daily_reminders_are_created() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        let official = ChatContext { provider: "official", chat_type: "private", group_id: 0, user_id: 123456, display_name: "测试用户" };
        respond(&path, &pending, &official, &format!("绑定 {}", info.code));
        let absolute = respond(&path, &pending, &official, "明天早上8点提醒我吃药");
        assert!(absolute.contains("已设置提醒") && absolute.contains("明天") && absolute.contains("吃药"), "{absolute}");
        let daily = respond(&path, &pending, &official, "每天20:00提醒我吃维生素D3");
        assert!(daily.contains("每天 20:00") && daily.contains("吃维生素D3"), "{daily}");
        let conn = db::connect(&path).unwrap();
        let baby = db::require_baby(&conn).unwrap();
        let items = db::list_pending_reminders(&conn, baby.id, "private", 0, 123456).unwrap();
        let absolute_item = items.iter().find(|item| item.label == "吃药").unwrap();
        assert!(absolute_item.due_at.ends_with("T08:00:00"), "{}", absolute_item.due_at);
        assert!(absolute_item.repeat_rule.is_empty());
        let daily_item = items.iter().find(|item| item.label == "吃维生素D3").unwrap();
        assert_eq!(daily_item.repeat_rule, "daily");
        assert!(daily_item.due_at.ends_with("T20:00:00"), "{}", daily_item.due_at);
        let listed = respond(&path, &pending, &official, "我的提醒");
        assert!(listed.contains("🔁 吃维生素D3"), "{listed}");
    }

    #[test]
    fn range_query_and_date_query() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        respond(&path, &pending, &chat(), &format!("绑定 {}", info.code));
        respond(&path, &pending, &chat(), "昨天奶量200ml 小便4次");
        let reply = respond(&path, &pending, &chat(), "查看最近7天");
        assert!(reply.contains("近7天"), "{reply}");
        assert!(reply.contains("奶量合计：200 ml"), "{reply}");
        assert!(reply.contains("小便合计：4 次"), "{reply}");
        let yesterday = respond(&path, &pending, &chat(), "查看昨天");
        assert!(yesterday.contains("200 ml"), "{yesterday}");
    }

    #[test]
    fn last_feed_elapsed_and_tolerant_phrasings_work() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        respond(&path, &pending, &chat(), &format!("绑定 {}", info.code));

        let empty = respond(&path, &pending, &chat(), "距离上次喝奶多久了");
        assert!(empty.contains("还没有") && empty.contains("算不出"), "{empty}");

        let now = Local::now();
        let latest_at = (now - Duration::minutes(10)).format("%Y-%m-%dT%H:%M:%S").to_string();
        let older_at = (now - Duration::hours(2)).format("%Y-%m-%dT%H:%M:%S").to_string();
        {
            let conn = db::connect(&path).unwrap();
            db::save_record(&conn, &RecordInput { kind: "feeding".into(), recorded_at: older_at, amount_ml: Some(60.0), ..Default::default() }, "manual").unwrap();
            db::save_record(&conn, &RecordInput { kind: "feeding".into(), recorded_at: latest_at, amount_ml: Some(110.0), ..Default::default() }, "manual").unwrap();
            let latest = db::get_last_feeding(&conn).unwrap().expect("latest feeding");
            assert_eq!(latest.amount_ml, Some(110.0));
        }

        let reply = respond(&path, &pending, &chat(), "距离上次喝奶多久了");
        assert!(reply.contains("距离上次喝奶") && reply.contains("10 分钟"), "{reply}");
        assert!(reply.contains("110 ml"), "{reply}");
        assert!(!reply.contains("60 ml"), "must use only the latest feeding: {reply}");
        let reminder_suffix = respond(&path, &pending, &chat(), "距离上次喝奶多久了提醒");
        assert!(reminder_suffix.contains("距离上次喝奶") && reminder_suffix.contains("110 ml"), "{reminder_suffix}");
        let meal = respond(&path, &pending, &chat(), "吃饭多久了");
        assert!(meal.contains("距离上次吃饭") && meal.contains("10 分钟"), "{meal}");
        assert!(meal.contains("按最近一组奶量喂养记录计算"), "{meal}");
        let when = respond(&path, &pending, &chat(), "上次喂奶是什么时候");
        assert!(when.contains("上次喂养") && when.contains("110 ml"), "{when}");

        let today_milk = respond(&path, &pending, &chat(), "今日奶量");
        assert!(today_milk.contains("小满") && today_milk.contains("奶量 170 ml") && today_milk.contains("2 次有奶量的喂养"), "{today_milk}");
        assert!(!today_milk.contains("记录明细"), "今日奶量 should be the concise feeding answer: {today_milk}");
        let help = respond(&path, &pending, &chat(), "帮助");
        assert!(help.contains("距离上次喝奶多久了") && help.contains("吃饭多久了") && help.contains("今日奶量"), "{help}");
        let unknown = respond(&path, &pending, &chat(), "今天天气真好呀");
        assert!(unknown.contains("可以试试这样说") && unknown.contains("距离上次喝奶多久了"), "{unknown}");
        assert!(unknown.contains("不会被乱记"), "{unknown}");
    }

    #[test]
    fn last_feed_merges_split_feeding_records_into_one_session() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        respond(&path, &pending, &chat(), &format!("绑定 {}", info.code));

        let now = Local::now();
        let start_at = (now - Duration::minutes(44)).format("%Y-%m-%dT%H:%M:%S").to_string();
        let later_at = (now - Duration::minutes(33)).format("%Y-%m-%dT%H:%M:%S").to_string();
        let older_at = (now - Duration::minutes(180)).format("%Y-%m-%dT%H:%M:%S").to_string();
        let start_hm = (now - Duration::minutes(44)).format("%H:%M").to_string();
        let later_hm = (now - Duration::minutes(33)).format("%H:%M").to_string();
        {
            let conn = db::connect(&path).unwrap();
            db::save_record(&conn, &RecordInput { kind: "feeding".into(), recorded_at: older_at, amount_ml: Some(120.0), ..Default::default() }, "manual").unwrap();
            db::save_record(&conn, &RecordInput { kind: "feeding".into(), recorded_at: start_at, amount_ml: Some(30.0), ..Default::default() }, "manual").unwrap();
            db::save_record(&conn, &RecordInput { kind: "feeding".into(), recorded_at: later_at, amount_ml: Some(30.0), ..Default::default() }, "qq").unwrap();
        }

        let reply = respond(&path, &pending, &chat(), "距离上次喝奶多久了");
        assert!(reply.contains("奶量共 60 ml"), "two 30ml split feeds should total 60ml: {reply}");
        assert!(reply.contains("2 笔合并为同一顿"), "{reply}");
        assert!(reply.contains(&format!("{}–{}", start_hm, later_hm)), "merged time range missing: {reply}");
        assert!(reply.contains("相邻间隔不超过 30 分钟"), "{reply}");
        assert!(!reply.contains("120"), "the 3-hours-earlier feed must not merge: {reply}");
        let meal = respond(&path, &pending, &chat(), "吃饭多久了");
        assert!(meal.contains("奶量共 60 ml") && meal.contains("按最近一组奶量喂养记录计算"), "{meal}");

        let conn = db::connect(&path).unwrap();
        let feeding = db::list_records(&conn, Some("feeding"), None, None, None).unwrap();
        assert_eq!(recent_feeding_session(&feeding).len(), 2);
        assert_eq!(feeding.len(), 3, "original records stay as-is; only the reply is grouped");
    }

    #[test]
    fn group_allow_list_is_not_handled_here_but_binding_is_per_user() {
        let (dir2, path, pending) = setup();
        let info = generate_bind_code(&pending);
        let group_chat = ChatContext { provider: "onebot", chat_type: "group", group_id: 8888, user_id: 111, display_name: "群友" };
        let unbound = respond(&path, &pending, &group_chat, "查看今天");
        assert!(unbound.contains("群聊需要单独绑定"), "{unbound}");
        assert!(respond(&path, &pending, &group_chat, &format!("绑定 {}", info.code)).contains("绑定成功"));
        assert!(respond(&path, &pending, &group_chat, "查看今天").contains("还没有记录"));
        let conn = db::connect(&path).unwrap();
        let bindings = db::list_bindings(&conn, Some("onebot")).unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].group_id, 8888);
        drop(dir2);
    }

    #[test]
    fn nursing_minutes_side_and_trailing_time_are_saved() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        respond(&path, &pending, &chat(), &format!("绑定 {}", info.code));

        let reply = respond(&path, &pending, &chat(), "亲喂 15min 左侧");
        assert!(reply.contains("亲喂 15 min"), "{reply}");
        assert!(reply.contains("左侧"), "{reply}");
        let conn = db::connect(&path).unwrap();
        let last = db::get_last_feeding(&conn).unwrap().unwrap();
        assert_eq!(last.amount_ml, None, "nurse-only record should not invent a bottle amount");
        assert_eq!(last.nurse_min, Some(15.0));
        assert_eq!(last.side.as_deref(), Some("left"));
        drop(conn);

        // 「奶粉 50 12：00」: milk keyword + amount + trailing full-width time.
        let stamp = (Local::now() - Duration::minutes(5)).format("%H:%M").to_string();
        let fullwidth_time = stamp.replace(':', "：");
        let reply = respond(&path, &pending, &chat(), &format!("奶粉 50 {fullwidth_time}"));
        assert!(reply.contains("奶量 50 ml"), "{reply}");
        let conn = db::connect(&path).unwrap();
        let (amount, nurse, side, recorded_at): (Option<f64>, Option<f64>, Option<String>, String) = conn
            .query_row("SELECT amount_ml, nurse_min, side, recorded_at FROM care_records WHERE kind='feeding' ORDER BY id DESC LIMIT 1", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap();
        assert_eq!(amount, Some(50.0));
        assert_eq!(nurse, None);
        assert_eq!(side, None);
        assert!(recorded_at.ends_with(&format!("T{stamp}:00")), "trailing time must be honored: {recorded_at}");
        drop(conn);

        let reply = respond(&path, &pending, &chat(), &format!("奶粉 50 亲喂 10min 右侧 {fullwidth_time}"));
        assert!(reply.contains("奶量 50 ml") && reply.contains("亲喂 10 min") && reply.contains("右侧"), "{reply}");
        let conn = db::connect(&path).unwrap();
        let (amount, nurse, side): (Option<f64>, Option<f64>, Option<String>) = conn
            .query_row("SELECT amount_ml, nurse_min, side FROM care_records WHERE kind='feeding' ORDER BY id DESC LIMIT 1", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap();
        assert_eq!(amount, Some(50.0));
        assert_eq!(nurse, Some(10.0));
        assert_eq!(side.as_deref(), Some("right"));
    }

    #[test]
    fn age_question_reports_birth_age_not_today_records() {
        let (_dir, path, pending) = setup();
        let info = generate_bind_code(&pending);
        respond(&path, &pending, &chat(), &format!("绑定 {}", info.code));
        let reply = respond(&path, &pending, &chat(), "出生多少天了");
        assert!(reply.contains("已经出生 100 天"), "{reply}");
        assert!(reply.contains("出生第 101 天"), "inclusive day number: {reply}");
        assert!(reply.contains("小满") && reply.contains("出生于"), "{reply}");
        assert!(reply.contains("个月") && reply.contains("周"), "calendar age detail: {reply}");
        assert!(!reply.contains("记录明细") && !reply.contains("奶量："), "must not fall back to today records: {reply}");
        assert!(respond(&path, &pending, &chat(), "宝宝多大了").contains("已经出生 100 天"));
        assert!(respond(&path, &pending, &chat(), "几个月了").contains("已经出生 100 天"));
    }

    #[test]
    fn clearing_all_data_also_persists_disabled_bot() {
        let (_dir, path, _pending) = setup();
        let conn = db::connect(&path).unwrap();
        let mut config = db::load_bot_config(&conn).unwrap();
        config.enabled = true;
        db::save_bot_config(&conn, &config).unwrap();
        db::clear_all_data(&conn).unwrap();
        assert!(db::get_baby(&conn).unwrap().is_none());
        let after = db::load_bot_config(&conn).unwrap();
        assert!(!after.enabled, "a cleared app must not auto-start its gateway");
        assert_eq!(after.access_token.len(), 32, "the local access token is preserved");
    }

    #[test]
    fn qq_checkup_reports_are_bound_filtered_deduplicated_and_paginated() {
        let (_dir, path, pending) = setup();
        let private = ChatContext { provider: "official", chat_type: "private", group_id: 0, user_id: 5001, display_name: "测试用户" };
        let (reply, attachments) = respond_with_attachments(&path, &pending, &private, "查看检查报告");
        assert!(reply.contains("还没有绑定"), "{reply}");
        assert!(attachments.is_empty(), "unbound chat must never receive health files");
        let code = generate_bind_code(&pending).code;
        assert!(respond(&path, &pending, &private, &format!("绑定 {code}")).contains("绑定成功"));

        let stamp = "2026-12-24T10:00:00";
        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);
        let sha_c = "c".repeat(64);
        let sha_d = "d".repeat(64);
        let sha_e = "e".repeat(64);
        let sha_m = "f".repeat(64);
        {
            let conn = db::connect(&path).unwrap();
            let baby = db::require_baby(&conn).unwrap();
            conn.execute("INSERT INTO checkup_records (baby_id, checkup_date, title, checkup_type, record_kind, hospital, department, notes, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)", params![baby.id, "2026-12-20", "42天儿保", "儿童保健体检", "exam_report", "省立医院", "儿童保健科", "", stamp]).unwrap();
            let first = conn.last_insert_rowid();
            let exam_files = [(&sha_a, "血常规.pdf", 1000i64), (&sha_b, "超大附件.pdf", 5 * 1024 * 1024 + 1), (&sha_c, "甲功.pdf", 2000), (&sha_d, "心电.pdf", 3000)];
            for (index, (sha, name, size)) in exam_files.iter().enumerate() {
                conn.execute("INSERT INTO checkup_files (checkup_id, sha256, original_name, mime, size_bytes, created_at, sort_order) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![first, sha, name, "application/pdf", size, stamp, index as i64]).unwrap();
            }
            conn.execute("INSERT INTO checkup_records (baby_id, checkup_date, title, checkup_type, record_kind, hospital, department, notes, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)", params![baby.id, "2026-12-10", "复查", "复查", "exam_report", "济南市妇幼", "儿童保健科", "", stamp]).unwrap();
            let second = conn.last_insert_rowid();
            for (index, (sha, name, size)) in [(&sha_a, "重复的血常规.pdf", 1000i64), (&sha_e, "复查.pdf", 4000i64)].iter().enumerate() {
                conn.execute("INSERT INTO checkup_files (checkup_id, sha256, original_name, mime, size_bytes, created_at, sort_order) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![second, sha, name, "application/pdf", size, stamp, index as i64]).unwrap();
            }
            conn.execute("INSERT INTO checkup_records (baby_id, checkup_date, title, checkup_type, record_kind, hospital, department, notes, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)", params![baby.id, "2026-12-21", "门诊病历", "", "medical_record", "省立医院", "儿科", "", stamp]).unwrap();
            let medical = conn.last_insert_rowid();
            conn.execute("INSERT INTO checkup_files (checkup_id, sha256, original_name, mime, size_bytes, created_at, sort_order) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![medical, &sha_m, "门诊病历.pdf", "application/pdf", 900i64, stamp, 0i64]).unwrap();
        }

        let (reply, attachments) = respond_with_attachments(&path, &pending, &private, "查看检查报告");
        let names: Vec<&str> = attachments.iter().map(|a| a.original_name.as_str()).collect();
        assert_eq!(names, vec!["血常规.pdf", "甲功.pdf", "心电.pdf"], "private page1: newest records, dedupe old duplicate, skip >5MB");
        assert!(reply.contains("共 2 条记录 · 5 个附件"), "{reply}");
        assert!(reply.contains("第 1/2 页"), "{reply}");
        assert!(reply.contains("另有 1 个附件超过 5MB"), "{reply}");
        assert!(reply.contains("回复「查看检查报告 2」看下一页"), "{reply}");

        let (reply, attachments) = respond_with_attachments(&path, &pending, &private, "查看检查报告 2");
        let names: Vec<&str> = attachments.iter().map(|a| a.original_name.as_str()).collect();
        assert_eq!(names, vec!["复查.pdf"]);
        assert!(reply.contains("第 2/2 页") && reply.contains("这是最后一页"), "{reply}");
        let (reply, attachments) = respond_with_attachments(&path, &pending, &private, "查看检查报告 3");
        assert!(attachments.is_empty());
        assert!(reply.contains("没有第 3 页了"), "{reply}");

        let (reply, attachments) = respond_with_attachments(&path, &pending, &private, "查看病历");
        let names: Vec<&str> = attachments.iter().map(|a| a.original_name.as_str()).collect();
        assert_eq!(names, vec!["门诊病历.pdf"], "kind filter excludes exam reports");
        assert!(reply.contains("共 1 条记录 · 1 个附件"), "{reply}");
        let (reply, attachments) = respond_with_attachments(&path, &pending, &private, "查看体检档案");
        assert_eq!(attachments.len(), 3);
        assert!(reply.contains("共 3 条记录 · 6 个附件"), "{reply}");

        // Group chats get 4 attachments per page because QQ allows one more passive reply.
        let group = ChatContext { provider: "official", chat_type: "group", group_id: 777, user_id: 0, display_name: "测试群成员" };
        let group_code = generate_bind_code(&pending).code;
        assert!(respond(&path, &pending, &group, &format!("绑定 {group_code}")).contains("绑定成功"));
        let (reply, attachments) = respond_with_attachments(&path, &pending, &group, "查看检查报告");
        let names: Vec<&str> = attachments.iter().map(|a| a.original_name.as_str()).collect();
        assert_eq!(names, vec!["血常规.pdf", "甲功.pdf", "心电.pdf", "复查.pdf"]);
        assert!(reply.contains("第 1/1 页"), "{reply}");

        let stranger = ChatContext { provider: "official", chat_type: "private", group_id: 0, user_id: 9999, display_name: "未绑定用户" };
        let (reply, attachments) = respond_with_attachments(&path, &pending, &stranger, "查看检查报告");
        assert!(reply.contains("还没有绑定") && attachments.is_empty());
        let text_only = respond(&path, &pending, &private, "查看检查报告");
        assert!(text_only.contains("当前接入方式不支持直接发送附件"), "OneBot gets text only: {text_only}");
    }
}