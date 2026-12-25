use chrono::{Datelike, Duration, NaiveDate, NaiveTime};
use regex::Regex;

/// A command understood by the QQ assistant, independent of any I/O.
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedCommand {
    Help,
    Bind(String),
    Unbind,
    Add { drafts: Vec<RecordDraft> },
    QueryDate { date: NaiveDate },
    QueryRange { start: NaiveDate, end: NaiveDate, label: String },
    /// 平均吃奶量：按时间段统计有 ml 的喂养记录（日均）
    MilkAverage { start: NaiveDate, end: NaiveDate, label: String },
    /// 针对单个指标的日常提问（大便/小便/用药/奶量/体重等），直接给简短回答
    DailyMetric { date: NaiveDate, metric: String },
    /// 更正已有用药记录的药名：日期 + 可选时间 + 旧药名 → 新药名
    EditMedication { date: NaiveDate, time: Option<NaiveTime>, old_name: String, new_name: String },
    Growth,
    /// 查看体检档案：None=全部；Some("exam_report")=检查报告；Some("medical_record")=病历。page 从 1 开始。
    Checkups { kind: Option<String>, page: usize },
    /// 距离最近一次喂养（喝奶/吃饭）已经过去多久
    LastFeed,
    /// 宝宝出生多少天了 / 多大了
    Age,
    /// 设置一次性 QQ 倒计时提醒：秒数 + 提醒内容
    ReminderSet { seconds: i64, label: String },
    /// 指定时分的一次性提醒；date=None 表示接下来的那个时刻
    ReminderAt { date: Option<NaiveDate>, hour: u32, minute: u32, label: String },
    /// 每天固定时间重复的提醒
    ReminderDaily { hour: u32, minute: u32, label: String },
    /// 「推迟10分钟」：推迟当前聊天中最相关的一条提醒
    ReminderSnooze { seconds: i64 },
    /// 查看当前聊天里自己设置的待提醒事项
    ReminderList,
    /// 取消指定编号的提醒（None = 没带编号）
    ReminderCancel { id: Option<i64> },
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordDraft {
    pub kind: String,
    pub date: NaiveDate,
    pub time: Option<NaiveTime>,
    pub weight_kg: Option<f64>,
    pub height_cm: Option<f64>,
    pub amount_ml: Option<f64>,
    pub nurse_min: Option<f64>,
    pub side: Option<String>,
    pub pee_count: Option<i64>,
    pub poop_count: Option<i64>,
    pub med_name: Option<String>,
    pub dose: Option<String>,
    /// Free-text note carried from a QQ message (e.g. diaper amount/colour/flakes).
    pub note: Option<String>,
}

impl RecordDraft {
    fn new(kind: &str, date: NaiveDate, time: Option<NaiveTime>) -> Self {
        Self {
            kind: kind.to_string(),
            date,
            time,
            weight_kg: None,
            height_cm: None,
            amount_ml: None,
            nurse_min: None,
            side: None,
            pee_count: None,
            poop_count: None,
            med_name: None,
            dose: None,
            note: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Text normalisation
// ---------------------------------------------------------------------------

fn normalize_input(input: &str) -> String {
    let mut mapped = String::with_capacity(input.len());
    for ch in input.trim().chars() {
        let out = match ch {
            '\u{3000}' => ' ',
            '。' => '.',
            '、' => ',',
            '\n' | '\r' | '\t' => ' ',
            '\u{FF01}'..='\u{FF5E}' => {
                char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch)
            }
            _ => ch,
        };
        mapped.push(out);
    }
    let mut out = String::with_capacity(mapped.len());
    let mut last_space = false;
    for ch in mapped.chars() {
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out.trim().to_string()
}

fn trim_edges(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ';' | '!' | '?' | '~'))
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Parse one QQ message. `today` is injected so tests stay deterministic.
pub fn parse_command(raw: &str, today: NaiveDate) -> ParsedCommand {
    let normalized = normalize_input(raw);
    if normalized.is_empty() {
        return ParsedCommand::Unknown;
    }
    let core = trim_edges(&normalized);
    let lower = core.to_lowercase();

    // Binding code: "绑定 123456" / "配对123456" / "bind 123456"
    if let Ok(re) = Regex::new(r"(?i)^(?:绑定|配对|bind)(?:码)?\s*(\d{6})$") {
        if let Some(caps) = re.captures(core) {
            return ParsedCommand::Bind(caps[1].to_string());
        }
    }
    if matches!(lower.as_str(), "解绑" | "解除绑定" | "取消绑定" | "unbind") {
        return ParsedCommand::Unbind;
    }
    if matches!(
        lower.as_str(),
        "帮助" | "help" | "菜单" | "指令" | "命令" | "怎么用" | "使用说明" | "你能做什么" | "?" | "？"
    ) {
        return ParsedCommand::Help;
    }

    if let Some(reminder) = parse_reminder_command(core, today) {
        return reminder;
    }

    if let Some(edit) = parse_medication_edit_command(core, today) {
        return edit;
    }

    // Drop an explicit record verb. It makes the intent unambiguous, even when
    // the content happens to include words like "情况" or a question mark.
    let mut content = normalized.as_str();
    let mut forced_record = false;
    for prefix in [
        "记录一下", "记录", "记一下", "记一笔", "记下", "录入", "添加记录", "新增记录", "添加", "新增",
    ] {
        if let Some(rest) = content.strip_prefix(prefix) {
            let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | ';'));
            if !rest.is_empty() {
                content = rest;
                forced_record = true;
                break;
            }
        }
    }

    let query_signal = has_query_signal(content);

    // Natural-language elapsed-time questions about the last feeding.
    // Must be checked before generic QueryDate so “多久 / 上次 / 几小时” win.
    if !forced_record {
        if let Some((kind, page)) = checkup_query_kind(content) {
            return ParsedCommand::Checkups { kind, page };
        }
        if is_last_feed_question(content) {
            return ParsedCommand::LastFeed;
        }
        if let Some(command) = average_milk_command(content, today) {
            return command;
        }
        if let Some(command) = daily_metric_query(content, today) {
            return command;
        }
        if is_day_milk_summary_question(content) {
            return ParsedCommand::DailyMetric { date: today, metric: "feeding".to_string() };
        }
        if is_age_question(content) {
            return ParsedCommand::Age;
        }
    }

    if !forced_record && query_signal {
        if is_growth_query(content) {
            return ParsedCommand::Growth;
        }
        return parse_query_window(content, today);
    }

    let drafts = extract_drafts(content, today);
    if !drafts.is_empty() {
        return ParsedCommand::Add { drafts };
    }

    if is_growth_query(content) {
        return ParsedCommand::Growth;
    }
    if query_signal || looks_like_bare_date_query(content) {
        return parse_query_window(content, today);
    }
    ParsedCommand::Unknown
}

/// True for "今天", "昨天", "2026-12-18", "12月19日", "本月" and similar
/// short date-only queries, but not for arbitrary chat like "今天天气真好".
fn looks_like_bare_date_query(content: &str) -> bool {
    if !has_date_or_window_reference(content) {
        return false;
    }
    let mut rest = content.to_lowercase();
    for filler in [
        "查看", "查一下", "查一查", "查询", "看看", "看一下", "一下", "查下", "看下", "记录", "情况", "数据",
        "汇总", "统计", "内容", "宝宝", "目前", "现在", "这个月", "今日", "今天", "昨天", "昨日", "前天",
        "本月", "本周", "这周", "过去", "最近", "近况", "星期", "个月", "什么", "怎么样", "如何",
        "呢", "吗", "吧", "的", "年", "月", "日", "号", "周", "天", "近", "前", "到", "至", "和", "以及",
        "还有", "是", "了", "看", "查",
    ] {
        rest = rest.replace(filler, "");
    }
    rest.chars().all(|c| c.is_ascii_digit() || c.is_ascii_punctuation() || c.is_whitespace() || matches!(c, '-' | '/' | '.' | '?' | '？' | '，' | '。'))
}


/// True for questions about the baby’s age: 出生多少天了 / 宝宝多大了 / 几个月了.
/// Checked before generic query windows so “多少” does not fall back to today’s records.
fn is_age_question(content: &str) -> bool {
    let lower = content.to_lowercase();
    let compact: String = lower.chars().filter(|ch| !ch.is_whitespace()).collect();
    let birth_topic = ["出生", "出世", "出生日期"].iter().any(|word| compact.contains(word));
    let age_unit = ["多少天", "几天", "多少周", "几周", "几个月", "多少个月", "多大", "几岁", "多少岁", "多久"]
        .iter()
        .any(|word| compact.contains(word));
    if birth_topic && age_unit {
        return true;
    }
    let direct = ["多大", "几个月了", "几个月大", "几个月大了", "几岁了", "几周了", "多少周了"];
    if direct.iter().any(|word| compact.contains(word)) {
        return true;
    }
    // Short forms such as “几天了” need a subject so “发烧几天了” is not an age question.
    let has_subject = ["宝宝", "宝", "孩子", "娃", "他", "她"].iter().any(|word| compact.contains(word));
    let subject_direct = ["几天大了", "几天了", "多少天了"];
    has_subject && subject_direct.iter().any(|word| compact.contains(word))
}

/// True for questions like 「距离上次喝奶多久了」「吃饭多久了」「上次喂奶是什么时候」.
/// A time-question word plus a feeding word is required; a plain "上次奶量180ml"
/// still falls through to record extraction.
fn is_last_feed_question(content: &str) -> bool {
    let lower = content.to_lowercase();
    // A question about medication timing must not be mistaken for a feeding one.
    if ["药", "维生素", "益生菌", "d3", "钙", "铁"].iter().any(|word| lower.contains(word)) {
        return false;
    }
    let feeding_word = ["奶", "饭", "吃", "喝", "喂"].iter().any(|word| lower.contains(word));
    if !feeding_word {
        return false;
    }
    let time_question = [
        "多久", "多长时间", "什么时候", "几点", "几小时", "几个小时", "多少时间",
        "隔多久", "隔了多久", "有多久", "距离上次", "距上次", "离上次", "距上顿", "离上顿",
    ]
    .iter()
    .any(|word| lower.contains(word));
    let last_marker = ["上次", "上一次", "上回", "上顿", "上一顿", "最近一次", "最近一顿"]
        .iter()
        .any(|word| lower.contains(word));
    let has_number = lower.chars().any(|ch| ch.is_ascii_digit());
    time_question || (last_marker && !has_number)
}

/// Reminder commands: 「30min 后提醒我温奶」「1小时后提醒我吃药」
/// 「提醒我 30 分钟后温奶」/「我的提醒」/「取消提醒 3」.
///
/// Only relative countdowns are accepted here. The service converts seconds
/// into a local due time, persists the reminder, and the official worker sends
/// it as a proactive QQ message when due.
fn parse_reminder_command(content: &str, today: NaiveDate) -> Option<ParsedCommand> {
    let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    let compact = compact.trim_end_matches(['。', '.', '!', '！', '?', '？']).to_string();
    if matches!(compact.as_str(), "我的提醒" | "查看提醒" | "查看我的提醒" | "提醒列表" | "查看提醒列表" | "看看提醒") {
        return Some(ParsedCommand::ReminderList);
    }
    for prefix in ["取消我的提醒", "删除我的提醒", "取消提醒", "删除提醒"] {
        if let Some(rest) = compact.strip_prefix(prefix) {
            let rest = rest.strip_prefix("编号").unwrap_or(rest);
            if rest.is_empty() {
                return Some(ParsedCommand::ReminderCancel { id: None });
            }
            if let Ok(id) = rest.parse::<i64>() {
                if id > 0 { return Some(ParsedCommand::ReminderCancel { id: Some(id) }); }
            }
            return None;
        }
    }


    // Snooze the most relevant reminder for this chat: 推迟10分钟 / 延后半小时.
    // Only a bare relative offset is accepted so it is unambiguous.
    for prefix in ["推迟", "延后"] {
        if let Some(rest) = compact.strip_prefix(prefix) {
            let rest = rest.strip_prefix("提醒").unwrap_or(rest);
            if let Some((seconds, trailing)) = take_reminder_duration(rest) {
                if trailing.trim().is_empty() && seconds > 0 {
                    return Some(ParsedCommand::ReminderSnooze { seconds });
                }
            }
            return None;
        }
    }

    let mut body = compact.clone();
    for suffix in [",开始倒计时", "开始倒计时", "倒计时"] {
        if let Some(stripped) = body.strip_suffix(suffix) {
            body = stripped.trim_end_matches(',').to_string();
            break;
        }
    }
    let (left, right) = body.split_once("提醒")?;
    let right = ["一下我", "我一下", "我", "一下", "一声"]
        .iter()
        .find_map(|prefix| right.strip_prefix(prefix))
        .unwrap_or(right);
    let mut left_core = left;
    loop {
        let before = left_core;
        for prefix in ["请帮我", "麻烦", "帮我", "帮忙", "请", "开始倒计时", "倒计时"] {
            if let Some(stripped) = left_core.strip_prefix(prefix) { left_core = stripped; }
        }
        if left_core == before { break; }
    }


    // Absolute clock time (also 每天 ...): 明天早上8点提醒我吃药 / 每天20:00提醒我吃D3.
    let mut absolute: Option<ParsedCommand> = None;
    if let Some((repeat_daily, date, hour, minute, rest)) = take_clock_reminder(left_core, today) {
        if rest.trim().is_empty() {
            let label = clean_reminder_label(right);
            absolute = absolute_for_label(repeat_daily, date, hour, minute, label);
        }
    }
    if absolute.is_none() {
        if let Some((repeat_daily, date, hour, minute, rest)) = take_clock_reminder(right, today) {
            absolute = absolute_for_label(repeat_daily, date, hour, minute, clean_reminder_label(&rest));
        }
    }
    if absolute.is_some() { return absolute; }

    let mut found: Option<(i64, String)> = None;
    if let Some((seconds, rest)) = take_reminder_duration(left_core) {
        if rest.trim().is_empty() { found = Some((seconds, right.to_string())); }
    }
    if found.is_none() {
        if let Some((seconds, rest)) = take_reminder_duration(right) {
            found = Some((seconds, rest));
        }
    }
    let (seconds, raw_label) = found?;
    let label = raw_label
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '!' | '?' | '~' | '～' | '。' | '！' | '？'))
        .to_string();
    if label.is_empty() || seconds <= 0 { return None; }
    Some(ParsedCommand::ReminderSet { seconds, label })
}


