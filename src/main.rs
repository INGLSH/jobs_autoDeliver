//! main.rs —— 无终端单文件 exe 入口
//!
//! 启用 windows_subsystem = "windows"，双击运行不弹出黑框终端；
//! 仅在 exe 同目录维护 boss-deliver.log、boss-deliver.db 与 extension/，
//! 并自动打开本地网页控制台 http://127.0.0.1:8766。

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod bridge;
mod browser;
mod config;
mod db;
mod worker;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, State, WebSocketUpgrade},
    response::{Html, IntoResponse},
    routing::{get, post},
};
use base64::Engine;
use bridge::BrowserBridge;
use config::{
    DeliverConfig, build_search_url, city_display_name, effective_cities, normalize_platform,
    split_keywords,
};
use db::JobDb;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use worker::AppState;

const INDEX_HTML: &str = include_str!("../web/index.html");

#[derive(Deserialize)]
struct LaunchReq {
    browser: String,
    platform: Option<String>,
}

#[derive(Deserialize)]
struct PlatformQuery {
    platform: Option<String>,
}

#[derive(Deserialize)]
struct StartReq {
    mode: String, // "full" | "collect" | "deliver"
    config: DeliverConfig,
    #[serde(default)]
    platforms: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct DeletePendingReq {
    platform: Option<String>,
    scope: String, // "city" | "keyword" | "id"
    city_code: Option<String>,
    keyword: Option<String>,
    id: Option<i64>,
}

#[derive(Deserialize)]
struct ClearDeliveredReq {
    platform: Option<String>,
}

#[derive(Deserialize)]
struct UploadResumeReq {
    filename: String,
    base64: String,
}

async fn api_pending_jobs(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PlatformQuery>,
) -> Json<Value> {
    let cfg = state.db.load_config();
    let platform = normalize_platform(q.platform.as_deref().unwrap_or(&cfg.platform));
    match state.db.list_pending_rows(platform) {
        Ok(rows) => {
            let items: Vec<Value> = rows
                .into_iter()
                .map(|r| {
                    let cname = city_display_name(platform, &cfg, &r.city_code);
                    json!({
                        "id": r.id,
                        "url": r.url,
                        "title": r.title,
                        "company": r.company,
                        "salary": r.salary,
                        "city_code": r.city_code,
                        "city_name": cname,
                        "keyword": r.keyword,
                        "collected_at": r.collected_at,
                        "fail_count": r.fail_count
                    })
                })
                .collect();
            let total = items.len();
            Json(json!({ "ok": true, "platform": platform, "total": total, "jobs": items }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_delete_pending(
    State(state): State<Arc<AppState>>,
    Json(req): Json<DeletePendingReq>,
) -> Json<Value> {
    let cfg = state.db.load_config();
    let platform = normalize_platform(req.platform.as_deref().unwrap_or(&cfg.platform));
    let result = match req.scope.as_str() {
        "city" => state
            .db
            .delete_pending_by_city(platform, req.city_code.as_deref().unwrap_or("")),
        "keyword" => state.db.delete_pending_by_keyword(
            platform,
            req.city_code.as_deref(),
            req.keyword.as_deref().unwrap_or(""),
        ),
        "id" => state
            .db
            .delete_pending_by_id(platform, req.id.unwrap_or(0)),
        _ => Err("不支持的删除范围".to_string()),
    };

    match result {
        Ok(deleted) => {
            state.refresh_counts_for(platform).await;
            state
                .push_log("info", format!("已从待投岗位队列中删除 {} 条记录。", deleted))
                .await;
            Json(json!({ "ok": true, "deleted": deleted }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}
const EXPECTED_EXT_VERSION: &str = "0.3.1";
static EXT_AUTO_RELOAD_ATTEMPTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

async fn ws_upgrade(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.max_message_size(16 * 1024 * 1024)
        .on_upgrade(move |socket| async move {
            let log_state = state.clone();
            let check_state = state.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(450)).await;
                let info = check_state.bridge.call("ext_info", json!({}), 4).await;
                if let Some(ver) = info.get("ext_version").and_then(|v| v.as_str()) {
                    if ver < EXPECTED_EXT_VERSION
                        && !EXT_AUTO_RELOAD_ATTEMPTED
                            .swap(true, std::sync::atomic::Ordering::SeqCst)
                    {
                        check_state
                            .push_log(
                                "info",
                                format!(
                                    "检测到浏览器扩展为旧版（{}），正在自动热重载升级至 {}...",
                                    ver, EXPECTED_EXT_VERSION
                                ),
                            )
                            .await;
                        let _ = check_state
                            .bridge
                            .call("reload_extension", json!({}), 4)
                            .await;
                    }
                }
            });
            state
                .bridge
                .clone()
                .handle_socket(socket, move |msg| {
                    let s = log_state.clone();
                    tokio::spawn(async move {
                        s.push_log("info", msg).await;
                    });
                })
                .await;
        })
}

async fn index_page() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn api_status(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PlatformQuery>,
) -> Json<Value> {
    let mut st = state.status.lock().await.clone();
    if let Some(p) = q.platform.as_deref() {
        let norm = normalize_platform(p);
        let (pending, delivered, delivered_today) = state.db.count_stats(norm);
        st.queue_total = pending;
        st.delivered_total = delivered;
        st.delivered_today = delivered_today;
    }
    let logs: Vec<_> = state.logs.lock().await.iter().cloned().collect();
    Json(json!({
        "connected": state.bridge.is_connected(),
        "env": browser::detect_env_info(),
        "status": st,
        "logs": logs
    }))
}

async fn api_get_config(State(state): State<Arc<AppState>>) -> Json<DeliverConfig> {
    Json(state.db.load_config())
}

async fn api_save_config(
    State(state): State<Arc<AppState>>,
    Json(cfg): Json<DeliverConfig>,
) -> Json<Value> {
    let platform = normalize_platform(&cfg.platform);
    match state.db.save_config(&cfg) {
        Ok(_) => {
            state.refresh_counts_for(platform).await;
            let cities = effective_cities(platform, &cfg);
            let kws = split_keywords(&cfg.keywords);
            let mut preview_urls = Vec::new();
            for c in &cities {
                for kw in &kws {
                    preview_urls.push(build_search_url(platform, &cfg, c, kw));
                }
            }
            Json(json!({ "ok": true, "preview_urls": preview_urls }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_launch_browser(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LaunchReq>,
) -> Json<Value> {
    let platform = normalize_platform(req.platform.as_deref().unwrap_or("boss"));
    let start_url = match platform {
        "liepin" => "https://www.liepin.com/zhaopin/",
        "shixiseng" => "https://www.shixiseng.com/interns",
        "job51" => "https://we.51job.com/pc/search",
        "zhilian" => "https://www.zhaopin.com/sou/jl635/p1",
        "nowcoder" => "https://www.nowcoder.com/jobs/intern/center",
        _ => "https://www.zhipin.com/web/geek/jobs",
    };
    match browser::launch_browser_with_extension(&req.browser, start_url) {
        Ok(msg) => {
            state.push_log("ok", &msg).await;
            Json(json!({ "ok": true, "message": msg }))
        }
        Err(err) => {
            state.push_log("error", &err).await;
            Json(json!({ "ok": false, "error": err }))
        }
    }
}

async fn api_open_ext_folder() -> Json<Value> {
    match browser::extract_embedded_extension() {
        Ok(dir) => {
            browser::open_folder_in_explorer(&dir);
            Json(json!({ "ok": true, "dir": dir.to_string_lossy() }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_upload_resume(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UploadResumeReq>,
) -> Json<Value> {
    let clean_name = Path::new(&req.filename)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("resume.png");
    let raw_b64 = req
        .base64
        .split_once(',')
        .map(|(_, data)| data)
        .unwrap_or(&req.base64);

    match base64::engine::general_purpose::STANDARD.decode(raw_b64) {
        Ok(bytes) => {
            let target = browser::resumes_dir().join(clean_name);
            if let Err(e) = fs::write(&target, bytes) {
                return Json(json!({ "ok": false, "error": format!("保存图片失败: {}", e) }));
            }
            let path_str = target.to_string_lossy().to_string();
            state
                .push_log("ok", format!("已保存图片简历：{}", path_str))
                .await;
            Json(json!({ "ok": true, "path": path_str }))
        }
        Err(e) => Json(json!({ "ok": false, "error": format!("图片解码失败: {}", e) })),
    }
}

async fn api_start(
    State(state): State<Arc<AppState>>,
    Json(req): Json<StartReq>,
) -> Json<Value> {
    if !state.bridge.is_connected() {
        return Json(json!({
            "ok": false,
            "error": "Chrome/Edge 扩展尚未连接，请先启动浏览器或在扩展管理页加载扩展。"
        }));
    }
    {
        let st = state.status.lock().await;
        if st.running {
            return Json(json!({ "ok": false, "error": "已有任务正在运行中。" }));
        }
    }

    let mut cfg = req.config;
    if let Some(plats) = req.platforms
        && !plats.is_empty()
    {
        cfg.selected_platforms = plats;
    }
    let _ = state.db.save_config(&cfg);
    let task_state = state.clone();
    let mode = req.mode;
    tokio::spawn(async move {
        worker::run_job_mode(task_state, cfg, mode).await;
    });

    Json(json!({ "ok": true }))
}

async fn api_pause(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.request_pause();
    Json(json!({ "ok": true }))
}

async fn api_resume(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.request_resume();
    Json(json!({ "ok": true }))
}

async fn api_stop(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.request_stop();
    state.push_log("warn", "已发出停止指令，正在保存并结束当前任务...").await;
    Json(json!({ "ok": true }))
}

async fn api_resolve_verification(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.request_manual_resolved();
    {
        let mut st = state.status.lock().await;
        st.waiting_verification = false;
        st.verification_msg.clear();
    }
    state
        .push_log(
            "ok",
            "已点击「已解决」，将当前岗位标记为投递完成并继续下一个岗位...",
        )
        .await;
    Json(json!({ "ok": true }))
}

async fn api_clear_delivered(
    State(state): State<Arc<AppState>>,
    body: Option<Json<ClearDeliveredReq>>,
) -> Json<Value> {
    let cfg = state.db.load_config();
    let platform = normalize_platform(
        body.as_ref()
            .and_then(|b| b.platform.as_deref())
            .unwrap_or(&cfg.platform),
    );
    match state.db.clear_delivered(platform) {
        Ok(_) => {
            state.refresh_counts_for(platform).await;
            state
                .push_log("info", format!("已清空平台 [{}] 的历史投递去重记录。", platform))
                .await;
            Json(json!({ "ok": true }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

async fn api_shutdown(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.request_stop();
    state.push_log("info", "用户请求退出程序，正在关闭后台服务...").await;
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        std::process::exit(0);
    });
    Json(json!({ "ok": true }))
}

#[tokio::main]
async fn main() {
    let console_url = "http://127.0.0.1:8766";

    // 若已有实例正在运行（8766 端口被占用），直接拉起控制台页面后静默退出
    let web_listener = match tokio::net::TcpListener::bind("127.0.0.1:8766").await {
        Ok(l) => l,
        Err(_) => {
            browser::open_url_in_default_browser(console_url);
            return;
        }
    };

    let ws_listener = match tokio::net::TcpListener::bind("127.0.0.1:8765").await {
        Ok(l) => l,
        Err(_) => {
            return;
        }
    };

    // 1. 自动释放内嵌扩展到 <exe同目录>\extension\
    let _ = browser::extract_embedded_extension();

    // 2. 初始化同目录 SQLite 数据库，并静默迁移旧版去重记录
    let db = match JobDb::open(&browser::db_file_path()) {
        Ok(d) => Arc::new(d),
        Err(_) => return,
    };
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let legacy = PathBuf::from(local)
            .join("BossAutoDeliver")
            .join("data")
            .join("delivered_urls.json");
        db.migrate_legacy_delivered(&legacy);
    }

    let bridge = BrowserBridge::new();
    let state = AppState::new(bridge, db);
    state
        .push_log(
            "info",
            format!(
                "程序已启动（日志文件：{} | 数据库：{}）",
                browser::log_file_path().display(),
                browser::db_file_path().display()
            ),
        )
        .await;

    // 3. 启动 8765 端口供 Chrome/Edge 扩展连接
    let ws_app = Router::new()
        .route("/", get(ws_upgrade))
        .with_state(state.clone());

    tokio::spawn(async move {
        let _ = axum::serve(ws_listener, ws_app).await;
    });

    // 4. 启动 8766 端口提供本地网页控制台
    let web_app = Router::new()
        .route("/", get(index_page))
        .route("/api/status", get(api_status))
        .route("/api/config", get(api_get_config).post(api_save_config))
        .route("/api/launch", post(api_launch_browser))
        .route("/api/open-ext-folder", post(api_open_ext_folder))
        .route(
            "/api/upload-resume",
            post(api_upload_resume).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/api/start", post(api_start))
        .route("/api/pause", post(api_pause))
        .route("/api/resume", post(api_resume))
        .route("/api/stop", post(api_stop))
        .route("/api/resolve-verification", post(api_resolve_verification))
        .route("/api/pending-jobs", get(api_pending_jobs))
        .route("/api/pending-jobs/delete", post(api_delete_pending))
        .route("/api/clear-delivered", post(api_clear_delivered))
        .route("/api/shutdown", post(api_shutdown))
        .with_state(state);

    browser::open_url_in_default_browser(console_url);
    let _ = axum::serve(web_listener, web_app).await;
}
