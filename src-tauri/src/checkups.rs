use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use chrono::NaiveDate;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::db::{self, AppError, AppResult};

pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckupFile {
    pub id: i64,
    pub checkup_id: i64,
    pub sha256: String,
    pub original_name: String,
    pub mime: String,
    pub size_bytes: i64,
    pub created_at: String,
    pub sort_order: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckupRecord {
    pub id: i64,
    pub baby_id: i64,
    pub checkup_date: String,
    pub title: String,
    pub checkup_type: String,
    /// "exam_report" = 检查报告, "medical_record" = 病历
    pub record_kind: String,
    pub hospital: String,
    pub department: String,
    pub notes: String,
    pub created_at: String,
    pub updated_at: String,
    pub files: Vec<CheckupFile>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckupFileInput {
    pub sha256: String,
    pub original_name: String,
    pub mime: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckupInput {
    pub id: Option<i64>,
    pub checkup_date: String,
    pub title: String,
    pub checkup_type: String,
    #[serde(default)]
    pub record_kind: String,
    pub hospital: String,
    pub department: String,
    pub notes: String,
    pub files: Vec<CheckupFileInput>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedCheckupFile {
    pub sha256: String,
    pub original_name: String,
    pub mime: String,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckupFilePreview {
    pub data_base64: String,
    pub mime: String,
    pub size_bytes: i64,
    pub original_name: String,
}

pub fn store_dir(data_dir: &Path) -> PathBuf { data_dir.join("checkup-files") }

pub fn blob_path(data_dir: &Path, sha256: &str) -> PathBuf { store_dir(data_dir).join(sha256) }

fn normalize_sha(raw: &str) -> AppResult<String> {
    let sha = raw.trim().to_ascii_lowercase();
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::Validation("附件校验值格式无效。".to_string()));
    }
    Ok(sha)
}

fn clean_name(raw: &str) -> AppResult<String> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let cleaned: String = base.chars().filter(|c| !c.is_control()).take(180).collect();
    if cleaned.is_empty() { return Err(AppError::Validation("附件文件名不能为空。".to_string())); }
    Ok(cleaned)
}

fn extension(name: &str) -> String {
    Path::new(name).extension().and_then(|ext| ext.to_str()).unwrap_or("").to_ascii_lowercase()
}

fn allowed_extension(ext: &str) -> bool {
    matches!(ext, "pdf" | "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "docx" | "xlsx" | "heic" | "heif")
}

fn detect_mime(bytes: &[u8], ext: &str) -> Option<&'static str> {
    if bytes.starts_with(b"%PDF-") { return Some("application/pdf"); }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) { return Some("image/jpeg"); }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") { return Some("image/png"); }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") { return Some("image/gif"); }
    if bytes.starts_with(b"BM") { return Some("image/bmp"); }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" { return Some("image/webp"); }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if matches!(brand, b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1") { return Some("image/heic"); }
    }
    if bytes.starts_with(b"PK\x03\x04") {
        if ext == "docx" { return Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"); }
        if ext == "xlsx" { return Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"); }
    }
    None
}

pub fn import_file(data_dir: &Path, source: &Path) -> Result<StagedCheckupFile, String> {
    let meta = fs::metadata(source).map_err(|err| format!("无法读取附件：{err}"))?;
    if !meta.is_file() { return Err("请选择文件，不支持导入文件夹。".to_string()); }
    if meta.len() == 0 { return Err("这个文件是空文件，无法作为附件。".to_string()); }
    if meta.len() > MAX_FILE_BYTES { return Err(format!("单个附件不能超过 {} MB。", MAX_FILE_BYTES / 1024 / 1024)); }
    let original_name = clean_name(&source.file_name().and_then(|n| n.to_str()).unwrap_or("")).map_err(|e| e.to_string())?;
    let ext = extension(&original_name);
    if !allowed_extension(&ext) { return Err("暂不支持这种附件格式。支持 PDF、JPG、PNG、WebP、GIF、BMP、DOCX、XLSX、HEIC。".to_string()); }
    let bytes = fs::read(source).map_err(|err| format!("读取附件失败：{err}"))?;
    let mime = detect_mime(&bytes, &ext).ok_or_else(|| "文件内容与扩展名不匹配，或不是受支持的附件格式。".to_string())?;
    let sha256 = hex_sha256(&bytes);
    let dir = store_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|err| format!("创建附件目录失败：{err}"))?;
    let dest = dir.join(&sha256);
    if !dest.is_file() {
        let tmp = dir.join(format!(".{sha256}.{}.tmp", std::process::id()));
        fs::write(&tmp, &bytes).map_err(|err| format!("写入附件文件失败：{err}"))?;
        if let Err(err) = fs::rename(&tmp, &dest) {
            let _ = fs::remove_file(&tmp);
            if !dest.is_file() { return Err(format!("保存附件文件失败：{err}")); }
        }
    }
    Ok(StagedCheckupFile { sha256, original_name, mime: mime.to_string(), size_bytes: bytes.len() as i64 })
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn list_files(conn: &Connection, checkup_id: i64) -> AppResult<Vec<CheckupFile>> {
    let mut stmt = conn.prepare("SELECT id, checkup_id, sha256, original_name, mime, size_bytes, created_at, sort_order FROM checkup_files WHERE checkup_id = ?1 ORDER BY sort_order, id")?;
    let rows = stmt.query_map(params![checkup_id], |row| Ok(CheckupFile {
        id: row.get(0)?, checkup_id: row.get(1)?, sha256: row.get(2)?, original_name: row.get(3)?,
        mime: row.get(4)?, size_bytes: row.get(5)?, created_at: row.get(6)?, sort_order: row.get(7)?,
    }))?;
    let mut out = Vec::new();
    for row in rows { out.push(row?); }
    Ok(out)
}

fn record_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CheckupRecord> {
    Ok(CheckupRecord {
        id: row.get(0)?, baby_id: row.get(1)?, checkup_date: row.get(2)?, title: row.get(3)?,
        checkup_type: row.get(4)?, hospital: row.get(5)?, department: row.get(6)?, notes: row.get(7)?,
        created_at: row.get(8)?, updated_at: row.get(9)?, record_kind: row.get(10)?, files: Vec::new(),
    })
}

pub fn get_checkup(conn: &Connection, id: i64) -> AppResult<CheckupRecord> {
    let mut record = conn.query_row("SELECT id, baby_id, checkup_date, title, checkup_type, hospital, department, notes, created_at, updated_at, record_kind FROM checkup_records WHERE id = ?1", params![id], record_from_row).optional()?;
    let Some(mut record) = record.take() else { return Err(AppError::NotFound("找不到这条体检记录。".to_string())); };
    record.files = list_files(conn, record.id)?;
    Ok(record)
}

pub fn list_checkups(conn: &Connection) -> AppResult<Vec<CheckupRecord>> {
    let baby = db::require_baby(conn)?;
    let mut stmt = conn.prepare("SELECT id, baby_id, checkup_date, title, checkup_type, hospital, department, notes, created_at, updated_at, record_kind FROM checkup_records WHERE baby_id = ?1 ORDER BY checkup_date DESC, id DESC")?;
    let mapped = stmt.query_map(params![baby.id], record_from_row)?;
    let mut records = Vec::new();
    for row in mapped { records.push(row?); }
    for record in records.iter_mut() { record.files = list_files(conn, record.id)?; }
    Ok(records)
}

fn clip(value: &str, limit: usize) -> String { value.trim().chars().take(limit).collect() }

pub fn save_checkup(conn: &Connection, data_dir: &Path, input: CheckupInput) -> AppResult<CheckupRecord> {
    let baby = db::require_baby(conn)?;
    let date_text = input.checkup_date.trim();
    NaiveDate::parse_from_str(date_text, "%Y-%m-%d").map_err(|_| AppError::Validation("请选择正确的体检日期。".to_string()))?;
    let title = clip(&input.title, 120);
    if title.is_empty() { return Err(AppError::Validation("请填写体检标题，例如「儿童保健体检」或「血常规」.".to_string())); }
    if input.files.len() > 60 { return Err(AppError::Validation("一次体检最多关联 60 个文件。".to_string())); }
    let checkup_type = clip(&input.checkup_type, 60);
    let hospital = clip(&input.hospital, 80);
    let department = clip(&input.department, 80);
    let notes = clip(&input.notes, 2000);
    let record_kind = match input.record_kind.trim() {
        "medical_record" | "病历" => "medical_record",
        "exam_report" | "检查报告" | "" => "exam_report",
        _ => return Err(AppError::Validation("资料类别只能是「病历」或「检查报告」。".to_string())),
    };
    let now = db::now_string();
    let mut seen = HashSet::new();
    let mut file_rows: Vec<(String, String, String, i64)> = Vec::new();
    for file in &input.files {
        let sha = normalize_sha(&file.sha256)?;
        if !seen.insert(sha.clone()) { return Err(AppError::Validation("同一份附件不能在一次体检里重复添加。".to_string())); }
        let name = clean_name(&file.original_name)?;
        let path = blob_path(data_dir, &sha);
        let size = fs::metadata(&path).map_err(|_| AppError::Validation(format!("附件「{name}」尚未导入到本机附件库，请重新选择文件。")))?.len();
        if size == 0 || size > MAX_FILE_BYTES { return Err(AppError::Validation("附件大小异常。".to_string())); }
        let mime = clean_mime(&file.mime, &name)?;
        file_rows.push((sha, name, mime, size as i64));
    }
    let tx = conn.unchecked_transaction()?;
    let id = if let Some(id) = input.id {
        let changed = tx.execute("UPDATE checkup_records SET checkup_date=?1, title=?2, checkup_type=?3, hospital=?4, department=?5, notes=?6, record_kind=?7, updated_at=?8 WHERE id=?9 AND baby_id=?10", params![date_text, title, checkup_type, hospital, department, notes, record_kind, now, id, baby.id])?;
        if changed == 0 { return Err(AppError::NotFound("找不到要修改的体检记录。".to_string())); }
        tx.execute("DELETE FROM checkup_files WHERE checkup_id = ?1", params![id])?;
        id
    } else {
        tx.execute("INSERT INTO checkup_records (baby_id, checkup_date, title, checkup_type, hospital, department, notes, record_kind, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)", params![baby.id, date_text, title, checkup_type, hospital, department, notes, record_kind, now])?;
        let id = tx.last_insert_rowid();
        tx.execute("UPDATE checkup_records SET created_at=?1, updated_at=?1 WHERE id=?2", params![now, id])?;
        id
    };
    for (index, (sha, name, mime, size)) in file_rows.iter().enumerate() {
        tx.execute("INSERT INTO checkup_files (checkup_id, sha256, original_name, mime, size_bytes, created_at, sort_order) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![id, sha, name, mime, size, now, index as i64])?;
    }
    tx.commit()?;
    get_checkup(conn, id)
}

fn clean_mime(raw: &str, name: &str) -> AppResult<String> {
    let mime = raw.trim().to_ascii_lowercase();
    match mime.as_str() {
        "application/pdf" | "image/jpeg" | "image/png" | "image/webp" | "image/gif" | "image/bmp" | "image/heic"
        | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Ok(mime),
        _ => {
            let ext = extension(name);
            let guess = match ext.as_str() {
                "pdf" => "application/pdf", "jpg" | "jpeg" => "image/jpeg", "png" => "image/png", "webp" => "image/webp",
                "gif" => "image/gif", "bmp" => "image/bmp", "heic" | "heif" => "image/heic",
                "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                _ => return Err(AppError::Validation("附件类型无效。".to_string())),
            };
            Ok(guess.to_string())
        }
    }
}

pub fn delete_checkup(conn: &Connection, id: i64) -> AppResult<()> {
    let changed = conn.execute("DELETE FROM checkup_records WHERE id = ?1", params![id])?;
    if changed == 0 { return Err(AppError::NotFound("找不到要删除的体检记录。".to_string())); }
    Ok(())
}

/// (sha256, size) pairs referenced by current metadata. Used by cloud blob sync.
pub fn referenced_blobs(conn: &Connection) -> Result<Vec<(String, i64)>, String> {
    let exists: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='checkup_files'", [], |row| row.get(0)).map_err(|e| e.to_string())?;
    if exists == 0 { return Ok(Vec::new()); }
    let mut stmt = conn.prepare("SELECT sha256, MAX(size_bytes) FROM checkup_files GROUP BY sha256").map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows { out.push(row.map_err(|e| e.to_string())?); }
    Ok(out)
}

pub fn read_preview(conn: &Connection, data_dir: &Path, raw_sha: &str) -> Result<CheckupFilePreview, String> {
    let sha = normalize_sha(raw_sha).map_err(|e| e.to_string())?;
    let (mime, original_name, size): (String, String, i64) = conn.query_row(
        "SELECT mime, original_name, size_bytes FROM checkup_files WHERE sha256 = ?1 LIMIT 1",
        params![sha], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(|e| e.to_string())?.ok_or("找不到这个体检附件。")?;
    let path = blob_path(data_dir, &sha);
    let bytes = fs::read(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound { "附件还在同步或本机缺少该文件，请稍后重试；也可以先去「本地 / 服务器存储」点立即同步。".to_string() }
        else { format!("读取附件失败：{err}") }
    })?;
    if bytes.len() as i64 != size { return Err("附件文件大小与记录不一致，已停止预览。".to_string()); }
    Ok(CheckupFilePreview { data_base64: BASE64.encode(&bytes), mime, size_bytes: size, original_name })
}

pub fn export_file(data_dir: &Path, raw_sha: &str, destination: &Path) -> Result<(), String> {
    let sha = normalize_sha(raw_sha).map_err(|e| e.to_string())?;
    let src = blob_path(data_dir, &sha);
    if !src.is_file() { return Err("本机附件库中找不到这个文件；请先同步后再导出。".to_string()); }
    if let Some(parent) = destination.parent() { fs::create_dir_all(parent).map_err(|e| format!("创建导出目录失败：{e}"))?; }
    fs::copy(&src, destination).map(|_| ()).map_err(|e| format!("导出附件失败：{e}"))
}

fn zip_name(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { '_' } else { c }).take(80).collect();
    let cleaned = cleaned.trim().trim_end_matches('.').trim();
    if cleaned.is_empty() { fallback.to_string() } else { cleaned.to_string() }
}

fn unique_name(used: &mut HashSet<String>, raw: &str, fallback: &str) -> String {
    let base = zip_name(raw, fallback);
    if used.insert(base.clone()) { return base; }
    let path = Path::new(&base);
    let stem = path.file_stem().and_then(|v| v.to_str()).unwrap_or("附件");
    let ext = path.extension().and_then(|v| v.to_str()).map(|v| format!(".{v}")).unwrap_or_default();
    for n in 2..9999 { let candidate = format!("{stem} ({n}){ext}"); if used.insert(candidate.clone()) { return candidate; } }
    format!("附件-{}", used.len() + 1)
}

fn csv_escape(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') || value.contains('\r') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else { value.to_string() }
}

pub fn export_all_zip(conn: &Connection, data_dir: &Path, destination: &Path) -> Result<(usize, usize), String> {
    let records = list_checkups(conn).map_err(|e| e.to_string())?;
    if records.is_empty() { return Err("还没有体检记录可导出。".to_string()); }
    if let Some(parent) = destination.parent() { fs::create_dir_all(parent).map_err(|e| format!("创建导出目录失败：{e}"))?; }
    if let Some(ext) = destination.extension().and_then(|v| v.to_str()) { if !ext.eq_ignore_ascii_case("zip") { /* still write a real ZIP; dialog normally adds .zip */ } }
    let file = File::create(destination).map_err(|e| format!("创建体检档案 ZIP 失败：{e}"))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated).unix_permissions(0o644);
    let mut used_folders = HashSet::new();
    let mut csv = String::from("\u{feff}体检日期,类型,标题,医院,科室,备注,文件名,文件大小,校验值\n");
    let mut total_files = 0usize;
    for record in &records {
        let mut folder = format!("{}_{}", record.checkup_date, if record.checkup_type.is_empty() { &record.title } else { &record.checkup_type });
        folder = zip_name(&folder, "体检记录");
        let folder = unique_name(&mut used_folders, &folder, "体检记录");
        let mut used = HashSet::new();
        for file in &record.files {
            let bytes = fs::read(blob_path(data_dir, &file.sha256)).map_err(|err| format!("导出失败：缺少附件「{}」的本地文件（{err}）。请先同步。", file.original_name))?;
            let name = unique_name(&mut used, &file.original_name, "附件");
            zip.start_file(format!("{folder}/{name}"), options).map_err(|e| format!("写入 ZIP 失败：{e}"))?;
            zip.write_all(&bytes).map_err(|e| format!("写入 ZIP 失败：{e}"))?;
            total_files += 1;
            csv.push_str(&format!("{},{},{},{},{},{},{},{},{}\n", csv_escape(&record.checkup_date), csv_escape(&record.checkup_type), csv_escape(&record.title), csv_escape(&record.hospital), csv_escape(&record.department), csv_escape(&record.notes), csv_escape(&file.original_name), file.size_bytes, csv_escape(&file.sha256)));
        }
        if record.files.is_empty() {
            // Keep a note in the manifest even when a visit has no attachment.
            csv.push_str(&format!("{},{},{},{},{},{},,0,\n", csv_escape(&record.checkup_date), csv_escape(&record.checkup_type), csv_escape(&record.title), csv_escape(&record.hospital), csv_escape(&record.department), csv_escape(&record.notes)));
        }
    }
    let readme = format!("宝宝成长记录 · 体检档案导出\n导出时间：{}\n体检记录：{} 条\n附件：{} 个\n\n文件按体检日期与类型分文件夹保存；记录清单.csv 可用 Excel 打开。\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), records.len(), total_files);
    zip.start_file("导出说明.txt", options).map_err(|e| format!("写入 ZIP 失败：{e}"))?;
    zip.write_all(readme.as_bytes()).map_err(|e| format!("写入 ZIP 失败：{e}"))?;
    zip.start_file("记录清单.csv", options).map_err(|e| format!("写入 ZIP 失败：{e}"))?;
    zip.write_all(csv.as_bytes()).map_err(|e| format!("写入 ZIP 失败：{e}"))?;
    zip.finish().map_err(|e| format!("完成 ZIP 失败：{e}"))?;
    Ok((records.len(), total_files))
}

pub fn copy_referenced_to_dir(conn: &Connection, data_dir: &Path, destination: &Path) -> Result<usize, String> {
    let refs = referenced_blobs(conn)?;
    if refs.is_empty() { return Ok(0); }
    fs::create_dir_all(destination).map_err(|e| format!("创建附件备份目录失败：{e}"))?;
    let mut copied = 0usize;
    for (sha, _) in refs {
        let src = blob_path(data_dir, &sha);
        if !src.is_file() { return Err(format!("本地附件仓缺少文件 {sha}，自动备份未完成。")); }
        fs::copy(&src, destination.join(&sha)).map_err(|e| format!("复制附件备份失败：{e}"))?;
        copied += 1;
    }
    Ok(copied)
}


#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn setup() -> (tempfile::TempDir, std::path::PathBuf, Connection) {
        let dir = tempdir().unwrap();
        let data_dir = dir.path().to_path_buf();
        let db_path = data_dir.join("checkups-test.db");
        db::init_db(&db_path).unwrap();
        let conn = db::connect(&db_path).unwrap();
        db::create_baby(&conn, "小满", "2026-11-02", "girl").unwrap();
        (dir, db_path, conn)
    }

    #[test]
    fn checkup_import_save_preview_export_and_delete() {
        let (dir, _db_path, conn) = setup();
        let data_dir = dir.path();
        let source = data_dir.join("血常规报告.pdf");
        let bytes = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n";
        fs::write(&source, bytes).unwrap();
        let staged = import_file(data_dir, &source).unwrap();
        assert_eq!(staged.original_name, "血常规报告.pdf");
        assert_eq!(staged.mime, "application/pdf");
        assert_eq!(staged.size_bytes, bytes.len() as i64);
        assert!(blob_path(data_dir, &staged.sha256).is_file());
        let staged_again = import_file(data_dir, &source).unwrap();
        assert_eq!(staged.sha256, staged_again.sha256);

        let record = save_checkup(&conn, data_dir, CheckupInput {
            id: None, checkup_date: "2026-12-22".into(), title: "满月体检".into(), checkup_type: "儿童保健体检".into(), record_kind: "exam_report".into(),
            hospital: "社区医院".into(), department: "儿保科".into(), notes: "一切正常".into(),
            files: vec![CheckupFileInput { sha256: staged.sha256.clone(), original_name: staged.original_name.clone(), mime: staged.mime.clone() }],
        }).unwrap();
        assert_eq!(record.files.len(), 1);
        assert_eq!(record.record_kind, "exam_report");
        assert_eq!(record.files[0].original_name, "血常规报告.pdf");
        assert_eq!(record.title, "满月体检");
        assert_eq!(list_checkups(&conn).unwrap().len(), 1);

        let preview = read_preview(&conn, data_dir, &staged.sha256).unwrap();
        assert_eq!(preview.mime, "application/pdf");
        assert_eq!(BASE64.decode(preview.data_base64.as_bytes()).unwrap(), bytes);

        let zip_path = data_dir.join("checkup-export.zip");
        let (record_count, file_count) = export_all_zip(&conn, data_dir, &zip_path).unwrap();
        assert_eq!((record_count, file_count), (1, 1));
        let mut archive = zip::ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
        let names: Vec<String> = (0..archive.len()).map(|i| archive.by_index(i).unwrap().name().to_string()).collect();
        assert!(names.iter().any(|name| name == "记录清单.csv"), "{names:?}");
        assert!(names.iter().any(|name| name == "导出说明.txt"), "{names:?}");
        let mut content = Vec::new();
        archive.by_name("2026-12-22_儿童保健体检/血常规报告.pdf").unwrap().read_to_end(&mut content).unwrap();
        assert_eq!(content, bytes);

        let empty = save_checkup(&conn, data_dir, CheckupInput {
            id: Some(record.id), checkup_date: "2026-12-22".into(), title: "满月体检（复查）".into(), checkup_type: "儿童保健体检".into(), record_kind: "medical_record".into(),
            hospital: "社区医院".into(), department: "儿保科".into(), notes: "".into(), files: vec![],
        }).unwrap();
        assert_eq!(empty.title, "满月体检（复查）");
        assert_eq!(empty.record_kind, "medical_record", "record kind is editable");
        assert_eq!(list_checkups(&conn).unwrap()[0].record_kind, "medical_record");
        assert!(empty.files.is_empty());
        let backup_dir = data_dir.join("local-file-backup");
        assert_eq!(copy_referenced_to_dir(&conn, data_dir, &backup_dir).unwrap(), 0);
        delete_checkup(&conn, record.id).unwrap();
        assert!(list_checkups(&conn).unwrap().is_empty());
    }

    #[test]
    fn rejects_unsupported_or_spoofed_attachment() {
        let (dir, _db_path, _conn) = setup();
        let data_dir = dir.path();
        let text = data_dir.join("notes.pdf");
        fs::write(&text, b"not a pdf").unwrap();
        assert!(import_file(data_dir, &text).is_err());
        let executable = data_dir.join("report.exe");
        fs::write(&executable, b"MZ\x90\x00not supported").unwrap();
        assert!(import_file(data_dir, &executable).is_err());
    }
}