fn clean_reminder_label(raw: &str) -> String {
    let mut label = raw.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '!' | '?' | '~' | '～' | '。' | '！' | '？')).to_string();
    if label.ends_with('吧') { label.pop(); }
    let label = label.replace("d3", "D3").replace("dha", "DHA");
    label.trim().to_string()
}

fn absolute_for_label(repeat_daily: bool, date: Option<NaiveDate>, hour: u32, minute: u32, label: String) -> Option<ParsedCommand> {
    if label.is_empty() || hour > 23 || minute > 59 { return None; }
    if repeat_daily {
        Some(ParsedCommand::ReminderDaily { hour, minute, label })
    } else {
        Some(ParsedCommand::ReminderAt { date, hour, minute, label })
    }
}

/// Parse a clock time from the start of a (space-free) reminder phrase.
/// Returns (repeat_daily, explicit_date, hour, minute, remaining_text).
fn take_clock_reminder(input: &str, today: NaiveDate) -> Option<(bool, Option<NaiveDate>, u32, u32, String)> {
    let mut text = input.to_string();
    for (short, long) in [("今晚", "今天晚上"), ("今早", "今天早上"), ("今晨", "今天凌晨"), ("明早", "明天早上"), ("明晚", "明天晚上"), ("明晨", "明天凌晨")] {
        if let Some(rest) = text.strip_prefix(short) {
            text = format!("{long}{rest}");
            break;
        }
    }
    let (repeat_daily, after_repeat) = if let Some(rest) = text.strip_prefix("每天").or_else(|| text.strip_prefix("每日")) {
        (true, rest.to_string())
    } else { (false, text) };
    let mut date = None;
    let mut rest = after_repeat.as_str();
    for (word, offset) in [("大后天", 3_i64), ("后天", 2), ("明天", 1), ("今天", 0)] {
        if let Some(after) = rest.strip_prefix(word) { date = Some(today + Duration::days(offset)); rest = after; break; }
    }
    if repeat_daily && date.is_some() { return None; }
    let re = Regex::new(r"^(凌晨|早上|早晨|上午|中午|下午|傍晚|晚上|夜里|夜间|夜晚)?(\d{1,2})(?:点|时|:)(半|\d{1,2})?分?").ok()?;
    let caps = re.captures(rest)?;
    let period = caps.get(1).map(|m| m.as_str()).unwrap_or("");
    let mut hour: u32 = caps[2].parse().ok()?;
    if hour > 23 { return None; }
    let minute: u32 = match caps.get(3).map(|m| m.as_str()) {
        Some("半") => 30,
        Some(value) => value.parse().ok()?,
        None => 0,
    };
    if minute > 59 { return None; }
    if ["下午", "傍晚", "晚上", "夜里", "夜间", "夜晚"].contains(&period) && hour < 12 { hour += 12; }
    if period == "中午" && hour < 12 { hour += 12; }
    if period == "凌晨" && hour == 12 { hour = 0; }
    if hour > 23 { return None; }
    let rest_after = rest[caps[0].len()..].trim_start_matches(|c: char| c == ',' || c == '，').to_string();
    Some((repeat_daily, date, hour, minute, rest_after))
}


fn take_reminder_duration(input: &str) -> Option<(i64, String)> {
    let strip_suffixes = |mut rest: &str| -> String {
        for suffix in ["之后", "以后", "过后", "后"] {
            if let Some(stripped) = rest.strip_prefix(suffix) { rest = stripped; break; }
        }
        rest.to_string()
    };
    for (prefix, seconds) in [
        ("一个半小时", 5_400_i64), ("一个小时", 3_600), ("一小时", 3_600),
        ("半个小时", 1_800), ("半小时", 1_800), ("一刻钟", 900),
        ("两个小时", 7_200), ("两小时", 7_200), ("半天", 43_200),
    ] {
        if let Some(rest) = input.strip_prefix(prefix) {
            return Some((seconds, strip_suffixes(rest)));
        }
    }
    let lower = input.to_lowercase();
    let re = Regex::new(r"^(\d+(?:\.\d+)?)(秒钟|秒|seconds|second|secs|sec|s|分钟|分|minutes|minute|mins|min|个小时|小时|钟头|hours|hour|hrs|hr|h)").ok()?;
    let caps = re.captures(&lower)?;
    let value: f64 = caps[1].parse().ok()?;
    let unit = caps[2].to_string();
    let factor = if unit.contains("小时") || unit.contains("钟头") || unit.starts_with('h') {
        3_600.0
    } else if unit.starts_with('分') || unit.starts_with("min") {
        60.0
    } else {
        1.0
    };
    let seconds = (value * factor).round() as i64;
    let rest = &lower[caps[0].len()..];
    Some((seconds, strip_suffixes(rest)))
}


