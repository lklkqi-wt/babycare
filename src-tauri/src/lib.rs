mod bot;
mod checkups;
mod cloud;
mod db;
mod diary_json;
mod models;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use rusqlite::Connection;
use tauri::{Emitter, Manager, State};

use bot::official::{validate_config as validate_official_config, OfficialManager};
use bot::server::{validate_config, BotManager};
use bot::service::{self, PendingBind, PendingBindState};
use db::AppError;
use models::*;

#[derive(Clone)]
pub struct AppState {
    pub db_path: PathBuf,
    pub data_dir: PathBuf,
    pub bot: Arc<BotManager>,
    pub official: Arc<OfficialManager>,
    pub pending: PendingBindState,
}

impl AppState {
    fn connect(&self) -> Result<Connection, String> {
        db::connect(&self.db_path).map_err(cmd_err)
    }
}

fn cmd_err(err: AppError) -> String {
    err.to_string()
}

/// Clear the one-time binding code without letting a std::sync guard live in an
/// async command future (which would make that future non-Send).
fn clear_pending_code(state: &AppState) {
    let mut pending = state.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    *pending = None;
}

fn io_other(err: AppError) -> std::io::Error {
    std::io::Error::other(err.to_string())
}

// ---------------------------------------------------------------------------
// Baby + records commands
// ---------------------------------------------------------------------------

#[tauri::command]
fn get_baby(state: State<'_, AppState>) -> Result<Option<Baby>, String> {
    let conn = state.connect()?;
    db::get_baby(&conn).map_err(cmd_err)
}

#[tauri::command]
fn create_baby(state: State<'_, AppState>, name: String, birthday: String, gender: String) -> Result<Baby, String> {
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    let baby = db::create_baby(&conn, &name, &birthday, &gender).map_err(cmd_err)?;
    cloud::notify_local_change();
    Ok(baby)
}

#[tauri::command]
fn update_baby(
    state: State<'_, AppState>,
    id: i64,
    name: String,
    birthday: String,
    gender: String,
) -> Result<Baby, String> {
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    let baby = db::update_baby(&conn, id, &name, &birthday, &gender).map_err(cmd_err)?;
    cloud::notify_local_change();
    Ok(baby)
}

#[tauri::command]
fn get_day(state: State<'_, AppState>, date: String) -> Result<DayData, String> {
    let conn = state.connect()?;
    db::get_day_data(&conn, &date).map_err(cmd_err)
}

#[tauri::command]
fn get_daily_series(state: State<'_, AppState>, start_date: String, end_date: String) -> Result<Vec<DailyPoint>, String> {
    let conn = state.connect()?;
    db::get_daily_series(&conn, &start_date, &end_date).map_err(cmd_err)
}

#[tauri::command]
fn get_growth_records(state: State<'_, AppState>) -> Result<Vec<RecordItem>, String> {
    let conn = state.connect()?;
    db::get_growth_records(&conn).map_err(cmd_err)
}

#[tauri::command]
fn get_last_feeding(state: State<'_, AppState>) -> Result<Option<RecordItem>, String> {
    let conn = state.connect()?;
    db::get_last_feeding(&conn).map_err(cmd_err)
}

#[tauri::command]
fn list_records(
    state: State<'_, AppState>,
    kind: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    search: Option<String>,
) -> Result<Vec<RecordItem>, String> {
    let conn = state.connect()?;
    db::list_records(
        &conn,
        kind.as_deref(),
        start_date.as_deref(),
        end_date.as_deref(),
        search.as_deref(),
    )
    .map_err(cmd_err)
}

#[tauri::command]
fn save_record(state: State<'_, AppState>, input: RecordInput) -> Result<RecordItem, String> {
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    let record = db::save_record(&conn, &input, "manual").map_err(cmd_err)?;
    cloud::notify_local_change();
    Ok(record)
}

#[tauri::command]
fn delete_record(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    db::delete_record(&conn, id).map_err(cmd_err)?;
    cloud::notify_local_change();
    Ok(())
}

#[tauri::command]
fn get_app_info(state: State<'_, AppState>) -> Result<AppInfo, String> {
    let conn = state.connect()?;
    db::get_app_info(&conn, env!("CARGO_PKG_VERSION"), &state.db_path, &state.data_dir).map_err(cmd_err)
}

#[tauri::command]
fn seed_demo_data(state: State<'_, AppState>) -> Result<Baby, String> {
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    let baby = db::seed_demo_data(&conn).map_err(cmd_err)?;
    cloud::notify_local_change();
    Ok(baby)
}

#[tauri::command]
async fn clear_all_data(state: State<'_, AppState>) -> Result<(), String> {
    // Stop both bot providers first so they cannot race with deleting bindings.
    state.bot.stop().await;
    state.official.stop().await;
    clear_pending_code(&state);
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    db::clear_all_data(&conn).map_err(cmd_err)?;
    cloud::notify_local_change();
    Ok(())
}

// ---------------------------------------------------------------------------
// QQ bot commands
// ---------------------------------------------------------------------------

#[tauri::command]
async fn get_bot_overview(state: State<'_, AppState>) -> Result<BotOverview, String> {
    let (config, bindings, logs) = {
        let conn = state.connect()?;
        let config = db::load_bot_config(&conn).map_err(cmd_err)?;
        let bindings = db::list_bindings(&conn, Some(config.mode.as_str())).map_err(cmd_err)?;
        let logs = db::list_bot_logs(&conn, 60).map_err(cmd_err)?;
        (config, bindings, logs)
    };
    let mut status = if config.mode == "official" {
        state.official.status().await
    } else {
        state.bot.status().await
    };
    // In server storage mode the single gateway runs in the server systemd worker.
    // This local manager is intentionally not started, but the Bot page must still
    // show it as connected so「生成绑定码」is available and its code is shared.
    if config.mode == "official" && cloud::load_config(&state.data_dir).map(|settings| settings.mode == "server").unwrap_or(false) {
        status.running = true;
        status.connected_clients = 1;
        status.listening = Some("QQ 官方机器人 · 服务器端 24 小时常驻".to_string());
        status.last_error = None;
    }
    let pending_code = service::pending_code_info(&state.pending);
    Ok(BotOverview {
        config,
        status,
        bindings,
        logs,
        pending_code,
    })
}

#[tauri::command]
async fn save_bot_config(state: State<'_, AppState>, mut config: BotConfig) -> Result<BotStatus, String> {
    if cloud::load_config(&state.data_dir).map(|settings| settings.mode == "server").unwrap_or(false) {
        return Err("服务器存储模式下，QQ 机器人由服务器端 24 小时常驻服务统一运行，桌面端不会也不应再启动另一条连接。如需修改 QQ 连接设置，请先把存储方式切回本地。".to_string());
    }
    config.mode = config.mode.trim().to_ascii_lowercase();
    if !matches!(config.mode.as_str(), "onebot" | "official") {
        return Err("不支持的机器人接入方式。".to_string());
    }
    config.host = config.host.trim().to_string();
    config.access_token = config.access_token.trim().to_string();
    config.official_app_id = config.official_app_id.trim().to_string();
    config.official_app_secret = config.official_app_secret.trim().to_string();

    // Credentials are required when enabling the selected provider, but a
    // disabled official config may be saved with empty fields for later.
    if config.enabled {
        if config.mode == "official" {
            validate_official_config(&config)?;
        } else {
            validate_config(&config)?;
        }
    }

    let (previous_mode, previous_app_id) = {
        let _local_guard = cloud::lock_local_changes();
        let conn = state.connect()?;
        let previous = db::load_bot_config(&conn).map_err(cmd_err)?;
        db::save_bot_config(&conn, &config).map_err(cmd_err)?;
        cloud::notify_local_change();
        (previous.mode, previous.official_app_id)
    };
    if !config.enabled || previous_mode != config.mode || previous_app_id != config.official_app_id {
        clear_pending_code(&state);
    }

    if config.mode == "official" {
        // Only one provider runs at a time.
        let _ = state.bot.stop().await;
        if config.enabled {
            Ok(state
                .official
                .start(state.db_path.clone(), config, state.pending.clone())
                .await)
        } else {
            Ok(state.official.stop().await)
        }
    } else {
        let _ = state.official.stop().await;
        if config.enabled {
            Ok(state
                .bot
                .start(state.db_path.clone(), config, state.pending.clone())
                .await)
        } else {
            Ok(state.bot.stop().await)
        }
    }
}