/// 「修改 12月20日 20:39 硫酸亚铁 更改为甘氨酸亚铁」
/// or「把12月20日20:39的硫酸亚铁改成甘氨酸亚铁」. Only a medication rename is
/// accepted here; if the old record cannot be resolved the service explains how.
fn parse_medication_edit_command(content: &str, today: NaiveDate) -> Option<ParsedCommand> {
    let lower = content.to_lowercase();
    if !["修改", "更改", "改成", "改为", "更改为", "换成", "换为", "更正", "调整"].iter().any(|word| lower.contains(word)) {
        return None;
    }
    let re = Regex::new(r"(?:更改为|修改为|更正为|调整为|改成|改为|换成|换为|变更为|变成|调成|为)").ok()?;
    let delim = re.find(content)?;
    let mut old_part = content[..delim.start()].trim().to_string();
    loop {
        let before = old_part.clone();
        for prefix in ["请帮我", "麻烦你", "麻烦", "帮我", "帮忙", "请", "修改一下", "修改", "更改一下", "更改", "改一下", "改", "把"] {
            if let Some(rest) = old_part.strip_prefix(prefix) { old_part = rest.trim_start().to_string(); }
        }
        if old_part == before { break; }
    }
    // Strip any date/time or meal words that are not a part of the medicine name.
    for pattern in [
        r"(?:今天|今日|昨天|昨日|前天)?\s*(?:早上|上午|中午|下午|晚上|夜里|凌晨)?\s*(?:[01]?\d|2[0-3]):[0-5]\d",
        r"(?:早上|上午|中午|下午|晚上|夜里|凌晨)?\s*(?:[01]?\d|2[0-3])点(?:[0-5]?\d分?)?",
        r"\d{4}[-/.]\d{1,2}[-/.]\d{1,2}|\d{1,2}月\d{1,2}[日号]?",
    ] {
        if let Ok(re) = Regex::new(pattern) { old_part = re.replace_all(&old_part, " ").trim().to_string(); }
    }
    for word in ["今天", "今日", "昨天", "昨日", "前天", "早上", "上午", "中午", "下午", "晚上", "夜里", "凌晨"] {
        old_part = old_part.replace(word, " ");
    }
    let old_trim = |s: &str| s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '的' | ':' | '：' | ',' | '，' | '、')).to_string();
    let mut old_clean = old_trim(&old_part);
    for prefix in ["用药", "药名", "药物", "药品"] { if let Some(rest) = old_clean.strip_prefix(prefix) { old_clean = old_trim(rest); } }
    let old_clean = old_clean.trim().to_string();
    let new_part = content[delim.end()..].trim();
    let new_clean = new_part.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | '.' | '。' | '!' | '！' | '?' | '？' | ';' | '；' | '~' | '～')).to_string();
    if old_clean.is_empty() || new_clean.is_empty() { return None; }
    let old_name = canonical_med_name(&old_clean);
    let new_name = canonical_med_name(&new_clean);
    Some(ParsedCommand::EditMedication {
        date: date_reference(content, today).unwrap_or(today),
        time: parse_time_reference(content),
        old_name,
        new_name,
    })
}

/// 「查看检查报告」「查看病历」「查看体检档案」→ 体检档案查询。
/// 中文里常被写错的「病例」也按「病历」处理；同时提到病历和报告则返回全部。
fn checkup_query_kind(content: &str) -> Option<(Option<String>, usize)> {
    let lower = content.to_lowercase();
    let report = lower.contains("检查报告") || lower.contains("体检报告") || lower.contains("检查报告单") || lower.contains("检查单") || lower.contains("检查结果");
    let record = lower.contains("病历") || lower.contains("病例");
    let archive = lower.contains("体检档案") || lower.contains("体检记录") || lower == "体检" || lower.contains("查看体检") || lower.contains("看看体检");
    let kind = if report && record { None } else if record { Some("medical_record".to_string()) } else if report { Some("exam_report".to_string()) } else if archive { None } else { return None };
    Some((kind, checkup_query_page(content)))
}

/// 可选页码：「查看检查报告 2」「查看检查报告第 2 页」。页与页由新的 QQ 消息分别回复，
/// 因为 QQ 对一条用户消息的被动回复次数有限，逐页发送才能把全部附件都送到。
fn checkup_query_page(content: &str) -> usize {
    let trimmed = content.trim().trim_end_matches(|c: char| c.is_whitespace() || "。！!.？?".contains(c));
    let patterns = [r"(?:第\s*)?(\d{1,3})\s*页\s*$", r"(?:档案|记录|体检|报告单|报告|检查单|检查结果|病历|病例)\s*(\d{1,3})\s*$"];
    for pattern in patterns {
        if let Some(caps) = Regex::new(pattern).unwrap().captures(trimmed) {
            if let Some(page) = caps.get(1).and_then(|m| m.as_str().parse::<usize>().ok()).filter(|page| *page > 0) {
                return page.min(999);
            }
        }
    }
    1
}

/// 「平均吃奶量」「本月平均奶量」「最近7天平均奶量」
/// Average is **per day**, not per feeding. With no date window it defaults to
/// the last 7 days. Only feedings with an ml amount contribute; nursing time
/// without a measured volume is reported separately, never treated as 0 ml.
fn average_milk_command(content: &str, today: NaiveDate) -> Option<ParsedCommand> {
    let lower = content.to_lowercase();
    if !lower.contains("平均") { return None; }
    if ["多久", "多长时间", "几小时", "间隔", "什么时候"].iter().any(|word| lower.contains(word)) { return None; }
    let milk_topic = lower.contains("奶") || lower.contains("喂养");
    let amount_topic = ["量", "多少", "ml", "毫升"].iter().any(|word| lower.contains(word));
    if !milk_topic || !amount_topic { return None; }
    if !has_date_or_window_reference(content) {
        return Some(ParsedCommand::MilkAverage {
            start: today - Duration::days(6),
            end: today,
            label: "近7天".to_string(),
        });
    }
    match parse_query_window(content, today) {
        ParsedCommand::QueryDate { date } => Some(ParsedCommand::MilkAverage { start: date, end: date, label: String::new() }),
        ParsedCommand::QueryRange { start, end, label } => Some(ParsedCommand::MilkAverage { start, end, label }),
        _ => None,
    }
}

/// Focused questions like「大便几次了」「小便几次了」「吃过什么药了」
/// must get a short direct answer, not the full-day report. This catches one
/// subject at a time; combined asks (e.g. 大便+小便) become a combined metric.
fn daily_metric_query(content: &str, today: NaiveDate) -> Option<ParsedCommand> {
    let lower = content.to_lowercase();
    if ["查看", "汇总", "统计", "明细", "日报", "所有记录", "全部记录"].iter().any(|word| lower.contains(word)) {
        return None;
    }
    let asks = lower.contains('?')
        || ["几次", "多少次", "多少", "什么", "哪些", "有没有", "吗", "呢", "怎么样", "如何", "情况", "正常", "多久"].iter().any(|word| lower.contains(word));
    if !asks { return None; }
    let both_diaper = lower.contains("大小便") || lower.contains("大便小便") || lower.contains("小便大便") || lower.contains("尿便");
    let poop = both_diaper || ["大便", "便便", "拉屎", "排便", "臭臭"].iter().any(|word| lower.contains(word));
    let pee = both_diaper || ["小便", "尿尿", "排尿", "撒尿", "尿几次", "尿了"].iter().any(|word| lower.contains(word));
    let medication = lower.contains("药") && [
        "什么药", "哪些药", "几次药", "药几次", "用药", "吃药", "吃过药", "吃了药", "吃过什么药",
    ].iter().any(|word| lower.contains(word));
    let weight = lower.contains("体重") || lower.contains("称重") || lower.contains("多重") || lower.contains("重多少");
    let height = lower.contains("身高") || lower.contains("身长") || lower.contains("多高");
    let feeding_words = ["吃奶", "喝奶", "喂奶", "喂养", "奶粉", "母乳", "亲喂"];
    let _ = &feeding_words; // keep the domain vocabulary documented next to the check
    let feeding = lower.contains("奶")
        && ["几次", "多少次", "几顿", "几餐", "多少", "吃多少", "喝多少"].iter().any(|word| lower.contains(word));

    let mut hits: Vec<&str> = Vec::new();
    if weight && height { hits.push("body"); }
    else if weight { hits.push("weight"); }
    else if height { hits.push("height"); }
    if poop && pee { hits.push("diaper"); }
    else if poop { hits.push("poop"); }
    else if pee { hits.push("pee"); }
    if medication { hits.push("medication"); }
    if feeding { hits.push("feeding"); }
    if hits.len() != 1 { return None; }
    let date = match parse_query_window(content, today) {
        ParsedCommand::QueryDate { date } => date,
        _ => return None,
    };
    Some(ParsedCommand::DailyMetric { date, metric: hits[0].to_string() })
}

/// 「今日奶量」「今天奶量呢」「今天喂养」 (no amount/quantity in the sentence)
/// are shorthand for today’s record; with a number they remain a feeding record.
fn is_day_milk_summary_question(content: &str) -> bool {
    let lower = content.to_lowercase();
    let day_word = ["今天", "今日", "本日", "当天"].iter().any(|word| lower.contains(word));
    let feeding_word = ["奶量", "喂养", "喂奶", "吃奶", "喝奶"].iter().any(|word| lower.contains(word));
    if !(day_word && feeding_word) {
        return false;
    }
    let has_number = lower.chars().any(|ch| ch.is_ascii_digit());
    let has_quantity_word = ["多少", "几", "次", "毫升", "ml", "升", "cc"]
        .iter()
        .any(|word| lower.contains(word));
    !has_number && !has_quantity_word
}