#[tauri::command]
fn generate_bind_code(state: State<'_, AppState>) -> Result<PendingCodeInfo, String> {
    {
        let conn = state.connect()?;
        db::require_baby(&conn).map_err(cmd_err)?;
    }
    let info = service::generate_bind_code(&state.pending);
    let config = cloud::load_config(&state.data_dir).map_err(|err| {
        let mut guard = state.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
        format!("读取存储模式失败：{err}")
    })?;
    if config.mode == "server" {
        // In server mode the QQ gateway runs in the 24/7 server worker. Share the
        // one-time code with it; if that fails, invalidate the local code too.
        if let Err(err) = cloud::share_bind_code(&state.data_dir, &info.code, &info.expires_at) {
            let mut guard = state.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = None;
            return Err(format!("绑定码生成成功，但同步到服务器失败：{err}"));
        }
        // The worker polls the shared code every 0.8s; give it a moment.
        std::thread::sleep(std::time::Duration::from_millis(900));
    }
    Ok(info)
}

#[tauri::command]
fn remove_bot_binding(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    db::remove_binding(&conn, id).map_err(cmd_err)?;
    cloud::notify_local_change();
    Ok(())
}

#[tauri::command]
fn list_reminders(state: State<'_, AppState>) -> Result<Vec<db::Reminder>, String> {
    let conn = state.connect()?;
    db::list_all_reminders(&conn).map_err(cmd_err)
}

#[tauri::command]
fn cancel_reminder(state: State<'_, AppState>, id: i64) -> Result<bool, String> {
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    let changed = db::cancel_reminder_by_id(&conn, id).map_err(cmd_err)?;
    if changed { cloud::notify_local_change(); }
    Ok(changed)
}

#[tauri::command]
fn snooze_reminder(state: State<'_, AppState>, id: i64, minutes: i64) -> Result<bool, String> {
    if !(1..=7 * 24 * 60).contains(&minutes) { return Err("推迟时间需要在 1 分钟到 7 天之间。".to_string()); }
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    let now = chrono::Local::now();
    let now_naive = now.naive_local();
    let old_due = db::get_reminder(&conn, id).ok().flatten()
        .and_then(|reminder| chrono::NaiveDateTime::parse_from_str(&reminder.due_at, "%Y-%m-%dT%H:%M:%S").ok())
        .unwrap_or(now_naive);
    let due = old_due.max(now_naive) + chrono::Duration::minutes(minutes);
    let text = due.format("%Y-%m-%dT%H:%M:%S").to_string();
    let changed = db::reschedule_reminder(&conn, id, &text).map_err(cmd_err)?;
    if changed { cloud::notify_local_change(); }
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Baby-diary JSON import / export
// ---------------------------------------------------------------------------

#[tauri::command]
fn preview_diary_import(state: State<'_, AppState>, path: String) -> Result<diary_json::DiaryImportPreview, String> {
    let conn = state.connect()?;
    diary_json::preview_import_file(Path::new(&path), &conn).map_err(cmd_err)
}

#[tauri::command]
fn import_diary_file(state: State<'_, AppState>, path: String, mode: String) -> Result<diary_json::DiaryImportResult, String> {
    let _local_guard = cloud::lock_local_changes();
    let mut conn = state.connect()?;
    let result = diary_json::import_diary_file(Path::new(&path), &mut conn, &mode).map_err(cmd_err)?;
    cloud::notify_local_change();
    Ok(result)
}

#[tauri::command]
fn export_diary_file(state: State<'_, AppState>, path: String) -> Result<diary_json::DiaryExportResult, String> {
    let conn = state.connect()?;
    diary_json::export_diary_file(Path::new(&path), &conn).map_err(cmd_err)
}


// ---------------------------------------------------------------------------
// 体检档案（记录 + 内容寻址附件）
// ---------------------------------------------------------------------------

#[tauri::command]
fn list_checkups(state: State<'_, AppState>) -> Result<Vec<checkups::CheckupRecord>, String> {
    let conn = state.connect()?;
    checkups::list_checkups(&conn).map_err(cmd_err)
}

#[tauri::command]
fn save_checkup(state: State<'_, AppState>, input: checkups::CheckupInput) -> Result<checkups::CheckupRecord, String> {
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    let record = checkups::save_checkup(&conn, &state.data_dir, input).map_err(cmd_err)?;
    cloud::notify_local_change();
    Ok(record)
}

#[tauri::command]
fn delete_checkup(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    let _local_guard = cloud::lock_local_changes();
    let conn = state.connect()?;
    checkups::delete_checkup(&conn, id).map_err(cmd_err)?;
    cloud::notify_local_change();
    Ok(())
}

#[tauri::command]
fn import_checkup_file(state: State<'_, AppState>, path: String) -> Result<checkups::StagedCheckupFile, String> {
    checkups::import_file(&state.data_dir, Path::new(&path))
}

#[tauri::command]
fn read_checkup_file(state: State<'_, AppState>, sha256: String) -> Result<checkups::CheckupFilePreview, String> {
    let conn = state.connect()?;
    checkups::read_preview(&conn, &state.data_dir, &sha256)
}

#[tauri::command]
fn export_checkup_file(state: State<'_, AppState>, sha256: String, destination: String) -> Result<(), String> {
    checkups::export_file(&state.data_dir, &sha256, Path::new(&destination))
}

#[tauri::command]
fn export_checkups_zip(state: State<'_, AppState>, destination: String) -> Result<(usize, usize), String> {
    let conn = state.connect()?;
    checkups::export_all_zip(&conn, &state.data_dir, Path::new(&destination))
}

// ---------------------------------------------------------------------------
// Server storage (SSH snapshot sync) commands
// ---------------------------------------------------------------------------

#[tauri::command]
fn get_cloud_status(state: State<'_, AppState>) -> Result<cloud::CloudStatus, String> {
    cloud::status(&state.data_dir, &state.db_path)
}

#[tauri::command]
fn save_cloud_connection(state: State<'_, AppState>, host: String, port: u16, user: String) -> Result<cloud::CloudStatus, String> {
    cloud::save_connection(&state.data_dir, &state.db_path, host, port, user)
}

#[tauri::command]
fn set_cloud_mode(state: State<'_, AppState>, mode: String) -> Result<cloud::CloudStatus, String> {
    cloud::set_mode(&state.data_dir, &state.db_path, &mode)
}

#[tauri::command]
fn test_cloud_connection(state: State<'_, AppState>) -> Result<cloud::CloudRemoteInfo, String> {
    let config = cloud::load_config(&state.data_dir)?;
    cloud::remote_status(&state.data_dir, &config)
}

#[tauri::command]
fn cloud_upload_now(state: State<'_, AppState>, force: bool) -> Result<cloud::CloudTransferInfo, String> {
    cloud::upload_now(&state.data_dir, &state.db_path, force)
}

/// Stop both gateways, replace the local SQLite DB from the server snapshot, then
/// bring the QQ bot back up according to the restored database. If anything fails,
/// the original local data is still in place and the original gateway restarts.
#[tauri::command]
async fn cloud_download_now(state: State<'_, AppState>) -> Result<cloud::CloudPullInfo, String> {
    state.bot.stop().await;
    state.official.stop().await;
    clear_pending_code(&state);
    let data_dir = state.data_dir.clone();
    let db_path = state.db_path.clone();
    let joined = tauri::async_runtime::spawn_blocking(move || cloud::pull_now(&data_dir, &db_path, None)).await;
    let result = match joined {
        Ok(inner) => inner,
        Err(err) => Err(format!("从服务器恢复任务失败：{err}")),
    };
    start_enabled_bot(&state).await;
    result
}

async fn start_enabled_bot(state: &AppState) {
    let conn = match state.connect() {
        Ok(conn) => conn,
        Err(err) => { eprintln!("[baby-growth] restart bot: database unavailable: {err}"); return; }
    };
    let mut config = match db::load_bot_config(&conn) {
        Ok(config) => config,
        Err(err) => { eprintln!("[baby-growth] restart bot: read config failed: {err}"); return; }
    };
    if !config.enabled { return; }
    let has_baby = match db::get_baby(&conn) {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(err) => { eprintln!("[baby-growth] restart bot: read baby failed: {err}"); return; }
    };
    if !has_baby {
        config.enabled = false;
        let _ = db::save_bot_config(&conn, &config);
        return;
    }
    drop(conn);
    let status = if config.mode == "official" {
        state.official.start(state.db_path.clone(), config, state.pending.clone()).await
    } else {
        state.bot.start(state.db_path.clone(), config, state.pending.clone()).await
    };
    if let Some(error) = status.last_error { eprintln!("[baby-growth] restart bot failed: {error}"); }
}

// ---------------------------------------------------------------------------
// App bootstrap
// ---------------------------------------------------------------------------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            eprintln!("[baby-growth] setup: enter");
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|err| std::io::Error::other(format!("无法定位应用数据目录：{err}")))?;
            eprintln!("[baby-growth] setup: data_dir={}", data_dir.display());
            fs::create_dir_all(&data_dir).map_err(|err| {
                std::io::Error::new(err.kind(), format!("无法创建数据目录 {}：{err}", data_dir.display()))
            })?;
            eprintln!("[baby-growth] setup: data dir ready");
            let db_path = data_dir.join("baby-growth.db");
            db::init_db(&db_path).map_err(io_other)?;
            eprintln!("[baby-growth] setup: database ready at {}", db_path.display());
            if let Err(err) = cloud::auto_local_backup(&data_dir, &db_path) {
                eprintln!("[baby-growth] local automatic backup failed: {err}");
            }

            let state = AppState {
                db_path,
                data_dir,
                bot: Arc::new(BotManager::new()),
                official: Arc::new(OfficialManager::new()),
                pending: Arc::new(StdMutex::new(None::<PendingBind>)),
            };
            app.manage(state.clone());

            // In server storage mode: check the server immediately on every app
            // open, upload immediately after local mutations (waiter is awakened by
            // cloud::notify_local_change), and keep a 3s periodic safety sweep.
            let sync_data_dir = state.data_dir.clone();
            let sync_db_path = state.db_path.clone();
            let sync_app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut force_remote_check = true;
                loop {
                    let data_dir = sync_data_dir.clone();
                    let db_path = sync_db_path.clone();
                    let force = force_remote_check;
                    let changed = tauri::async_runtime::spawn_blocking(move || cloud::auto_sync(&data_dir, &db_path, force)).await.unwrap_or(false);
                    force_remote_check = false;
                    if changed {
                        // Let the open page reload immediately after a pull or merge,
                        // instead of waiting for its 10s background refresh tick.
                        let _ = sync_app_handle.emit("cloud-synced", ());
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => {}
                        _ = cloud::wait_for_sync_trigger() => {}
                    }
                }
            });

            // If the bot was left enabled, bring it back up in the background.
            let startup_state = state.clone();
            tauri::async_runtime::spawn(async move {
                // In server storage mode the always-on server-side worker owns the
                // single QQ official gateway connection. Never open a second one here.
                if cloud::load_config(&startup_state.data_dir).map(|settings| settings.mode == "server").unwrap_or(false) {
                    eprintln!("[baby-growth] server storage mode: QQ bot is handled by the 24/7 server worker; local gateway not started");
                    return;
                }
                let conn = match startup_state.connect() {
                    Ok(conn) => conn,
                    Err(err) => {
                        eprintln!("[baby-growth] database unavailable: {err}");
                        return;
                    }
                };
                match db::load_bot_config(&conn) {
                    Ok(mut config) if config.enabled => {
                        // Never auto-start a gateway without a baby profile. This
                        // also heals databases cleared by older builds.
                        let has_baby = match db::get_baby(&conn) {
                            Ok(Some(_)) => true,
                            Ok(None) => false,
                            Err(err) => {
                                eprintln!("[baby-growth] failed to read baby profile: {err}");
                                return;
                            }
                        };
                        if !has_baby {
                            config.enabled = false;
                            if let Err(err) = db::save_bot_config(&conn, &config) {
                                eprintln!("[baby-growth] failed to persist disabled bot state: {err}");
                            }
                            return;
                        }
                        drop(conn);
                        let status = if config.mode == "official" {
                            startup_state
                                .official
                                .start(startup_state.db_path.clone(), config, startup_state.pending.clone())
                                .await
                        } else {
                            startup_state
                                .bot
                                .start(startup_state.db_path.clone(), config, startup_state.pending.clone())
                                .await
                        };
                        if let Some(error) = status.last_error {
                            eprintln!("[baby-growth] QQ bot auto-start failed: {error}");
                        }
                    }
                    Ok(_) => {}
                    Err(err) => eprintln!("[baby-growth] failed to read bot config: {err}"),
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_baby,
            create_baby,
            update_baby,
            get_day,
            get_daily_series,
            get_growth_records,
            get_last_feeding,
            list_records,
            save_record,
            delete_record,
            get_app_info,
            seed_demo_data,
            clear_all_data,
            get_bot_overview,
            save_bot_config,
            generate_bind_code,
            remove_bot_binding,
            list_reminders,
            cancel_reminder,
            snooze_reminder,
            list_checkups,
            save_checkup,
            delete_checkup,
            import_checkup_file,
            read_checkup_file,
            export_checkup_file,
            export_checkups_zip,
            preview_diary_import,
            import_diary_file,
            export_diary_file,
            get_cloud_status,
            save_cloud_connection,
            set_cloud_mode,
            test_cloud_connection,
            cloud_upload_now,
            cloud_download_now,
        ])
        .run(tauri::generate_context!())
        .expect("error while running 宝宝成长记录");
}