fn has_query_signal(content: &str) -> bool {
    let lower = content.to_lowercase();

    // Strong, unambiguous report verbs. These are accepted without any extra
    // context (查看今天 / 最近7天 / 本月汇总).
    let explicit_markers = [
        "查看", "查询", "查一下", "查一查", "查下", "看看", "看一下", "看一看", "看下", "显示",
        "汇总", "统计", "总结", "回顾", "汇报", "记录呢", "记录吗",
    ];
    if explicit_markers.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    if lower.starts_with('看') || lower.starts_with('查') {
        return true;
    }
    if let Ok(re) = Regex::new(r"近\s*[0-9一二两三四五六七八九十]+\s*(天|日|周|星期|个月)") {
        if re.is_match(&lower) {
            return true;
        }
    }

    // Generic question words (多少/什么/怎么样/吗/呢/?) are NOT enough on their
    // own: otherwise casual group chat such as「现在90都喝不到了？」 or
    // 「今天吃什么？」 gets a full today's-records report. They need one of
    // these baby-diary subjects. Date-only questions like「昨天怎么样」still
    // work through looks_like_bare_date_query below.
    let diary_subjects = [
        "奶量", "喂奶", "喂养", "吃奶", "喝奶", "奶粉", "母乳", "亲喂", "辅食",
        "大便", "小便", "便便", "尿", "体重", "身高", "身长", "生长", "成长",
        "用药", "吃药", "维生素", "益生菌", "体温", "睡眠",
    ];
    let has_subject = diary_subjects.iter().any(|word| lower.contains(word));
    if !has_subject {
        return false;
    }
    let contextual_questions = [
        "多少", "几次", "哪些", "什么", "怎么样", "如何", "情况", "多久", "多长时间",
        "什么时候", "几点", "啥", "呢", "吗", "么", "有没有", "最近", "过去", "本周", "这周",
    ];
    contextual_questions.iter().any(|word| lower.contains(word))
}
fn has_date_or_window_reference(content: &str) -> bool {
    let lower = content.to_lowercase();
    if ["今天", "今日", "昨天", "昨日", "前天", "本月", "这个月", "本周", "这周", "最近", "过去"]
        .iter()
        .any(|m| lower.contains(m))
    {
        return true;
    }
    if lower.starts_with('近') {
        return true;
    }
    if Regex::new(r"\d{4}[-/.]\d{1,2}[-/.]\d{1,2}").unwrap().is_match(content) {
        return true;
    }
    Regex::new(r"\d{1,2}\s*月\s*\d{1,2}\s*[日号]?").unwrap().is_match(content)
}

fn is_growth_query(content: &str) -> bool {
    let lower = trim_edges(&content.to_lowercase()).to_string();
    if matches!(lower.as_str(), "成长" | "生长" | "成长趋势" | "生长趋势" | "成长曲线" | "生长曲线" | "成长记录" | "生长记录") {
        return true;
    }
    ["成长趋势", "生长趋势", "成长曲线", "生长曲线", "成长记录", "生长记录", "生长发育"]
        .iter()
        .any(|m| lower.contains(m))
}

// ---------------------------------------------------------------------------
// Date / range parsing
// ---------------------------------------------------------------------------

fn explicit_date(content: &str, today: NaiveDate) -> Option<NaiveDate> {
    if let Ok(re) = Regex::new(r"(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})") {
        if let Some(caps) = re.captures(content) {
            let year = caps[1].parse::<i32>().ok()?;
            let month = caps[2].parse::<u32>().ok()?;
            let day = caps[3].parse::<u32>().ok()?;
            if let Some(date) = NaiveDate::from_ymd_opt(year, month, day) {
                return Some(date);
            }
        }
    }
    if let Ok(re) = Regex::new(r"(\d{1,2})\s*月\s*(\d{1,2})\s*[日号]?") {
        if let Some(caps) = re.captures(content) {
            let month = caps[1].parse::<u32>().ok()?;
            let day = caps[2].parse::<u32>().ok()?;
            if let Some(date) = NaiveDate::from_ymd_opt(today.year(), month, day) {
                return Some(date);
            }
        }
    }
    None
}

fn date_reference(content: &str, today: NaiveDate) -> Option<NaiveDate> {
    if content.contains("前天") {
        return Some(today - Duration::days(2));
    }
    if content.contains("昨天") || content.contains("昨日") {
        return Some(today - Duration::days(1));
    }
    if content.contains("今天") || content.contains("今日") {
        return Some(today);
    }
    explicit_date(content, today)
}

fn parse_count_value(raw: &str) -> Option<i64> {
    if let Ok(value) = raw.parse::<i64>() {
        return Some(value);
    }
    let digit = |c: char| -> Option<i64> {
        Some(match c {
            '一' => 1,
            '二' | '两' => 2,
            '三' => 3,
            '四' => 4,
            '五' => 5,
            '六' => 6,
            '七' => 7,
            '八' => 8,
            '九' => 9,
            _ => return None,
        })
    };
    if raw == "十" {
        return Some(10);
    }
    if let Some(pos) = raw.find('十') {
        let left = &raw[..pos];
        let right = &raw[pos + '十'.len_utf8()..];
        let tens = if left.is_empty() { 1 } else { digit(left.chars().next()?)? };
        let ones = if right.is_empty() { 0 } else { digit(right.chars().next()?)? };
        return Some(tens * 10 + ones);
    }
    let mut chars = raw.chars();
    let first = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    digit(first)
}

fn parse_query_window(content: &str, today: NaiveDate) -> ParsedCommand {
    let lower = content.to_lowercase();

    if lower.contains("本月") || lower.contains("这个月") {
        let start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
        if start == today {
            return ParsedCommand::QueryDate { date: today };
        }
        return ParsedCommand::QueryRange {
            start,
            end: today,
            label: "本月".to_string(),
        };
    }

    if let Ok(re) = Regex::new(r"(?:最近|近|过去)\s*(\d+)\s*(天|日|周|星期|个月|月)") {
        if let Some(caps) = re.captures(&lower) {
            let count = caps[1].parse::<i64>().unwrap_or(7).max(1);
            let unit = caps[2].to_string();
            let days = if unit.contains('天') || unit.contains('日') {
                count
            } else if unit.contains('周') || unit.contains("星期") {
                count.saturating_mul(7)
            } else {
                count.saturating_mul(30)
            };
            let days = days.clamp(1, 366);
            if days == 1 {
                return ParsedCommand::QueryDate { date: today };
            }
            return ParsedCommand::QueryRange {
                start: today - Duration::days(days - 1),
                end: today,
                label: format!("近{days}天"),
            };
        }
    }

    if lower.contains("最近一周") || lower.contains("近一周") || lower.contains("最近1周")
        || lower.contains("近1周") || lower.contains("过去一周") || lower.contains("本周") || lower.contains("这周")
    {
        return ParsedCommand::QueryRange {
            start: today - Duration::days(6),
            end: today,
            label: "近7天".to_string(),
        };
    }
    if lower.contains("最近一个月") || lower.contains("近一个月") || lower.contains("最近30天")
        || lower.contains("近30天") || lower.contains("过去一个月")
    {
        return ParsedCommand::QueryRange {
            start: today - Duration::days(29),
            end: today,
            label: "近30天".to_string(),
        };
    }
    if lower.contains("最近") || lower.starts_with('近') || lower.contains("过去") {
        return ParsedCommand::QueryRange {
            start: today - Duration::days(6),
            end: today,
            label: "近7天".to_string(),
        };
    }

    let date = date_reference(content, today).unwrap_or(today);
    ParsedCommand::QueryDate { date }
}

fn parse_time_reference(content: &str) -> Option<NaiveTime> {
    if let Ok(re) = Regex::new(r"(?:^|[^0-9])([01]?\d|2[0-3]):([0-5]\d)(?:[^0-9]|$)") {
        if let Some(caps) = re.captures(content) {
            let hour = caps[1].parse::<u32>().ok()?;
            let minute = caps[2].parse::<u32>().ok()?;
            return NaiveTime::from_hms_opt(hour, minute, 0);
        }
    }
    if let Ok(re) = Regex::new(r"(?:^|[^0-9])([01]?\d|2[0-3])点(?:([0-5]?\d)分?)?") {
        if let Some(caps) = re.captures(content) {
            let hour = caps[1].parse::<u32>().ok()?;
            let minute = caps.get(2).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
            return NaiveTime::from_hms_opt(hour, minute, 0);
        }
    }
    None
}

fn parse_record_moment(content: &str, today: NaiveDate) -> (NaiveDate, Option<NaiveTime>) {
    let date = date_reference(content, today).unwrap_or(today);
    (date, parse_time_reference(content))
}

// ---------------------------------------------------------------------------
// Record extraction
// ---------------------------------------------------------------------------

fn extract_drafts(content: &str, today: NaiveDate) -> Vec<RecordDraft> {
    let (date, time) = parse_record_moment(content, today);
    let mut drafts = Vec::new();

    // ---- Growth: weight and/or height in one record ----
    let mut weight: Option<f64> = None;
    let mut height: Option<f64> = None;

    if let Ok(re) = Regex::new(r"(?i)(?:体重|称重)\s*(?:是|为|有|约|大概|:|：)?\s*(\d+(?:\.\d+)?)\s*(kg|公斤|千克|斤|g|克)?") {
        if let Some(caps) = re.captures(content) {
            if let Ok(value) = caps[1].parse::<f64>() {
                let unit = caps.get(2).map(|m| m.as_str().to_lowercase()).unwrap_or_else(|| "kg".into());
                let factor = match unit.as_str() {
                    "g" | "克" => 0.001,
                    "斤" => 0.5,
                    _ => 1.0,
                };
                weight = Some(value * factor);
            }
        }
    }
    if let Ok(re) = Regex::new(r"(?i)(?:身高|身长)\s*(?:是|为|有|约|大概|:|：)?\s*(\d+(?:\.\d+)?)\s*(cm|厘米|公分|mm|毫米|m|米)?") {
        if let Some(caps) = re.captures(content) {
            if let Ok(value) = caps[1].parse::<f64>() {
                let unit = caps.get(2).map(|m| m.as_str().to_lowercase()).unwrap_or_else(|| "cm".into());
                let factor = match unit.as_str() {
                    "mm" | "毫米" => 0.1,
                    "m" | "米" => 100.0,
                    _ => 1.0,
                };
                height = Some(value * factor);
            }
        }
    }
    if weight.is_some() || height.is_some() {
        let mut draft = RecordDraft::new("growth", date, time);
        draft.weight_kg = weight;
        draft.height_cm = height;
        drafts.push(draft);
    }

    // ---- Milk volume ----
    let mut amount: Option<f64> = None;
    if let Ok(re) = Regex::new(r"(?i)(?:奶量|喝奶量|喝奶粉|喝母乳|吃奶粉|吃母乳|配方奶粉|配方奶|瓶喂奶|喝奶|吃奶|喂奶|瓶喂|母乳|奶粉|奶)\s*(?:是|为|有|约|大概|了|:|：)?\s*(\d+(?:\.\d+)?)\s*(ml|毫升|cc|升|l)?") {
        if let Some(caps) = re.captures(content) {
            let unit = caps.get(2).map(|m| m.as_str().to_lowercase());
            let end = caps.get(0).map(|m| m.end()).unwrap_or(0);
            let following = content[end..].trim_start();
            let looks_like_count = unit.is_none()
                && (following.starts_with('次') || following.starts_with('顿') || following.starts_with('回') || following.starts_with('勺'));
            let looks_like_duration = unit.is_none()
                && (following.starts_with("min") || following.starts_with("分钟") || following.starts_with("分"));
            if !looks_like_count && !looks_like_duration {
                if let Ok(value) = caps[1].parse::<f64>() {
                    let factor = match unit.as_deref() {
                        Some("l") | Some("升") => 1000.0,
                        _ => 1.0,
                    };
                    amount = Some(value * factor);
                }
            }
        }
    }
    if amount.is_none() {
        if let Ok(re) = Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*(ml|毫升|cc)\s*(?:的)?奶") {
            if let Some(caps) = re.captures(content) {
                if let Ok(value) = caps[1].parse::<f64>() {
                    amount = Some(value);
                }
            }
        }
    }
    // ---- Breastfeeding (亲喂): minutes + optional left/right/both side ----
    let mut nurse_min: Option<f64> = None;
    if let Ok(re) = Regex::new(r"(?i)(?:亲喂|胸喂|亲哺|直接喂奶|亲喂奶)\s*(?:了|是|为|有|约|大概|:|：|,)*\s*(\d+(?:\.\d+)?)\s*(min(?:ute)?s?|分钟|分)?") {
        if let Some(caps) = re.captures(content) {
            let unit = caps.get(2).map(|m| m.as_str().to_ascii_lowercase());
            let end = caps.get(0).map(|m| m.end()).unwrap_or(0);
            let following = content[end..].trim_start();
            let looks_like_count = unit.is_none()
                && (following.starts_with('次') || following.starts_with('顿') || following.starts_with('回'));
            let looks_like_volume = unit.is_none() && (following.starts_with("ml") || following.starts_with("毫升"));
            let looks_like_duration = unit.is_none()
                && (following.starts_with("min") || following.starts_with("分钟") || following.starts_with("分"));
            if !looks_like_count && !looks_like_volume && !looks_like_duration {
                if let Ok(value) = caps[1].parse::<f64>() {
                    nurse_min = Some(value);
                }
            }
        }
    }
    if amount.is_some() || nurse_min.is_some() {
        let mut draft = RecordDraft::new("feeding", date, time);
        draft.amount_ml = amount;
        draft.nurse_min = nurse_min;
        draft.side = if nurse_min.is_some() { parse_feeding_side(content).map(str::to_string) } else { None };
        drafts.push(draft);
    }

    // ---- Diaper: pee / poop counts ----
    let count_token = r"([0-9]+|[一二两三四五六七八九十]+)";
    let connector = r"\s*(?:(?:了|有|次数?|共|约|:|：)\s*)*";
    let mut pee: Option<i64> = None;
    let mut poop: Option<i64> = None;
    if let Ok(re) = Regex::new(&format!(r"(?:小便|尿尿|排尿|尿了|尿){connector}{count_token}\s*(?:次|回|泡|趟)?")) {
        if let Some(caps) = re.captures(content) {
            pee = parse_count_value(&caps[1]);
        }
    }
    if let Ok(re) = Regex::new(&format!(r"(?:大便|便便|拉臭臭|臭臭|排便|拉屎|拉了){connector}{count_token}\s*(?:次|回|泡|趟)?")) {
        if let Some(caps) = re.captures(content) {
            poop = parse_count_value(&caps[1]);
        }
    }
    if pee.is_some() || poop.is_some() {
        let mut draft = RecordDraft::new("diaper", date, time);
        draft.pee_count = pee;
        draft.poop_count = poop;
        drafts.push(draft);
    }

    // ---- Medication ----
    if let Ok(re) = Regex::new(r"(?:吃药了?|服药|用药|喂药|服用)\s*(?:了|:|：|,)*\s*(.+)$") {
        if let Some(caps) = re.captures(content) {
            let tail_raw = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            if let Some((name, dose)) = parse_medication_tail(tail_raw) {
                let mut draft = RecordDraft::new("medication", date, time);
                draft.med_name = Some(name);
                draft.dose = dose;
                drafts.push(draft);
            }
        }
    }

    // For a diaper-only message, everything left after the counts/time/date is a
    // genuine free-text note (e.g.「量多 黄色，微量奶瓣」). Do not attach leftovers
    // when other record kinds are present in the same sentence.
    if drafts.len() == 1 && drafts[0].kind == "diaper" {
        if let Some(note) = extract_diaper_note(content) { drafts[0].note = Some(note); }
    }

    // Bare medicine phrases are common in practice:「甘氨酸亚铁 1ml」.
    // If no other record type matched and the text has a medicine-like name +
    // dose unit, treat it as a medication record too (same date/time parsing).
    if drafts.is_empty() {
        if let Some((name, Some(dose))) = parse_medication_tail(content) {
            if looks_like_bare_medication_name(&name) {
                let mut draft = RecordDraft::new("medication", date, time);
                draft.med_name = Some(name);
                draft.dose = Some(dose);
                drafts.push(draft);
            }
        }
    }

    drafts
}


/// Leftover description after removing diaper counts/date/time words. Example:
/// 「大便 1，量多 黄色，微量奶瓣」→「量多 黄色,微量奶瓣」.
fn extract_diaper_note(content: &str) -> Option<String> {
    let count_token = r"([0-9]+|[一二两三四五六七八九十]+)";
    let connector = r"\s*(?:(?:了|有|次数?|共|约|:|：)\s*)*";
    let mut residue = content.to_string();
    for pattern in [
        format!(r"(?:小便|尿尿|排尿|尿了|尿){connector}{count_token}\s*(?:次|回|泡|趟)?"),
        format!(r"(?:大便|便便|拉臭臭|臭臭|排便|拉屎|拉了){connector}{count_token}\s*(?:次|回|泡|趟)?"),
    ] {
        if let Ok(re) = Regex::new(&pattern) { residue = re.replace_all(&residue, " ").into_owned(); }
    }
    for word in ["今天", "今日", "昨天", "昨日", "前天", "早上", "上午", "中午", "下午", "晚上", "凌晨", "备注", "备注:", "备注："] {
        residue = residue.replace(word, " ");
    }
    for pattern in [
        r"\d{4}[-/.]\d{1,2}[-/.]\d{1,2}", r"\d{1,2}月\d{1,2}[日号]?",
        r"星期[一二三四五六日天]", r"[0-2]?\d:[0-5]\d", r"[0-2]?\d点(?:[0-5]?\d分?)?",
    ] {
        if let Ok(re) = Regex::new(pattern) { residue = re.replace_all(&residue, " ").into_owned(); }
    }
    let cleaned = residue.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = cleaned.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '。' | ';' | '；' | ':' | '：' | '!' | '！' | '?' | '？' | '-' | '—' | '、' | '~' | '～' | '(' | '（' | ')' | '）')).to_string();
    if cleaned.is_empty() || cleaned.chars().all(|c| c.is_ascii_punctuation() || c.is_whitespace()) { None } else { Some(cleaned) }
}


fn looks_like_bare_medication_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    if lower.chars().count() > 30 { return false; }
    ["药", "维生素", "d3", "dha", "ad", "益生菌", "益生元", "亚铁", "铁", "钙", "锌", "布洛芬", "蒙脱石", "妈咪爱", "思密达", "美林", "泰诺林", "伊可新", "鱼肝油", "乳铁蛋白", "口服液", "混悬液", "颗粒", "滴剂", "胶囊", "片", "散", "糖浆"]
        .iter()
        .any(|keyword| lower.contains(keyword))
}

fn canonical_med_name(name: &str) -> String {
    let trimmed = name.trim();
    match trimmed.to_lowercase().as_str() {
        "d3" | "vd3" | "维生素d" | "维生素d3" => "维生素D3".to_string(),
        "probiotic" | "益生菌" => "益生菌".to_string(),
        _ => trimmed.to_string(),
    }
}


/// Left / right / both side for a nursing record. Only called when 亲喂 was
/// already detected, so a bare “左” elsewhere cannot create a false match.
fn parse_feeding_side(content: &str) -> Option<&'static str> {
    let lower = content.to_lowercase();
    if ["双侧", "两边", "两侧", "左右", "双乳", "both"].iter().any(|word| lower.contains(word)) {
        return Some("both");
    }
    if ["左侧", "左边", "左乳", "左", "left"].iter().any(|word| lower.contains(word)) {
        return Some("left");
    }
    if ["右侧", "右边", "右乳", "右", "right"].iter().any(|word| lower.contains(word)) {
        return Some("right");
    }
    None
}

fn parse_medication_tail(tail_raw: &str) -> Option<(String, Option<String>)> {
    // Stop at a separator, sentence end, or the next metric keyword.
    let mut tail = tail_raw
        .split(|c: char| matches!(c, ',' | ';' | '.'))
        .next()
        .unwrap_or(tail_raw)
        .trim()
        .to_string();
    let lower = tail.to_lowercase();
    let mut cut: Option<usize> = None;
    for keyword in ["体重", "称重", "身高", "身长", "奶量", "喝奶", "吃奶", "喂奶", "配方奶", "小便", "尿尿", "大便", "便便", "拉臭臭", "排便"] {
        if let Some(idx) = lower.find(keyword) {
            cut = Some(cut.map(|current| current.min(idx)).unwrap_or(idx));
        }
    }
    if let Some(idx) = cut {
        tail = tail[..idx].trim().to_string();
    }
    // The time/date was already extracted for recorded_at. Strip it from the
    // medicine tail so 「吃药，d3 10:48」 becomes name=d3 and time=10:48.
    for pattern in [
        r"(?:今天|今日|昨天|昨日|前天)?\s*(?:早上|上午|中午|下午|晚上|夜里|凌晨)?\s*(?:[01]?\d|2[0-3]):[0-5]\d",
        r"(?:早上|上午|中午|下午|晚上|夜里|凌晨)?\s*(?:[01]?\d|2[0-3])点(?:[0-5]?\d分?)?",
        r"\d{4}[-/.]\d{1,2}[-/.]\d{1,2}|\d{1,2}月\d{1,2}[日号]?",
    ] {
        if let Ok(re) = Regex::new(pattern) {
            tail = re.replace_all(&tail, " ").to_string();
        }
    }
    tail = tail.split_whitespace().collect::<Vec<_>>().join(" ");
    tail = tail.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '.' | '!' | '?' | '~')).to_string();
    if tail.is_empty() {
        return None;
    }
    tail = canonical_med_name(&tail);
    // "维生素D 1滴", "布洛芬混悬液5ml", "维生素D3 400IU"
    let dose_unit = r"(?:毫克|毫升|国际单位|mg|ml|μg|ug|iu|g|滴|粒|片|袋|支|喷|揿|勺|克|单位|包|丸|颗|匙)";
    if let Ok(re) = Regex::new(&format!(r"(?i)^(.*?\S)\s*(\d+(?:\.\d+)?\s*{dose_unit})$")) {
        if let Some(caps) = re.captures(&tail) {
            let name = canonical_med_name(&caps[1]);
            let dose = caps[2].trim().to_string();
            if !name.is_empty() {
                return Some((name, Some(dose)));
            }
        }
    }

    // "维生素D 1" (a bare trailing number is treated as a dose)
    let tokens: Vec<&str> = tail.split_whitespace().collect();
    if tokens.len() >= 2 {
        let last = tokens[tokens.len() - 1];
        if Regex::new(r"^\d+(?:\.\d+)?$").unwrap().is_match(last) {
            return Some((canonical_med_name(&tokens[..tokens.len() - 1].join(" ")), Some(last.to_string())));
        }
    }

    Some((tail, None))
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 20).unwrap()
    }

    fn drafts(command: ParsedCommand) -> Vec<RecordDraft> {
        match command {
            ParsedCommand::Add { drafts } => drafts,
            other => panic!("expected Add, got {other:?}"),
        }
    }

    #[test]
    fn parses_growth_weight_and_height_together() {
        let parsed = drafts(parse_command("记录 体重8.4kg 身高68cm", today()));
        assert_eq!(parsed.len(), 1);
        let growth = &parsed[0];
        assert_eq!(growth.kind, "growth");
        assert!((growth.weight_kg.unwrap() - 8.4).abs() < 1e-9);
        assert!((growth.height_cm.unwrap() - 68.0).abs() < 1e-9);
        assert_eq!(growth.date, today());
    }

    #[test]
    fn parses_three_categories_in_one_sentence() {
        let parsed = drafts(parse_command("今天奶量480ml，大便2次，小便6次", today()));
        // Feeding becomes one draft; pee + poop counts are merged into one diaper draft.
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].kind, "feeding");
        assert_eq!(parsed[0].amount_ml, Some(480.0));
        assert_eq!(parsed[1].kind, "diaper");
        assert_eq!(parsed[1].poop_count, Some(2));
        assert_eq!(parsed[1].pee_count, Some(6));
        assert_eq!(parsed[1].weight_kg, None);
    }

    #[test]
    fn supports_medication_dose() {
        let parsed = drafts(parse_command("吃药 维生素D3 1滴", today()));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, "medication");
        assert_eq!(parsed[0].med_name.as_deref(), Some("维生素D3"));
        assert_eq!(parsed[0].dose.as_deref(), Some("1滴"));
    }

    #[test]
    fn converts_units() {
        let parsed = drafts(parse_command("体重16斤 身高0.68m 奶量0.5L", today()));
        // Weight + height share one growth draft; milk is the second draft.
        assert_eq!(parsed.len(), 2);
        assert!((parsed[0].weight_kg.unwrap() - 8.0).abs() < 1e-9);
        assert!((parsed[0].height_cm.unwrap() - 68.0).abs() < 1e-9);
        assert!((parsed[1].amount_ml.unwrap() - 500.0).abs() < 1e-9);
    }

    #[test]
    fn understands_chinese_counts() {
        let parsed = drafts(parse_command("大便两次，小便三次", today()));
        let diaper = parsed.iter().find(|d| d.kind == "diaper").unwrap();
        assert_eq!(diaper.poop_count, Some(2));
        assert_eq!(diaper.pee_count, Some(3));
    }

    #[test]
    fn counts_are_not_milk_amounts() {
        let command = parse_command("喝奶3次", today());
        assert!(!matches!(command, ParsedCommand::Add { .. }), "got {command:?}");
    }

    #[test]
    fn parses_time_and_relative_date() {
        let parsed = drafts(parse_command("昨天 8:30 奶量 180ml", today()));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].date, NaiveDate::from_ymd_opt(2026, 12, 19).unwrap());
        assert_eq!(parsed[0].time, NaiveTime::from_hms_opt(8, 30, 0));
        assert_eq!(parsed[0].amount_ml, Some(180.0));
    }

    #[test]
    fn parses_queries() {
        assert_eq!(parse_command("查看今天", today()), ParsedCommand::QueryDate { date: today() });
        assert_eq!(parse_command("昨天怎么样", today()), ParsedCommand::QueryDate { date: NaiveDate::from_ymd_opt(2026, 12, 19).unwrap() });
        assert_eq!(parse_command("最近7天", today()), ParsedCommand::QueryRange {
            start: NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(),
            end: today(),
            label: "近7天".into(),
        });
        assert_eq!(parse_command("本月汇总", today()), ParsedCommand::QueryRange {
            start: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            end: today(),
            label: "本月".into(),
        });
        assert_eq!(parse_command("成长趋势", today()), ParsedCommand::Growth);
    }

    #[test]
    fn understands_average_milk_questions() {
        let t = today();
        let seven_start = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        assert_eq!(parse_command("平均吃奶量", t), ParsedCommand::MilkAverage { start: seven_start, end: t, label: "近7天".into() });
        assert_eq!(parse_command("平均奶量", t), ParsedCommand::MilkAverage { start: seven_start, end: t, label: "近7天".into() });
        assert_eq!(parse_command("今天平均奶量多少", t), ParsedCommand::MilkAverage { start: t, end: t, label: String::new() });
        assert_eq!(parse_command("昨天平均奶量", t), ParsedCommand::MilkAverage { start: NaiveDate::from_ymd_opt(2026, 12, 19).unwrap(), end: NaiveDate::from_ymd_opt(2026, 12, 19).unwrap(), label: String::new() });
        assert_eq!(parse_command("最近7天平均吃奶量", t), ParsedCommand::MilkAverage { start: NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(), end: t, label: "近7天".into() });
        assert_eq!(parse_command("本月平均奶量", t), ParsedCommand::MilkAverage { start: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(), end: t, label: "本月".into() });
        assert_eq!(parse_command("平均多久吃一次奶", t), ParsedCommand::LastFeed);
    }

    #[test]
    fn queries_are_not_misread_as_records() {
        assert_eq!(parse_command("今天大便几次", today()), ParsedCommand::DailyMetric { date: today(), metric: "poop".into() });
        assert_eq!(parse_command("今天奶量多少", today()), ParsedCommand::DailyMetric { date: today(), metric: "feeding".into() });
        assert_eq!(parse_command("查看 2026-12-18 的记录", today()), ParsedCommand::QueryDate {
            date: NaiveDate::from_ymd_opt(2026, 12, 18).unwrap(),
        });
    }



    #[test]
    fn focused_metric_questions_are_detected_for_short_answers() {
        let t = today();
        assert_eq!(parse_command("小便几次了", t), ParsedCommand::DailyMetric { date: t, metric: "pee".into() });
        assert_eq!(parse_command("大便几次了", t), ParsedCommand::DailyMetric { date: t, metric: "poop".into() });
        assert_eq!(parse_command("昨天大便几次", t), ParsedCommand::DailyMetric { date: NaiveDate::from_ymd_opt(2026, 12, 19).unwrap(), metric: "poop".into() });
        assert_eq!(parse_command("吃过什么药了", t), ParsedCommand::DailyMetric { date: t, metric: "medication".into() });
        assert_eq!(parse_command("今天量了多少奶", t), ParsedCommand::DailyMetric { date: t, metric: "feeding".into() });
        assert_eq!(parse_command("今天体重多少", t), ParsedCommand::DailyMetric { date: t, metric: "weight".into() });
        assert_eq!(parse_command("身高多少", t), ParsedCommand::DailyMetric { date: t, metric: "height".into() });
        assert_eq!(parse_command("大小便几次", t), ParsedCommand::DailyMetric { date: t, metric: "diaper".into() });
        assert_eq!(parse_command("身高体重多少", t), ParsedCommand::DailyMetric { date: t, metric: "body".into() });
        assert_eq!(parse_command("查看今天", t), ParsedCommand::QueryDate { date: t });
        assert_eq!(parse_command("最近7天大便几次", t), ParsedCommand::QueryRange {
            start: NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(), end: t, label: "近7天".into(),
        });
    }

    #[test]
    fn parses_reminder_commands() {
        let t = today();
        assert_eq!(parse_command("30min 后提醒我温奶", t), ParsedCommand::ReminderSet { seconds: 1800, label: "温奶".into() });
        assert_eq!(parse_command("30分钟后提醒我吃药", t), ParsedCommand::ReminderSet { seconds: 1800, label: "吃药".into() });
        assert_eq!(parse_command("半小时后提醒我温奶", t), ParsedCommand::ReminderSet { seconds: 1800, label: "温奶".into() });
        assert_eq!(parse_command("1小时后提醒我吃药", t), ParsedCommand::ReminderSet { seconds: 3600, label: "吃药".into() });
        assert_eq!(parse_command("1.5小时后提醒我喂奶", t), ParsedCommand::ReminderSet { seconds: 5400, label: "喂奶".into() });
        assert_eq!(parse_command("提醒我30分钟后温奶", t), ParsedCommand::ReminderSet { seconds: 1800, label: "温奶".into() });
        assert_eq!(parse_command("30min后提醒我温奶，开始倒计时", t), ParsedCommand::ReminderSet { seconds: 1800, label: "温奶".into() });
        assert_eq!(parse_command("我的提醒", t), ParsedCommand::ReminderList);
        assert_eq!(parse_command("查看我的提醒", t), ParsedCommand::ReminderList);
        assert_eq!(parse_command("取消提醒 3", t), ParsedCommand::ReminderCancel { id: Some(3) });
        assert_eq!(parse_command("取消提醒", t), ParsedCommand::ReminderCancel { id: None });
        assert_eq!(parse_command("明天早上8点提醒我吃药", t), ParsedCommand::ReminderAt {
            date: Some(NaiveDate::from_ymd_opt(2026, 12, 21).unwrap()), hour: 8, minute: 0, label: "吃药".into(),
        });
        assert_eq!(parse_command("今晚8点提醒我温奶", t), ParsedCommand::ReminderAt {
            date: Some(t), hour: 20, minute: 0, label: "温奶".into(),
        });
        assert_eq!(parse_command("明早7:30提醒我吃药", t), ParsedCommand::ReminderAt {
            date: Some(NaiveDate::from_ymd_opt(2026, 12, 21).unwrap()), hour: 7, minute: 30, label: "吃药".into(),
        });
        assert_eq!(parse_command("每天20:00提醒我吃维生素D3", t), ParsedCommand::ReminderDaily { hour: 20, minute: 0, label: "吃维生素D3".into() });
        assert_eq!(parse_command("推迟10分钟", t), ParsedCommand::ReminderSnooze { seconds: 600 });
        assert_eq!(parse_command("延后半小时", t), ParsedCommand::ReminderSnooze { seconds: 1800 });
        assert_eq!(parse_command("30分钟后提醒我", t), ParsedCommand::Unknown);
        assert_eq!(parse_command("提醒我温奶", t), ParsedCommand::Unknown);
    }

    #[test]
    fn casual_questions_do_not_trigger_today_report() {
        for phrase in [
            "现在90都喝不到了？", "今天吃什么？", "今天天气怎么样", "最近好累", "这个多少钱",
            "宝宝今天吃什么", "你干嘛呢？", "最近怎么样才可以睡久一点", "今天星期几", "在吗",
        ] {
            assert_eq!(parse_command(phrase, today()), ParsedCommand::Unknown, "{phrase}");
        }
        // Real diary questions still work (subject + question word, or date-only).
        assert_eq!(parse_command("今天大便几次", today()), ParsedCommand::DailyMetric { date: today(), metric: "poop".into() });
        assert_eq!(parse_command("宝宝今天吃奶了吗", today()), ParsedCommand::DailyMetric { date: today(), metric: "feeding".into() });
        assert_eq!(parse_command("昨天怎么样", today()), ParsedCommand::QueryDate { date: NaiveDate::from_ymd_opt(2026, 12, 19).unwrap() });
        assert_eq!(parse_command("最近宝宝怎么样", today()), ParsedCommand::QueryRange {
            start: NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(), end: today(), label: "近7天".into(),
        });
    }

    #[test]
    fn understands_last_feed_and_milk_summary_phrases() {
        let t = today();
        for phrase in [
            "距离上次喝奶多久了",
            "距离上次喝奶多久了提醒",
            "吃饭多久了",
            "多久没喝奶了",
            "上次喂奶是什么时候",
            "上次喝奶",
            "离上次喝奶多长时间了",
            "距上顿奶多久了",
            "上次吃奶时间",
        ] {
            assert_eq!(parse_command(phrase, t), ParsedCommand::LastFeed, "{phrase}");
        }
        for phrase in ["今日奶量", "今天奶量", "今天奶量呢", "今日喂养"] {
            assert_eq!(parse_command(phrase, t), ParsedCommand::DailyMetric { date: t, metric: "feeding".into() }, "{phrase}");
        }
        assert_eq!(parse_command("今日奶量多少", t), ParsedCommand::DailyMetric { date: t, metric: "feeding".into() });
        let today_feed = drafts(parse_command("今日奶量180ml", t));
        assert_eq!(today_feed.len(), 1);
        assert_eq!(today_feed[0].kind, "feeding");
        assert_eq!(today_feed[0].amount_ml, Some(180.0));
        let last_feed = drafts(parse_command("上次喝奶180ml", t));
        assert_eq!(last_feed.len(), 1);
        assert_eq!(last_feed[0].kind, "feeding");
        assert_eq!(last_feed[0].amount_ml, Some(180.0));
        // A medication-time question is not a feeding-time question.
        assert_ne!(parse_command("吃药多久了", t), ParsedCommand::LastFeed);
    }

    #[test]
    fn binding_help_and_unbind() {
        assert_eq!(parse_command("绑定 123456", today()), ParsedCommand::Bind("123456".into()));
        assert_eq!(parse_command("配对123456", today()), ParsedCommand::Bind("123456".into()));
        assert_eq!(parse_command("解绑", today()), ParsedCommand::Unbind);
        assert_eq!(parse_command("帮助", today()), ParsedCommand::Help);
        assert_eq!(parse_command("HELP", today()), ParsedCommand::Help);
    }


    #[test]
    fn bare_medicine_name_with_dose_is_recorded_without_yao_verb() {
        let t = today();
        for phrase in ["氨基酸亚铁 1ml", "甘氨酸亚铁1ml", "维生素D3 1滴", "益生菌 1袋"] {
            let parsed = drafts(parse_command(phrase, t));
            assert_eq!(parsed.len(), 1, "{phrase}");
            assert_eq!(parsed[0].kind, "medication", "{phrase}");
            assert!(parsed[0].dose.is_some(), "{phrase}");
            assert_eq!(parsed[0].date, t, "{phrase}");
        }
        let timed = drafts(parse_command("12:19 氨基酸亚铁 1ml", t));
        assert_eq!(timed[0].time, NaiveTime::from_hms_opt(12, 19, 0));
        assert_eq!(timed[0].med_name.as_deref(), Some("氨基酸亚铁"));
        assert_eq!(timed[0].dose.as_deref(), Some("1ml"));
        assert_eq!(parse_command("喝水100ml", t), ParsedCommand::Unknown, "bare water must not become medicine");
    }

    #[test]
    fn colloquial_medication_with_punctuation_and_time() {
        for phrase in ["吃药， d3 10:48", "吃药：d3 10:48", "吃药,d3 10:48", "吃药 d3 10:48", "吃药 d3 10点48分"] {
            let parsed = drafts(parse_command(phrase, today()));
            let med = parsed.iter().find(|draft| draft.kind == "medication").unwrap_or_else(|| panic!("{phrase}"));
            assert_eq!(med.med_name.as_deref(), Some("维生素D3"), "{phrase}");
            assert_eq!(med.dose, None, "{phrase}");
            assert_eq!(med.time, NaiveTime::from_hms_opt(10, 48, 0), "{phrase}");
            assert_eq!(med.date, today(), "{phrase}");
        }
        let parsed = drafts(parse_command("吃药，d3 1滴 10:48", today()));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, "medication");
        assert_eq!(parsed[0].med_name.as_deref(), Some("维生素D3"));
        assert_eq!(parsed[0].dose.as_deref(), Some("1滴"));
        assert_eq!(parsed[0].time, NaiveTime::from_hms_opt(10, 48, 0));
    }

    #[test]
    fn forced_record_overrides_question_words() {
        let parsed = drafts(parse_command("记录 今天情况：体重8.2kg 身高66.5cm", today()));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, "growth");
    }

    #[test]
    fn normalizes_fullwidth_characters() {
        let parsed = drafts(parse_command("体重８．２ｋｇ　身高６８ｃｍ", today()));
        assert_eq!(parsed.len(), 1);
        assert!((parsed[0].weight_kg.unwrap() - 8.2).abs() < 1e-9);
        assert!((parsed[0].height_cm.unwrap() - 68.0).abs() < 1e-9);
    }

    #[test]
    fn understands_ten_and_teens() {
        assert_eq!(parse_count_value("十"), Some(10));
        assert_eq!(parse_count_value("十二"), Some(12));
        assert_eq!(parse_count_value("二十"), Some(20));
        assert_eq!(parse_count_value("两"), Some(2));
        assert_eq!(parse_count_value("多"), None);
    }

    #[test]
    fn unknown_text_stays_unknown() {
        assert_eq!(parse_command("今天天气真好", today()), ParsedCommand::Unknown);
        assert_eq!(parse_command("你好", today()), ParsedCommand::Unknown);
    }

    #[test]
    fn parses_medication_without_space_and_with_letters() {
        let parsed = drafts(parse_command("吃药 布洛芬混悬液5ml", today()));
        assert_eq!(parsed[0].med_name.as_deref(), Some("布洛芬混悬液"));
        assert_eq!(parsed[0].dose.as_deref(), Some("5ml"));
    }

    #[test]
    fn colloquial_milk_phrases() {
        for phrase in ["奶粉110", "喝奶粉110", "配方奶粉110ml", "母乳110", "瓶喂110ml"] {
            let parsed = drafts(parse_command(phrase, today()));
            assert_eq!(parsed.len(), 1, "{phrase}");
            assert_eq!(parsed[0].kind, "feeding", "{phrase}");
            assert_eq!(parsed[0].amount_ml, Some(110.0), "{phrase}");
        }
        // Without a number, “奶粉” is not turned into a fake record.
        assert!(!matches!(parse_command("奶粉", today()), ParsedCommand::Add { .. }));
    }

    #[test]
    fn milk_after_verb() {
        let parsed = drafts(parse_command("刚才喝了180ml奶", today()));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].amount_ml, Some(180.0));
    }

    #[test]
    fn milk_keyword_with_trailing_fullwidth_time() {
        let parsed = drafts(parse_command("奶粉 50 12：00", today()));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, "feeding");
        assert_eq!(parsed[0].amount_ml, Some(50.0), "奶粉 is a milk keyword");
        assert_eq!(parsed[0].time, NaiveTime::from_hms_opt(12, 0, 0));
        assert_eq!(parsed[0].nurse_min, None);
        assert_eq!(parsed[0].side, None);
    }


    #[test]
    fn diaper_descriptions_become_notes_only_for_a_diaper_record() {
        let t = today();
        let parsed = drafts(parse_command("大便 1，量多 黄色，微量奶瓣", t));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, "diaper");
        assert_eq!(parsed[0].poop_count, Some(1));
        assert_eq!(parsed[0].note.as_deref(), Some("量多 黄色,微量奶瓣"), "{parsed:?}");

        let parsed = drafts(parse_command("昨天 20:39 大便2次 量多 黄色", t));
        assert_eq!(parsed[0].time, Some(NaiveTime::from_hms_opt(20, 39, 0).unwrap()));
        assert_eq!(parsed[0].note.as_deref(), Some("量多 黄色"), "{parsed:?}");

        let mixed = drafts(parse_command("大便1次 体重7.8kg", t));
        assert!(mixed.iter().find(|draft| draft.kind == "diaper").unwrap().note.is_none());
        assert_eq!(parse_command("大便两次，小便三次", t).clone(), ParsedCommand::Add { drafts: drafts(parse_command("大便两次，小便三次", t)) });
    }

    #[test]
    fn parses_medication_edit_commands() {
        let t = today();
        let expected = ParsedCommand::EditMedication {
            date: NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            time: NaiveTime::from_hms_opt(20, 39, 0),
            old_name: "硫酸亚铁".into(),
            new_name: "甘氨酸亚铁".into(),
        };
        assert_eq!(parse_command("修改 12月20日 20:39 硫酸亚铁 更改为甘氨酸亚铁", t), expected);
        assert_eq!(parse_command("把12月20日20:39的硫酸亚铁改成甘氨酸亚铁", t), expected);
        assert_eq!(parse_command("更改 12月20日 20:39 硫酸亚铁 改为甘氨酸亚铁", t), expected);
        assert_eq!(parse_command("把昨天的硫酸亚铁改成甘氨酸亚铁", t), ParsedCommand::EditMedication {
            date: NaiveDate::from_ymd_opt(2026, 12, 19).unwrap(), time: None,
            old_name: "硫酸亚铁".into(), new_name: "甘氨酸亚铁".into(),
        });
    }

    #[test]
    fn nursing_minutes_and_left_right_sides() {
        let cases = [
            ("亲喂 10min", 10.0, None),
            ("亲喂 15 分钟 左侧", 15.0, Some("left")),
            ("亲喂10min右", 10.0, Some("right")),
            ("亲喂 20 min 双侧", 20.0, Some("both")),
            ("亲喂 12分钟 两边", 12.0, Some("both")),
            ("亲喂 8 min 左 11:20", 8.0, Some("left")),
            ("亲喂奶 10min", 10.0, None),
        ];
        for (phrase, minutes, side) in cases {
            let parsed = drafts(parse_command(phrase, today()));
            assert_eq!(parsed.len(), 1, "{phrase}");
            let feed = parsed.iter().find(|draft| draft.kind == "feeding").unwrap_or_else(|| panic!("{phrase}"));
            assert_eq!(feed.nurse_min, Some(minutes), "{phrase}");
            assert_eq!(feed.side.as_deref(), side, "{phrase}");
            assert_eq!(feed.amount_ml, None, "no bottle amount in {phrase}");
        }
        let parsed = drafts(parse_command("亲喂 8 min 左 11:20", today()));
        assert_eq!(parsed[0].time, NaiveTime::from_hms_opt(11, 20, 0));
        assert_eq!(parse_feeding_side("亲喂 10min 左右"), Some("both"));
        assert_eq!(parse_feeding_side("亲喂 10min"), None);
        assert_eq!(parse_command("亲喂", today()), ParsedCommand::Unknown, "no number means no invented record");
    }

    #[test]
    fn milk_and_nursing_can_be_recorded_together() {
        let parsed = drafts(parse_command("奶粉 50 亲喂 10min 左侧 12:00", today()));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, "feeding");
        assert_eq!(parsed[0].amount_ml, Some(50.0));
        assert_eq!(parsed[0].nurse_min, Some(10.0));
        assert_eq!(parsed[0].side.as_deref(), Some("left"));
        assert_eq!(parsed[0].time, NaiveTime::from_hms_opt(12, 0, 0));
    }

    #[test]
    fn age_questions_are_not_today_record_queries() {
        for phrase in ["出生多少天了", "出生几天了", "宝宝多大了", "宝宝几个月了", "几个月了", "宝宝几岁了", "宝宝多少周了", "出生多久了"] {
            assert_eq!(parse_command(phrase, today()), ParsedCommand::Age, "{phrase}");
        }
        // Growth/record questions still behave as before, and unrelated chatter stays unknown.
        assert_ne!(parse_command("宝宝身高多少", today()), ParsedCommand::Age);
        assert_ne!(parse_command("宝宝体重50克", today()), ParsedCommand::Age);
        assert_eq!(parse_command("今天天气真好", today()), ParsedCommand::Unknown);
        assert_ne!(parse_command("记录 出生多少天了", today()), ParsedCommand::Age);
    }

    #[test]
    fn checkup_queries_parse_kind_and_page_without_becoming_records() {
        let today = today();
        let exam = |page| ParsedCommand::Checkups { kind: Some("exam_report".into()), page };
        let record = |page| ParsedCommand::Checkups { kind: Some("medical_record".into()), page };
        let all = |page| ParsedCommand::Checkups { kind: None, page };
        assert_eq!(parse_command("查看检查报告", today), exam(1));
        assert_eq!(parse_command("看看体检报告", today), exam(1));
        assert_eq!(parse_command("查看检查报告 2", today), exam(2));
        assert_eq!(parse_command("查看检查报告2", today), exam(2));
        assert_eq!(parse_command("查看检查报告第 3 页", today), exam(3));
        assert_eq!(parse_command("查看病历", today), record(1));
        assert_eq!(parse_command("查看病例 第2页", today), record(2));
        assert_eq!(parse_command("查看体检档案", today), all(1));
        assert_eq!(parse_command("查看体检档案 2", today), all(2));
        assert_eq!(parse_command("查看病历和检查报告", today), all(1));
        // A date after the query must not be mistaken for the optional page number.
        assert_eq!(parse_command("查看检查报告 2026-12-17", today), exam(1));
        assert!(!matches!(parse_command("记录 检查报告", today), ParsedCommand::Checkups { .. }));
        assert!(!matches!(parse_command("查看今天", today), ParsedCommand::Checkups { .. }));
    }
}