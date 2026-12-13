//! worker.rs —— 多城市/多关键词采集（SQLite 实时去重自动保存）与单标签页复用投递引擎
//!
//! 核心特性：
//! 1. 日志统一追加写入 <exe同目录>\boss-deliver.log；
//! 2. 按城市输出并维护结构化进度（开始采集「上海」的岗位 -> - 关键词「...」，搜索到N个新岗位 -> 搜索完毕，累计M个）；
//! 3. 支持暂停 / 继续：每次关键词采集完立刻持久化写入 SQLite，暂停时安全挂起；
//! 4. 投递阶段只开启 1 个新标签页，全程复用该标签页 goto 跳转下一个岗位，避免反复开关标签页开销。

use crate::bridge::BrowserBridge;
use crate::browser::log_file_path;
use crate::config::{
    DeliverConfig, JobItem, build_search_url, build_shixiseng_search_url_page, city_display_name,
    decode_boss_salary, effective_cities, effective_selected_platforms, normalize_platform,
    parse_job51_url, parse_zhilian_url, platform_label, split_keywords,
};
use crate::db::{JobDb, PLATFORM_BOSS};
use base64::Engine;
use chrono::Local;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub time: String,
    pub level: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct KeywordProgress {
    pub keyword: String,
    pub new_count: usize,
    pub done: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CityProgress {
    pub city_code: String,
    pub city_name: String,
    pub done: bool,
    pub total_after_city: usize,
    pub keywords: Vec<KeywordProgress>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlatformTaskProgress {
    pub platform: String,
    pub label: String,
    pub phase: String, // "collecting" | "delivering" | "done" | "error" | "stopped"
    pub detail: String,
    pub collected_new: usize,
    pub delivered_ok: usize,
    pub pending_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkerStatus {
    pub phase: String, // "idle" | "collecting" | "delivering" | "paused" | "waiting_verification"
    pub running: bool,
    pub paused: bool,
    pub waiting_verification: bool,
    pub verification_msg: String,
    pub queue_total: usize,
    pub delivered_total: usize,
    pub delivered_today: usize,
    pub daily_limit: usize,
    pub session_success: usize,
    pub current_task: String,
    pub city_progress: Vec<CityProgress>,
    pub platform_tasks: Vec<PlatformTaskProgress>,
}

pub struct AppState {
    pub bridge: Arc<BrowserBridge>,
    pub db: Arc<JobDb>,
    pub stop_flag: AtomicBool,
    pub pause_flag: AtomicBool,
    /// 异常时自动跳过开关（页面无风控验证但缺失投递按钮时自动跳过，不卡死等待）
    pub skip_on_error_flag: AtomicBool,
    /// 用户在控制台顶部点击「已解决」按钮：立即结束当前异常等待，将当前岗位记为已完成投递并继续下一个
    pub manual_resolved_flag: AtomicBool,
    pub status: Mutex<WorkerStatus>,
    pub logs: Mutex<VecDeque<LogEntry>>,
    /// 多平台并发验证互斥锁：确保同一时刻最多只置顶 1 个需要人工验证的标签页，避免多标签页互相抢焦点
    pub verify_lock: Arc<Mutex<()>>,
    log_file_lock: std::sync::Mutex<()>,
}

impl AppState {
    pub fn new(bridge: Arc<BrowserBridge>, db: Arc<JobDb>) -> Arc<Self> {
        let (pending, delivered, delivered_today) = db.count_stats(PLATFORM_BOSS);
        let cfg_init = db.load_config();
        let daily_limit = cfg_init.daily_limit;
        let skip_on_error = cfg_init.skip_on_error;
        Arc::new(Self {
            bridge,
            db,
            stop_flag: AtomicBool::new(false),
            pause_flag: AtomicBool::new(false),
            skip_on_error_flag: AtomicBool::new(skip_on_error),
            manual_resolved_flag: AtomicBool::new(false),
            status: Mutex::new(WorkerStatus {
                phase: "idle".to_string(),
                running: false,
                paused: false,
                waiting_verification: false,
                verification_msg: String::new(),
                queue_total: pending,
                delivered_total: delivered,
                delivered_today,
                daily_limit,
                session_success: 0,
                current_task: String::new(),
                city_progress: Vec::new(),
                platform_tasks: Vec::new(),
            }),
            logs: Mutex::new(VecDeque::with_capacity(400)),
            verify_lock: Arc::new(Mutex::new(())),
            log_file_lock: std::sync::Mutex::new(()),
        })
    }

    pub async fn init_platform_tasks(&self, platforms: &[&str]) {
        let mut list = Vec::with_capacity(platforms.len());
        for &p in platforms {
            let (pending, _, _) = self.db.count_stats(p);
            list.push(PlatformTaskProgress {
                platform: p.to_string(),
                label: platform_label(p).to_string(),
                phase: "pending".to_string(),
                detail: "准备启动...".to_string(),
                collected_new: 0,
                delivered_ok: 0,
                pending_count: pending,
            });
        }
        let mut st = self.status.lock().await;
        st.platform_tasks = list;
    }

    pub async fn update_platform_task(
        &self,
        platform: &str,
        phase: &str,
        detail: impl Into<String>,
    ) {
        let detail_s = detail.into();
        let (pending, _, _) = self.db.count_stats(platform);
        let mut st = self.status.lock().await;
        if let Some(item) = st.platform_tasks.iter_mut().find(|t| t.platform == platform) {
            item.phase = phase.to_string();
            item.detail = detail_s;
            item.pending_count = pending;
        }
    }

    pub async fn add_platform_collected(&self, platform: &str, delta: usize) {
        let (pending, _, _) = self.db.count_stats(platform);
        let mut st = self.status.lock().await;
        if let Some(item) = st.platform_tasks.iter_mut().find(|t| t.platform == platform) {
            item.collected_new += delta;
            item.pending_count = pending;
        }
    }

    pub async fn add_platform_delivered(&self, platform: &str, delta: usize) {
        let (pending, _, _) = self.db.count_stats(platform);
        let mut st = self.status.lock().await;
        if let Some(item) = st.platform_tasks.iter_mut().find(|t| t.platform == platform) {
            item.delivered_ok += delta;
            item.pending_count = pending;
        }
    }

    pub async fn push_platform_log(
        &self,
        platform: &str,
        multi_mode: bool,
        level: &str,
        text: impl Into<String>,
    ) {
        let body = text.into();
        if multi_mode {
            self.push_log(level, format!("[{}] {}", platform_label(platform), body))
                .await;
        } else {
            self.push_log(level, body).await;
        }
    }

    /// 写入内存日志并同步追加到 <exe同目录>\boss-deliver.log
    pub async fn push_log(&self, level: &str, text: impl Into<String>) {
        let now = Local::now();
        let text_str = text.into();
        let entry = LogEntry {
            time: now.format("%H:%M:%S").to_string(),
            level: level.to_string(),
            text: text_str.clone(),
        };

        // 追加写入 exe 同目录唯一日志文件
        if let Ok(_guard) = self.log_file_lock.lock() {
            let line = format!(
                "[{}][{}] {}\n",
                now.format("%Y-%m-%d %H:%M:%S"),
                level.to_uppercase(),
                text_str
            );
            if let Ok(mut f) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_file_path())
            {
                let _ = f.write_all(line.as_bytes());
            }
        }

        let mut guard = self.logs.lock().await;
        if guard.len() >= 400 {
            guard.pop_front();
        }
        guard.push_back(entry);
    }

    pub async fn set_phase(&self, phase: &str, current_task: impl Into<String>) {
        let mut st = self.status.lock().await;
        st.phase = phase.to_string();
        st.running = phase != "idle";
        st.paused = phase == "paused";
        st.current_task = current_task.into();
        if phase != "waiting_verification" {
            st.waiting_verification = false;
            st.verification_msg.clear();
        }
    }

    pub async fn refresh_counts_for(&self, platform: &str) {
        let p = normalize_platform(platform);
        let (pending, delivered, delivered_today) = self.db.count_stats(p);
        let daily_limit = self.db.load_config().daily_limit;
        let mut st = self.status.lock().await;
        st.queue_total = pending;
        st.delivered_total = delivered;
        st.delivered_today = delivered_today;
        st.daily_limit = daily_limit;
    }

    pub async fn refresh_counts(&self) {
        let p = self.db.load_config().platform;
        self.refresh_counts_for(&p).await;
    }

    pub fn should_stop(&self) -> bool {
        self.stop_flag.load(Ordering::SeqCst)
    }

    pub fn skip_on_error(&self) -> bool {
        self.skip_on_error_flag.load(Ordering::SeqCst)
    }

    pub fn request_manual_resolved(&self) {
        self.manual_resolved_flag.store(true, Ordering::SeqCst);
    }

    pub fn is_manual_resolved(&self) -> bool {
        self.manual_resolved_flag.load(Ordering::SeqCst)
    }

    pub fn take_manual_resolved(&self) -> bool {
        self.manual_resolved_flag.swap(false, Ordering::SeqCst)
    }

    pub fn clear_manual_resolved(&self) {
        self.manual_resolved_flag.store(false, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.pause_flag.load(Ordering::SeqCst)
    }

    pub fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.pause_flag.store(false, Ordering::SeqCst);
    }

    pub fn request_pause(&self) {
        self.pause_flag.store(true, Ordering::SeqCst);
    }

    pub fn request_resume(&self) {
        self.pause_flag.store(false, Ordering::SeqCst);
    }
}

/// 若当前处于暂停状态，挂起等待直到用户点击“继续”或“停止”
async fn wait_if_paused(state: &Arc<AppState>) -> bool {
    if !state.is_paused() {
        return !state.should_stop();
    }
    let prev_phase = state.status.lock().await.phase.clone();
    let prev_task = state.status.lock().await.current_task.clone();
    {
        let mut st = state.status.lock().await;
        st.phase = "paused".to_string();
        st.paused = true;
    }
    state
        .push_log("warn", "任务已暂停，已采集的岗位已自动保存到数据库。")
        .await;

    while state.is_paused() && !state.should_stop() {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    if state.should_stop() {
        return false;
    }

    {
        let mut st = state.status.lock().await;
        st.phase = if prev_phase == "paused" {
            "delivering".to_string()
        } else {
            prev_phase
        };
        st.paused = false;
        st.current_task = prev_task;
    }
    state.push_log("info", "任务已继续执行。").await;
    true
}

fn load_image_payload(path_str: &str) -> Result<(String, String, String), String> {
    let path = Path::new(path_str.trim());
    if !path.is_file() {
        return Err(format!("找不到本地图片简历文件：{}", path.display()));
    }
    let bytes = fs::read(path).map_err(|e| format!("读取图片失败: {}", e))?;
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("resume.png")
        .to_string();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "image/png",
    }
    .to_string();
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok((b64, filename, mime))
}

/// 主动检测当前标签页是否处于「需要重新登录」或「风控验证」状态：
/// - 未检测到登录/风控拦截：立刻返回 Some(false)
/// - 检测到登录/风控拦截：获取 verify_lock 互斥置顶标签页、桌面提醒并弹红条，持续轮询直到恢复后返回 Some(true)
/// - 期间收到停止指令：返回 None
async fn wait_if_login_or_risk_challenge(
    state: &Arc<AppState>,
    tab_id: u64,
    platform: &str,
    check_header_login: bool,
) -> Option<bool> {
    let check = state
        .bridge
        .call(
            "check_risk_challenge",
            json!({ "tab_id": tab_id, "check_header_login": check_header_login }),
            6,
        )
        .await;
    let is_challenge = check
        .get("is_challenge")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !is_challenge {
        return Some(false);
    }

    let _verify_guard = state.verify_lock.clone().lock_owned().await;

    // 拿到互斥锁后再复查一次（避免排队期间已自动恢复）
    let recheck = state
        .bridge
        .call(
            "check_risk_challenge",
            json!({ "tab_id": tab_id, "check_header_login": check_header_login }),
            6,
        )
        .await;
    if !recheck
        .get("is_challenge")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Some(true);
    }

    let kind = recheck
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("risk");
    let reason = recheck
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("需要手动完成验证或登录");
    let pname = platform_label(platform);
    let prev_phase = state.status.lock().await.phase.clone();
    let msg = if kind == "login" {
        format!(
            "⚠️ 检测到 [{}] 需要重新登录（{}），已置顶浏览器标签页，请手动登录完成后自动继续。",
            pname, reason
        )
    } else {
        format!(
            "⚠️ 检测到 [{}] 出现风控验证（{}），已置顶浏览器标签页，请手动完成后自动继续。",
            pname, reason
        )
    };

    {
        let mut st = state.status.lock().await;
        st.phase = "waiting_verification".to_string();
        st.waiting_verification = true;
        st.verification_msg = msg.clone();
    }
    state.push_log("warn", &msg).await;

    let _ = state
        .bridge
        .call("focus_tab", json!({ "tab_id": tab_id }), 5)
        .await;
    let _ = state
        .bridge
        .call(
            "notify",
            json!({
                "tab_id": tab_id,
                "title": if kind == "login" {
                    format!("{} 需要重新登录", pname)
                } else {
                    format!("{} 需要人工验证", pname)
                },
                "message": msg
            }),
            5,
        )
        .await;
    let _ = state
        .bridge
        .call(
            "banner",
            json!({
                "tab_id": tab_id,
                "show": true,
                "message": msg
            }),
            5,
        )
        .await;

    loop {
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if state.is_manual_resolved() {
                let _ = state
                    .bridge
                    .call("banner", json!({ "tab_id": tab_id, "show": false }), 5)
                    .await;
                {
                    let mut st = state.status.lock().await;
                    st.phase = prev_phase;
                    st.waiting_verification = false;
                    st.verification_msg.clear();
                }
                return Some(false);
            }
            if state.should_stop() {
                let _ = state
                    .bridge
                    .call("banner", json!({ "tab_id": tab_id, "show": false }), 5)
                    .await;
                return None;
            }
        }
        if !wait_if_paused(state).await {
            let _ = state
                .bridge
                .call("banner", json!({ "tab_id": tab_id, "show": false }), 5)
                .await;
            return None;
        }
        let poll = state
            .bridge
            .call(
                "check_risk_challenge",
                json!({ "tab_id": tab_id, "check_header_login": check_header_login }),
                6,
            )
            .await;
        let still = poll
            .get("is_challenge")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if poll.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) && !still {
            let _ = state
                .bridge
                .call("banner", json!({ "tab_id": tab_id, "show": false }), 5)
                .await;
            {
                let mut st = state.status.lock().await;
                st.phase = prev_phase;
                st.waiting_verification = false;
                st.verification_msg.clear();
            }
            state
                .push_log(
                    "ok",
                    format!(
                        "[{}] {}已完成，自动继续投递。",
                        pname,
                        if kind == "login" { "重新登录" } else { "风控验证" }
                    ),
                )
                .await;
            tokio::time::sleep(Duration::from_millis(800)).await;
            return Some(true);
        }
    }
}

async fn wait_until_element_present(
    state: &Arc<AppState>,
    tab_id: u64,
    selector: &str,
    label: &str,
    text_contains: &str,
    initial_timeout_secs: u64,
    auto_click_confirm_selector: Option<&str>,
) -> Option<Value> {
    let start = Instant::now();
    let mut alerted = false;
    let mut confirmed_clicked = false;
    let mut _verify_guard: Option<tokio::sync::OwnedMutexGuard<()>> = None;
    let prev_phase = state.status.lock().await.phase.clone();

    loop {
        if state.is_manual_resolved() {
            if alerted {
                let _ = state
                    .bridge
                    .call("banner", json!({ "tab_id": tab_id, "show": false }), 5)
                    .await;
                {
                    let mut st = state.status.lock().await;
                    st.phase = prev_phase;
                    st.waiting_verification = false;
                    st.verification_msg.clear();
                }
            }
            return None;
        }
        if !wait_if_paused(state).await {
            return None;
        }

        if let Some(confirm_sel) = auto_click_confirm_selector
            && !confirmed_clicked
        {
            let res = state
                .bridge
                .call(
                    "query_selector",
                    json!({
                        "tab_id": tab_id,
                        "selector": confirm_sel,
                        "action": "click"
                    }),
                    10,
                )
                .await;
            if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
                && res.get("found").and_then(|v| v.as_bool()).unwrap_or(false)
            {
                confirmed_clicked = true;
                state
                    .push_log("info", "已自动点击确认弹框【继续沟通】，等待进入完整聊天页...")
                    .await;
                tokio::time::sleep(Duration::from_millis(1500)).await;
                continue;
            }
        }

        let res = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": selector,
                    "text_contains": text_contains,
                    "action": "check"
                }),
                10,
            )
            .await;

        if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
            && res.get("found").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            if alerted {
                let _ = state
                    .bridge
                    .call("banner", json!({ "tab_id": tab_id, "show": false }), 5)
                    .await;
                {
                    let mut st = state.status.lock().await;
                    st.phase = prev_phase;
                    st.waiting_verification = false;
                    st.verification_msg.clear();
                }
                state
                    .push_log("ok", format!("已重新检测到【{}】，验证通过，继续执行。", label))
                    .await;
            }
            return Some(res);
        }

        if !alerted && start.elapsed() >= Duration::from_secs(initial_timeout_secs) {
            // 当开启「异常时自动跳过」且非显式风控等待（initial_timeout_secs > 0）时：
            // 先检测当前页是否真的触发了风控验证或登录拦截（含顶栏未登录检测）；若未触发，说明只是岗位已下线或无投递按钮，直接跳过！
            if initial_timeout_secs > 0 && state.skip_on_error() {
                let risk = state
                    .bridge
                    .call(
                        "check_risk_challenge",
                        json!({ "tab_id": tab_id, "check_header_login": true }),
                        6,
                    )
                    .await;
                let is_challenge = risk
                    .get("is_challenge")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if risk.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) && !is_challenge {
                    state
                        .push_log(
                            "warn",
                            format!(
                                "未检测到【{}】（页面未出现登录或风控拦截，可能岗位已下线或无投递按钮），已按「异常时自动跳过」自动跳过。",
                                label
                            ),
                        )
                        .await;
                    return None;
                }
            }

            // 多平台并发时互斥置顶，保证同一时刻只置顶一个需要人工验证的标签页
            _verify_guard = Some(state.verify_lock.clone().lock_owned().await);

            // 拿到验证锁后先复查一次，避免排队期间已自动恢复
            let recheck = state
                .bridge
                .call(
                    "query_selector",
                    json!({
                        "tab_id": tab_id,
                        "selector": selector,
                        "text_contains": text_contains,
                        "action": "check"
                    }),
                    8,
                )
                .await;
            if recheck.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
                && recheck.get("found").and_then(|v| v.as_bool()).unwrap_or(false)
            {
                return Some(recheck);
            }

            alerted = true;
            let msg = format!(
                "未检测到【{}】，疑似出现登录或风控验证，请在已置顶的浏览器标签页中手动完成，完成后自动继续。",
                label
            );
            {
                let mut st = state.status.lock().await;
                st.phase = "waiting_verification".to_string();
                st.waiting_verification = true;
                st.verification_msg = msg.clone();
            }
            state.push_log("warn", &msg).await;
            let _ = state
                .bridge
                .call("focus_tab", json!({ "tab_id": tab_id }), 5)
                .await;
            let _ = state
                .bridge
                .call(
                    "notify",
                    json!({
                        "tab_id": tab_id,
                        "title": "简历自动投递：需要人工验证",
                        "message": msg
                    }),
                    5,
                )
                .await;
            let _ = state
                .bridge
                .call(
                    "banner",
                    json!({
                        "tab_id": tab_id,
                        "show": true,
                        "message": msg
                    }),
                    5,
                )
                .await;
        }

        if alerted {
            for _ in 0..5 {
                tokio::time::sleep(Duration::from_millis(300)).await;
                if state.is_manual_resolved() || state.should_stop() {
                    break;
                }
            }
        } else {
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
    }
}

async fn send_image_in_chat(
    state: &Arc<AppState>,
    tab_id: u64,
    img_payload: &(String, String, String),
) -> bool {
    let (b64, filename, mime) = img_payload;
    let res = state
        .bridge
        .call(
            "upload_image",
            json!({
                "tab_id": tab_id,
                "base64": b64,
                "filename": filename,
                "mime_type": mime
            }),
            20,
        )
        .await;

    if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        state
            .push_log("ok", format!("图片简历 {} 已触发上传", filename))
            .await;
        tokio::time::sleep(Duration::from_millis(2500)).await;
        return true;
    }

    if !res.get("not_found").and_then(|v| v.as_bool()).unwrap_or(false) {
        state
            .push_log(
                "warn",
                format!(
                    "图片发送失败: {}",
                    res.get("error").and_then(|v| v.as_str()).unwrap_or("未知错误")
                ),
            )
            .await;
        return false;
    }

    state
        .push_log("info", "当前打招呼层未找到图片控件，尝试切换完整聊天页重发...")
        .await;
    let _ = state
        .bridge
        .call(
            "query_selector",
            json!({ "tab_id": tab_id, "selector": "i.icon-close", "action": "click" }),
            5,
        )
        .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let _ = state
        .bridge
        .call(
            "query_selector",
            json!({
                "tab_id": tab_id,
                "selector": "a.btn-startchat, a.op-btn-chat",
                "action": "click"
            }),
            5,
        )
        .await;

    for _ in 0..10 {
        if state.should_stop() {
            return false;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let retry = state
            .bridge
            .call(
                "upload_image",
                json!({
                    "tab_id": tab_id,
                    "base64": b64,
                    "filename": filename,
                    "mime_type": mime
                }),
                20,
            )
            .await;
        if retry.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            state
                .push_log("ok", format!("完整聊天页图片 {} 已触发上传", filename))
                .await;
            tokio::time::sleep(Duration::from_millis(2500)).await;
            return true;
        }
    }

    state
        .push_log("warn", "完整聊天页仍未找到图片上传控件，已跳过发图。")
        .await;
    false
}

/// 阶段 1：按 城市 -> 关键词 依次采集（支持单平台或作为多平台并发中的独立异步任务）
pub async fn collect_all_keywords(
    state: Arc<AppState>,
    cfg: DeliverConfig,
    multi_mode: bool,
) -> Result<(), String> {
    let platform = normalize_platform(&cfg.platform);
    let keywords = split_keywords(&cfg.keywords);
    if keywords.is_empty() {
        return Err("请至少填写一个岗位搜索关键词".to_string());
    }
    let cities = effective_cities(platform, &cfg);
    let per_kw = cfg.per_keyword_count.max(1);
    let open_active = !cfg.background_tab && !multi_mode;
    let mut search_tab_id: Option<u64> = None;
    let mut session_new_total = 0usize;

    let list_selector = match platform {
        "liepin" => {
            "div[class*='jobCardPcContainer'], div[class*='job-card-pc-container'], a[href*='/job/'], a[href*='/a/']"
        }
        "shixiseng" => ".intern-wrap, a[href*='/intern/'], a[href*='/s_item/']",
        "job51" => ".joblist-item, span.jname, .j_joblist .e",
        "zhilian" => "div.job-card, div.joblist-box__item, a.jobinfo__name, a[href*='jobdetail/']",
        "nowcoder" => ".job-card-item, a[href*='/jobs/detail/']",
        _ => "li.job-card-box, li.job-card-wrapper, a[href*='/job_detail/']",
    };

    if !multi_mode {
        let mut st = state.status.lock().await;
        st.city_progress.clear();
    }

    for (city_idx, city_code) in cities.iter().enumerate() {
        if !wait_if_paused(&state).await {
            break;
        }

        let city_name = city_display_name(platform, &cfg, city_code);
        state
            .push_platform_log(
                platform,
                multi_mode,
                "info",
                format!("开始采集「{}」的岗位", city_name),
            )
            .await;

        if !multi_mode {
            let mut st = state.status.lock().await;
            st.city_progress.push(CityProgress {
                city_code: city_code.clone(),
                city_name: city_name.clone(),
                done: false,
                total_after_city: session_new_total,
                keywords: Vec::new(),
            });
        }

        for kw in &keywords {
            if !wait_if_paused(&state).await {
                break;
            }

            // 实习僧：通过 URL 的 page=1, 2, 3... 直接换页，每页 XPath 提取全部岗位；无岗位时直接 break
            if platform == "shixiseng" {
                let mut kw_new_count = 0usize;
                let mut kw_seen_count = 0usize;
                let max_pages = (per_kw / 15).max(1) + 5;

                for page_num in 1..=max_pages {
                    if !wait_if_paused(&state).await || kw_seen_count >= per_kw {
                        break;
                    }
                    let page_url = build_shixiseng_search_url_page(&cfg, city_code, kw, page_num);
                    let detail = format!("采集中「{}」-「{}」第 {} 页", city_name, kw, page_num);
                    state
                        .update_platform_task(platform, "collecting", detail.clone())
                        .await;
                    if !multi_mode {
                        state.set_phase("collecting", detail).await;
                    }

                    let tab_id = match search_tab_id {
                        None => {
                            let res = state
                                .bridge
                                .call(
                                    "open_tab",
                                    json!({ "url": page_url, "active": open_active }),
                                    20,
                                )
                                .await;
                            if !res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                                return Err(format!(
                                    "打开搜索标签页失败: {}",
                                    res.get("error").and_then(|v| v.as_str()).unwrap_or("未知错误")
                                ));
                            }
                            let tid = res.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0);
                            search_tab_id = Some(tid);
                            tid
                        }
                        Some(tid) => {
                            let res = state
                                .bridge
                                .call("goto", json!({ "tab_id": tid, "url": page_url }), 20)
                                .await;
                            if !res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                                break;
                            }
                            tid
                        }
                    };

                    // 直接扫描当前页已加载的全部岗位；若搜不到岗位或无该网页则直接 break
                    let remaining = per_kw.saturating_sub(kw_seen_count).max(1);
                    let res = state
                        .bridge
                        .call(
                            "collect_jobs",
                            json!({
                                "tab_id": tab_id,
                                "target": remaining,
                                "platform": "shixiseng",
                                "single_page": true
                            }),
                            20,
                        )
                        .await;

                    // 检测扩展是否过旧或发生报错，避免静默返回 0 条
                    if !res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                        state
                            .push_log(
                                "warn",
                                format!(
                                    "第 {} 页采集出错：{}",
                                    page_num,
                                    res.get("error").and_then(|v| v.as_str()).unwrap_or("未知错误")
                                ),
                            )
                            .await;
                        break;
                    }
                    if res.get("ext_version").is_none() {
                        state
                            .push_log(
                                "error",
                                "检测到浏览器中加载的扩展版本过旧，不支持实习僧采集！请点击顶部「复制扩展路径」并在扩展管理页重新加载/刷新当前 exe 同目录下的 extension 文件夹。",
                            )
                            .await;
                        break;
                    }

                    let mut batch: Vec<JobItem> = Vec::new();
                    if let Some(arr) = res.get("jobs").and_then(|v| v.as_array()) {
                        for item in arr {
                            if let Some(url) = item.get("url").and_then(|v| v.as_str()) {
                                batch.push(JobItem {
                                    url: url.to_string(),
                                    title: item
                                        .get("title")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("(未命名岗位)")
                                        .to_string(),
                                    company: item
                                        .get("company")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                    salary: item
                                        .get("salary")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("薪资见详情")
                                        .to_string(),
                                    area: item
                                        .get("area")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                    city_code: city_code.clone(),
                                    keyword: kw.clone(),
                                });
                            }
                        }
                    }

                    if batch.is_empty() {
                        break; // 换页后无岗位，直接结束该关键词翻页
                    }

                    kw_seen_count += batch.len();
                    let new_in_page = state
                        .db
                        .insert_collected_jobs(platform, &batch)
                        .unwrap_or(0);
                    kw_new_count += new_in_page;
                    session_new_total += new_in_page;
                    state.add_platform_collected(platform, new_in_page).await;
                    if !multi_mode {
                        state.refresh_counts_for(platform).await;
                    }
                }

                if !multi_mode {
                    let mut st = state.status.lock().await;
                    if let Some(cp) = st.city_progress.get_mut(city_idx) {
                        cp.keywords.push(KeywordProgress {
                            keyword: kw.clone(),
                            new_count: kw_new_count,
                            done: true,
                        });
                        cp.total_after_city = session_new_total;
                    }
                }
                state
                    .push_platform_log(
                        platform,
                        multi_mode,
                        "ok",
                        format!("- 关键词「{}」，搜索到{}个新岗位", kw, kw_new_count),
                    )
                    .await;
                continue;
            }

            let search_url = build_search_url(platform, &cfg, city_code, kw);
            let detail = format!("采集中「{}」- 关键词「{}」", city_name, kw);
            state
                .update_platform_task(platform, "collecting", detail.clone())
                .await;
            if !multi_mode {
                state.set_phase("collecting", detail).await;
            }

            let tab_id = match search_tab_id {
                None => {
                    let res = state
                        .bridge
                        .call(
                            "open_tab",
                            json!({ "url": search_url, "active": open_active }),
                            20,
                        )
                        .await;
                    if !res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                        return Err(format!(
                            "打开搜索标签页失败: {}",
                            res.get("error").and_then(|v| v.as_str()).unwrap_or("未知错误")
                        ));
                    }
                    let tid = res.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0);
                    search_tab_id = Some(tid);
                    tid
                }
                Some(tid) => {
                    let res = state
                        .bridge
                        .call("goto", json!({ "tab_id": tid, "url": search_url }), 20)
                        .await;
                    if !res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                        let reopen = state
                            .bridge
                            .call(
                                "open_tab",
                                json!({ "url": search_url, "active": open_active }),
                                20,
                            )
                            .await;
                        if !reopen.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                            return Err("重新打开搜索标签页失败".to_string());
                        }
                        let new_tid = reopen.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0);
                        search_tab_id = Some(new_tid);
                        new_tid
                    } else {
                        tid
                    }
                }
            };

            let found = wait_until_element_present(
                &state,
                tab_id,
                list_selector,
                &format!("「{}」关键词「{}」的岗位列表", city_name, kw),
                "",
                10,
                None,
            )
            .await;
            if found.is_none() {
                break;
            }

            let timeout_secs = ((per_kw as u64) * 4).max(90);
            let res = state
                .bridge
                .call(
                    "collect_jobs",
                    json!({ "tab_id": tab_id, "target": per_kw, "platform": platform, "keyword": kw }),
                    timeout_secs,
                )
                .await;

            // 通用扩展版本检查：避免浏览器加载了旧目录扩展导致静默返回 0 条
            if platform == "job51" || platform == "zhilian" || platform == "nowcoder" {
                let ver = res.get("ext_version").and_then(|v| v.as_str()).unwrap_or("");
                if ver.is_empty() || ((platform == "job51" || platform == "zhilian") && ver < "0.2.9") {
                    state
                        .push_log(
                            "error",
                            format!(
                                "检测到浏览器运行的扩展版本过旧（当前: {}），不支持新版 {} 采集！请确认浏览器扩展管理页加载的是当前 exe 同目录下的 extension 文件夹并刷新扩展。",
                                if ver.is_empty() { "未知旧版" } else { ver },
                                platform
                            ),
                        )
                        .await;
                }
            }

            let mut batch: Vec<JobItem> = Vec::new();
            if let Some(arr) = res.get("jobs").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(url) = item.get("url").and_then(|v| v.as_str()) {
                        let raw_salary = item.get("salary").and_then(|v| v.as_str()).unwrap_or("");
                        batch.push(JobItem {
                            url: url.to_string(),
                            title: item
                                .get("title")
                                .and_then(|v| v.as_str())
                                .unwrap_or("(未命名岗位)")
                                .to_string(),
                            company: item
                                .get("company")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            salary: if platform == "boss" {
                                decode_boss_salary(raw_salary)
                            } else {
                                raw_salary.trim().to_string()
                            },
                            area: item
                                .get("area")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            city_code: city_code.clone(),
                            keyword: kw.clone(),
                        });
                    }
                }
            }

            let new_count = state
                .db
                .insert_collected_jobs(platform, &batch)
                .unwrap_or(0);
            session_new_total += new_count;
            state.add_platform_collected(platform, new_count).await;
            if !multi_mode {
                state.refresh_counts_for(platform).await;
            }

            if !multi_mode {
                let mut st = state.status.lock().await;
                if let Some(cp) = st.city_progress.get_mut(city_idx) {
                    cp.keywords.push(KeywordProgress {
                        keyword: kw.clone(),
                        new_count,
                        done: true,
                    });
                    cp.total_after_city = session_new_total;
                }
            }

            state
                .push_platform_log(
                    platform,
                    multi_mode,
                    "ok",
                    format!("- 关键词「{}」，搜索到{}个新岗位", kw, new_count),
                )
                .await;
        }

        if state.should_stop() {
            break;
        }

        if !multi_mode {
            let mut st = state.status.lock().await;
            if let Some(cp) = st.city_progress.get_mut(city_idx) {
                cp.done = true;
                cp.total_after_city = session_new_total;
            }
        }
        state
            .push_platform_log(
                platform,
                multi_mode,
                "info",
                format!("{}的岗位搜索完毕，目前累计{}个。", city_name, session_new_total),
            )
            .await;
    }

    if let Some(tid) = search_tab_id {
        let _ = state
            .bridge
            .call("close_tab", json!({ "tab_id": tid }), 5)
            .await;
    }
    state.refresh_counts_for(platform).await;
    Ok(())
}

/// 猎聘单岗位三步投递流程：检测“继续聊/已投递” -> 聊一聊 -> 发简历 -> 立即投递（使用平台在线简历，不需要本地图片）
async fn deliver_single_liepin_job(state: &Arc<AppState>, tab_id: u64) -> bool {
    let clickable_sel = "button, a, div[role='button'], span";

    // 0. 先检查是否已投递/已沟通过（猎聘已投递岗位按钮显示为「继续聊」）
    for done_txt in ["继续聊", "已投递", "已申请"] {
        let check = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": clickable_sel,
                    "text_contains": done_txt,
                    "action": "check"
                }),
                6,
            )
            .await;
        if check.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
            && check.get("found").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            state
                .push_log(
                    "info",
                    format!("该岗位在猎聘已显示「{}」，已同步写入去重库并跳过。", done_txt),
                )
                .await;
            return true;
        }
    }

    // 1. 等待并点击“聊一聊”（超时 8 秒缺失则检测登录/风控）
    let chat_btn = wait_until_element_present(
        state,
        tab_id,
        clickable_sel,
        "猎聘「聊一聊」按钮",
        "聊一聊",
        8,
        None,
    )
    .await;
    if chat_btn.is_none() || !wait_if_paused(state).await {
        return false;
    }
    for attempt in 0..2 {
        let _ = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": clickable_sel,
                    "text_contains": "聊一聊",
                    "action": "click"
                }),
                10,
            )
            .await;
        tokio::time::sleep(Duration::from_millis(1200)).await;

        // 猎聘未登录/登录过期时点击「聊一聊」会弹出登录框，此处主动检测并置顶提醒用户重新登录，登录后重按「聊一聊」
        match wait_if_login_or_risk_challenge(state, tab_id, "liepin", true).await {
            None => return false,
            Some(true) if attempt == 0 => continue,
            _ => break,
        }
    }

    // 2. 等待聊天浮层出现并点击“发简历”
    let mut clicked_send_resume = false;
    for _ in 0..8 {
        if !wait_if_paused(state).await {
            return false;
        }
        let res = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": "button, a, div, span",
                    "text_contains": "发简历",
                    "action": "click"
                }),
                10,
            )
            .await;
        if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
            && res.get("found").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            clicked_send_resume = true;
            break;
        }
        // 等待「发简历」期间若弹出登录或验证弹窗，立即提醒人工处理
        if let Some(true) = wait_if_login_or_risk_challenge(state, tab_id, "liepin", false).await {
            let _ = state
                .bridge
                .call(
                    "query_selector",
                    json!({
                        "tab_id": tab_id,
                        "selector": clickable_sel,
                        "text_contains": "聊一聊",
                        "action": "click"
                    }),
                    10,
                )
                .await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    if !clicked_send_resume {
        state
            .push_log("warn", "未找到「发简历」按钮（可能该岗位已投递或不支持直接发简历），跳过。")
            .await;
        return false;
    }

    tokio::time::sleep(Duration::from_millis(800)).await;

    // 3. 点击确认按钮“立即投递”
    for _ in 0..6 {
        if !wait_if_paused(state).await {
            return false;
        }
        let res = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": "button, a, div, span",
                    "text_contains": "立即投递",
                    "action": "click"
                }),
                10,
            )
            .await;
        if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
            && res.get("found").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            return true;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    state
        .push_log("warn", "点击「发简历」后未检测到「立即投递」确认按钮，已按完成处理并继续。")
        .await;
    true
}

/// 实习僧单岗位投递流程：
/// - 先检测共用按钮 div.btn-box.resume_apply（既匹配“已投递”也匹配“投个简历”）；
/// - 若文案包含“已投递”，直接返回 true 标记 SQLite 去重并跳过，不误报风控；
/// - 若为未投递（div.btn-box.resume_apply.com_res，“投个简历”），点击后等待并点击“确认投递”。
async fn deliver_single_shixiseng_job(state: &Arc<AppState>, tab_id: u64) -> bool {
    let status_btn_sel = "div.btn-box.resume_apply, div.resume_apply";

    // 1. 等待详情页投递状态按钮出现（已投递 / 投个简历）
    let btn_res = wait_until_element_present(
        state,
        tab_id,
        status_btn_sel,
        "实习僧投递按钮（投个简历/已投递）",
        "",
        8,
        None,
    )
    .await;
    let Some(info) = btn_res else {
        return false;
    };
    if !wait_if_paused(state).await {
        return false;
    }

    let btn_text = info.get("text").and_then(|v| v.as_str()).unwrap_or("");
    if btn_text.contains("已投递") || btn_text.contains("已申请") {
        state
            .push_log("info", "该岗位在实习僧已显示「已投递」，已同步写入去重库并跳过。")
            .await;
        return true;
    }

    // 2. 点击未投递按钮：div.btn-box.resume_apply.com_res（“投个简历”）
    for attempt in 0..2 {
        let click_res = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": "div.btn-box.resume_apply.com_res, div.resume_apply.com_res",
                    "text_contains": "投个简历",
                    "action": "click"
                }),
                10,
            )
            .await;
        if !click_res.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
            state
                .push_log("warn", format!("未找到可点击的「投个简历」按钮（当前文案：{}），跳过。", btn_text))
                .await;
            return false;
        }
        tokio::time::sleep(Duration::from_millis(1000)).await;

        match wait_if_login_or_risk_challenge(state, tab_id, "shixiseng", true).await {
            None => return false,
            Some(true) if attempt == 0 => continue,
            _ => break,
        }
    }

    // 3. 点击确认弹窗中的“确认投递”
    let confirm_texts = ["确认投递", "确定投递", "投递简历", "发送简历"];
    for _ in 0..5 {
        if !wait_if_paused(state).await {
            return false;
        }
        for label in &confirm_texts {
            let res = state
                .bridge
                .call(
                    "query_selector",
                    json!({
                        "tab_id": tab_id,
                        "selector": "button, a, div, span",
                        "text_contains": label,
                        "action": "click"
                    }),
                    8,
                )
                .await;
            if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
                && res.get("found").and_then(|v| v.as_bool()).unwrap_or(false)
            {
                tokio::time::sleep(Duration::from_millis(1200)).await;
                return true;
            }
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
    }

    true
}

enum Job51DeliverOutcome {
    Delivered,
    Skipped,
    DailyLimit,
    Abort,
}

/// 前程无忧 51job 搜索列表页单卡片直投：
/// 直接在 we.51job.com/pc/search 页面定位岗位卡片并点击 `button.btn.apply[trace-name="申请职位-职位下"]`（“投递”）
async fn deliver_job51_search_card(
    state: &Arc<AppState>,
    tab_id: u64,
    job_id: &str,
    title: &str,
    company: &str,
    target_page: usize,
) -> Job51DeliverOutcome {
    for attempt in 0..2 {
        let res = state
            .bridge
            .call(
                "apply_job51_card",
                json!({
                    "tab_id": tab_id,
                    "job_id": job_id,
                    "title": title,
                    "company": company,
                    "target_page": target_page
                }),
                35,
            )
            .await;

        if !res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            let err = res
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("未知错误");
            if err.contains("未知指令") {
                state
                    .push_log(
                        "error",
                        "检测到浏览器中加载的扩展版本过旧，不支持新版 51job 直投！请点击顶部「复制扩展路径」并在扩展管理页重新加载/刷新当前 exe 同目录下的 extension 文件夹。",
                    )
                    .await;
                return Job51DeliverOutcome::Abort;
            }
            state
                .push_log("warn", format!("51job 卡片投递调用失败：{}", err))
                .await;
            return Job51DeliverOutcome::Skipped;
        }

        let status = res.get("status").and_then(|v| v.as_str()).unwrap_or("");
        match status {
            "applied" => return Job51DeliverOutcome::Delivered,
            "already_applied" => {
                state
                    .push_log("info", "该岗位在 51job 已申请，已同步写入去重库并跳过。")
                    .await;
                return Job51DeliverOutcome::Delivered;
            }
            "external_only" => {
                state
                    .push_log(
                        "info",
                        "该岗位需跳转应届生或企业外部招聘平台单独申请，已立即关闭弹窗并跳过。",
                    )
                    .await;
                return Job51DeliverOutcome::Delivered;
            }
            "daily_limit" => {
                state
                    .push_log(
                        "warn",
                        "检测到 51job 今日投递已达上限，已停止本次投递，剩余待投岗位已保留在队列中。",
                    )
                    .await;
                return Job51DeliverOutcome::DailyLimit;
            }
            "need_verify" => {
                if attempt == 0 {
                    let ready = wait_until_element_present(
                        state,
                        tab_id,
                        ".joblist-item button.btn.apply, .joblist-item span.jname",
                        "51job 岗位列表（需登录或滑块验证）",
                        "",
                        0,
                        None,
                    )
                    .await;
                    if state.is_manual_resolved() {
                        return Job51DeliverOutcome::Delivered;
                    }
                    if ready.is_none() || !wait_if_paused(state).await {
                        return Job51DeliverOutcome::Abort;
                    }
                    continue;
                }
                return Job51DeliverOutcome::Skipped;
            }
            _ => {
                let msg = res
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("未在当前搜索页找到该岗位卡片");
                state.push_log("warn", format!("51job 跳过：{}", msg)).await;
                return Job51DeliverOutcome::Skipped;
            }
        }
    }
    Job51DeliverOutcome::Skipped
}

/// 前程无忧 51job 详情页兜底投递流程（兼容旧队列中非 #job51_id 格式的链接）
async fn deliver_single_job51_job(state: &Arc<AppState>, tab_id: u64) -> bool {
    let apply_sel = "button.btn.apply[trace-name='申请职位-职位下'], button.btn.apply, a.apply, button.apply, button, a";

    // 先检查是否已申请
    for done_txt in ["已申请", "已投递"] {
        let check = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": apply_sel,
                    "text_contains": done_txt,
                    "action": "check"
                }),
                6,
            )
            .await;
        if check.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
            && check.get("found").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            state
                .push_log("info", "该岗位在 51job 已申请，已同步写入去重库并跳过。")
                .await;
            return true;
        }
    }

    // 等待“投递 / 申请职位”按钮（超时 8 秒缺失则置顶提醒人工验证）
    let btn = wait_until_element_present(
        state,
        tab_id,
        "button.btn.apply[trace-name='申请职位-职位下'], button.btn.apply, a.apply, button.apply",
        "51job「投递/申请职位」按钮",
        "",
        8,
        None,
    )
    .await;
    if btn.is_none() || !wait_if_paused(state).await {
        return false;
    }

    for txt in ["投递", "申请职位", "立即申请"] {
        let res = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": apply_sel,
                    "text_contains": txt,
                    "action": "click"
                }),
                10,
            )
            .await;
        if res.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
            break;
        }
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;

    // 如有简历选择确认弹窗，点击确认投递
    for label in ["确认投递", "立即投递", "确定"] {
        let res = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": ".el-dialog button, button, a",
                    "text_contains": label,
                    "action": "click"
                }),
                6,
            )
            .await;
        if res.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            break;
        }
    }

    true
}

/// 智联招聘分栏搜索页单卡片直投（不跳转详情页：左侧点击 div.job-card -> 右侧点击 button.job-detail-summary__apply）
async fn deliver_zhilian_search_card(
    state: &Arc<AppState>,
    tab_id: u64,
    job_id: &str,
    title: &str,
    company: &str,
) -> Job51DeliverOutcome {
    for attempt in 0..2 {
        let res = state
            .bridge
            .call(
                "apply_zhilian_card",
                json!({
                    "tab_id": tab_id,
                    "job_id": job_id,
                    "title": title,
                    "company": company
                }),
                35,
            )
            .await;

        if !res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            let err = res
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("未知错误");
            if err.contains("未知指令") {
                state
                    .push_log(
                        "error",
                        "检测到浏览器中加载的扩展版本过旧，不支持新版智联右侧面板直投！请刷新扩展至 0.2.9。",
                    )
                    .await;
                return Job51DeliverOutcome::Abort;
            }
            state
                .push_log("warn", format!("智联卡片投递调用失败：{}", err))
                .await;
            return Job51DeliverOutcome::Skipped;
        }

        let status = res.get("status").and_then(|v| v.as_str()).unwrap_or("");
        match status {
            "applied" => return Job51DeliverOutcome::Delivered,
            "already_applied" => {
                state
                    .push_log("info", "该岗位在智联招聘已投递，已同步写入去重库并跳过。")
                    .await;
                return Job51DeliverOutcome::Delivered;
            }
            "daily_limit" => {
                state
                    .push_log(
                        "warn",
                        "检测到智联招聘今日投递已达上限，已停止本次投递，剩余待投岗位已保留在队列中。",
                    )
                    .await;
                return Job51DeliverOutcome::DailyLimit;
            }
            "need_verify" => {
                if attempt == 0 {
                    let ready = wait_until_element_present(
                        state,
                        tab_id,
                        "div.job-card, button.job-detail-summary__apply",
                        "智联招聘岗位列表（需登录或安全验证）",
                        "",
                        0,
                        None,
                    )
                    .await;
                    if state.is_manual_resolved() {
                        return Job51DeliverOutcome::Delivered;
                    }
                    if ready.is_none() || !wait_if_paused(state).await {
                        return Job51DeliverOutcome::Abort;
                    }
                    continue;
                }
                return Job51DeliverOutcome::Skipped;
            }
            _ => {
                let msg = res
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("未在当前搜索列表中找到该岗位卡片");
                state.push_log("warn", format!("智联跳过：{}", msg)).await;
                return Job51DeliverOutcome::Skipped;
            }
        }
    }
    Job51DeliverOutcome::Skipped
}

/// 智联招聘单岗位投递流程：检测已投递状态（含“继续沟通”）-> 点击“申请职位/立即投递” -> 如有确认弹框点击确认
async fn deliver_single_zhilian_job(state: &Arc<AppState>, tab_id: u64) -> bool {
    let apply_sel = "button.job-detail-summary__apply, button.a-job-apply-button, button.collect-and-apply__btn, button, a, div[role='button'], span";

    for done_txt in ["已投递", "已申请", "继续沟通"] {
        let check = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": apply_sel,
                    "text_contains": done_txt,
                    "action": "check"
                }),
                6,
            )
            .await;
        if check.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
            && check.get("found").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            state
                .push_log("info", "该岗位在智联招聘已投递，已同步写入去重库并跳过。")
                .await;
            return true;
        }
    }

    let btn = wait_until_element_present(
        state,
        tab_id,
        apply_sel,
        "智联招聘「申请职位/立即投递」按钮",
        "申请职位",
        8,
        None,
    )
    .await;
    if btn.is_none() || !wait_if_paused(state).await {
        return false;
    }

    for txt in ["申请职位", "立即投递", "立即申请"] {
        let res = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": apply_sel,
                    "text_contains": txt,
                    "action": "click"
                }),
                10,
            )
            .await;
        if res.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
            break;
        }
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;

    for label in ["确认投递", "立即投递", "确定"] {
        let res = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": "button, a",
                    "text_contains": label,
                    "action": "click"
                }),
                6,
            )
            .await;
        if res.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            break;
        }
    }

    true
}

/// 牛客网单岗位两步投递流程（原生 Chrome 实测 DOM）：
/// 1. 详情页主按钮：button.el-button--primary 「立即申请」
/// 2. 弹出选择简历弹窗 .el-dialog（“申请职位 / 选择投递简历”）-> 点击 .el-dialog button.el-button--primary 「投递简历」
async fn deliver_single_nowcoder_job(state: &Arc<AppState>, tab_id: u64) -> bool {
    let apply_sel = "button.el-button--primary, button, a, div[role='button']";

    // 先检查主操作区按钮是否已处于「已投递 / 已申请 / 继续沟通」状态（仅查按钮，避免正文或导航文字误判）
    for done_txt in ["已投递", "已申请", "继续沟通"] {
        let check = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": "button.el-button, button, a, div[role='button']",
                    "text_contains": done_txt,
                    "action": "check"
                }),
                6,
            )
            .await;
        if check.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
            && check.get("found").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            state
                .push_log(
                    "info",
                    format!("该岗位在牛客网已显示「{}」，已同步写入去重库并跳过。", done_txt),
                )
                .await;
            return true;
        }
    }

    // 第 1 步：等待并点击详情页「立即申请」按钮
    let btn = wait_until_element_present(
        state,
        tab_id,
        apply_sel,
        "牛客网「立即申请」按钮",
        "立即申请",
        8,
        None,
    )
    .await;
    if btn.is_none() || !wait_if_paused(state).await {
        return false;
    }

    for attempt in 0..2 {
        let click_step1 = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": "button.el-button--primary, button",
                    "text_contains": "立即申请",
                    "action": "click"
                }),
                10,
            )
            .await;
        if !click_step1.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
            let _ = state
                .bridge
                .call(
                    "query_selector",
                    json!({
                        "tab_id": tab_id,
                        "selector": apply_sel,
                        "text_contains": "立即投递",
                        "action": "click"
                    }),
                    10,
                )
                .await;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
        match wait_if_login_or_risk_challenge(state, tab_id, "nowcoder", true).await {
            None => return false,
            Some(true) if attempt == 0 => continue,
            _ => break,
        }
    }

    // 第 2 步：轮询等待选择简历弹窗 .el-dialog 出现并点击「投递简历」（最多等待 5 秒）
    let mut step2_clicked = false;
    for _ in 0..16 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        if !wait_if_paused(state).await {
            return false;
        }
        for label in ["投递简历", "确认投递", "立即投递", "确定", "提交"] {
            let res = state
                .bridge
                .call(
                    "query_selector",
                    json!({
                        "tab_id": tab_id,
                        "selector": ".el-dialog button.el-button--primary, .el-dialog button, .el-dialog__wrapper button",
                        "text_contains": label,
                        "action": "click"
                    }),
                    6,
                )
                .await;
            if res.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
                step2_clicked = true;
                tokio::time::sleep(Duration::from_millis(700)).await;
                break;
            }
        }
        if step2_clicked {
            break;
        }
        // 若未弹窗但按钮已直接变为「已投递/已申请」，也视为完成
        let done_now = state
            .bridge
            .call(
                "query_selector",
                json!({
                    "tab_id": tab_id,
                    "selector": "button.el-button, button",
                    "text_contains": "已投递",
                    "action": "check"
                }),
                5,
            )
            .await;
        if done_now.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
            step2_clicked = true;
            break;
        }
    }

    if !step2_clicked {
        state
            .push_log(
                "warn",
                "牛客网点击「立即申请」后未检测到弹窗内的「投递简历」按钮（可能是外链网申岗位或需登录），已跳过。",
            )
            .await;
        return false;
    }

    true
}

/// 阶段 2：单标签页复用投递（支持单平台或作为多平台并发中的独立异步任务）
pub async fn deliver_queue(
    state: Arc<AppState>,
    cfg: DeliverConfig,
    multi_mode: bool,
) -> Result<(), String> {
    let platform = normalize_platform(&cfg.platform);
    let open_active = !cfg.background_tab && !multi_mode;
    let pending = state.db.list_pending_jobs(platform)?;
    if pending.is_empty() {
        state
            .push_platform_log(
                platform,
                multi_mode,
                "info",
                "当前平台数据库中暂无待投递岗位，请先执行采集。",
            )
            .await;
        return Ok(());
    }

    let img_payload = if platform == "boss" && !cfg.image_path.trim().is_empty() {
        Some(load_image_payload(&cfg.image_path)?)
    } else {
        None
    };

    state
        .push_platform_log(
            platform,
            multi_mode,
            "info",
            format!(
                "开始批量投递：待投递 {} 个岗位，间隔 {} 秒，单标签页复用（{}）。",
                pending.len(),
                cfg.interval_secs,
                if open_active { "前台可见" } else { "后台静默" }
            ),
        )
        .await;

    let total = pending.len();
    let mut deliver_tab_id: Option<u64> = None;
    let mut current_job51_search_url: Option<String> = None;

    for (idx, job) in pending.into_iter().enumerate() {
        if !wait_if_paused(&state).await {
            state
                .push_platform_log(platform, multi_mode, "warn", "收到停止指令，已安全中止投递。")
                .await;
            break;
        }

        let (remaining_pending, _, delivered_today) = state.db.count_stats(platform);
        if cfg.daily_limit > 0 && delivered_today >= cfg.daily_limit {
            state
                .push_platform_log(
                    platform,
                    multi_mode,
                    "warn",
                    format!(
                        "今日已投递 {}/{} 个岗位，已达到每日上限。剩余 {} 个待投岗位已保留在队列中，次日可直接点击“仅投递队列”继续。",
                        delivered_today, cfg.daily_limit, remaining_pending
                    ),
                )
                .await;
            break;
        }

        let seq = idx + 1;
        let salary_display = if job.salary.is_empty() {
            String::new()
        } else {
            format!(" ({})", job.salary)
        };
        let detail = format!("[{}/{}] {} | {}", seq, total, job.title, job.company);
        state
            .update_platform_task(platform, "delivering", detail.clone())
            .await;
        if !multi_mode {
            state.set_phase("delivering", detail).await;
        }
        state
            .push_platform_log(
                platform,
                multi_mode,
                "info",
                format!("[{}/{}] {} | {}{}", seq, total, job.title, job.company, salary_display),
            )
            .await;

        let job_started = Instant::now();

        let job51_card_target = if platform == "job51" {
            parse_job51_url(&job.url)
        } else {
            None
        };
        let zhilian_card_target = if platform == "zhilian" {
            parse_zhilian_url(&job.url)
        } else {
            None
        };
        let in_page_search_url: Option<&str> = job51_card_target
            .as_ref()
            .map(|(base, _, _)| base.as_str())
            .or_else(|| zhilian_card_target.as_ref().map(|(base, _)| base.as_str()));
        let target_nav_url = in_page_search_url.unwrap_or(job.url.as_str());

        let tab_id = match deliver_tab_id {
            None => {
                let open_res = state
                    .bridge
                    .call(
                        "open_tab",
                        json!({ "url": target_nav_url, "active": open_active }),
                        20,
                    )
                    .await;
                if !open_res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                    state
                        .push_log(
                            "warn",
                            format!(
                                "打开投递标签页失败: {}",
                                open_res.get("error").and_then(|v| v.as_str()).unwrap_or("未知错误")
                            ),
                        )
                        .await;
                    continue;
                }
                let tid = open_res.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0);
                deliver_tab_id = Some(tid);
                current_job51_search_url = in_page_search_url.map(|s| s.to_string());
                tid
            }
            Some(tid) => {
                // 51job / 智联同一搜索列表页内的多个岗位无需重复刷新页面，直接复用当前分栏搜索页连续投递
                if in_page_search_url.is_some()
                    && current_job51_search_url.as_deref() == in_page_search_url
                {
                    tid
                } else {
                    let go_res = state
                        .bridge
                        .call("goto", json!({ "tab_id": tid, "url": target_nav_url }), 20)
                        .await;
                    if !go_res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                        let reopen = state
                            .bridge
                            .call(
                                "open_tab",
                                json!({ "url": target_nav_url, "active": open_active }),
                                20,
                            )
                            .await;
                        if !reopen.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                            continue;
                        }
                        let new_tid = reopen.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0);
                        deliver_tab_id = Some(new_tid);
                        current_job51_search_url = in_page_search_url.map(|s| s.to_string());
                        new_tid
                    } else {
                        current_job51_search_url = in_page_search_url.map(|s| s.to_string());
                        tid
                    }
                }
            }
        };

        state.clear_manual_resolved();

        // 投递前先检测是否因会话过期跳转登录页或弹出登录/风控拦截；检测到则置顶提醒等待人工完成后再继续
        if wait_if_login_or_risk_challenge(&state, tab_id, platform, true)
            .await
            .is_none()
        {
            break;
        }

        let mut stop_delivery_loop = false;
        let mut delivered_ok = if state.is_manual_resolved() {
            true
        } else if platform == "liepin" {
            deliver_single_liepin_job(&state, tab_id).await
        } else if platform == "shixiseng" {
            deliver_single_shixiseng_job(&state, tab_id).await
        } else if platform == "job51" {
            if let Some((_, ref jid, page_num)) = job51_card_target {
                match deliver_job51_search_card(&state, tab_id, jid, &job.title, &job.company, page_num).await {
                    Job51DeliverOutcome::Delivered => true,
                    Job51DeliverOutcome::Skipped => false,
                    Job51DeliverOutcome::DailyLimit | Job51DeliverOutcome::Abort => {
                        stop_delivery_loop = true;
                        false
                    }
                }
            } else {
                deliver_single_job51_job(&state, tab_id).await
            }
        } else if platform == "zhilian" {
            if let Some((_, ref jid)) = zhilian_card_target {
                match deliver_zhilian_search_card(&state, tab_id, jid, &job.title, &job.company).await {
                    Job51DeliverOutcome::Delivered => true,
                    Job51DeliverOutcome::Skipped => false,
                    Job51DeliverOutcome::DailyLimit | Job51DeliverOutcome::Abort => {
                        stop_delivery_loop = true;
                        false
                    }
                }
            } else {
                deliver_single_zhilian_job(&state, tab_id).await
            }
        } else if platform == "nowcoder" {
            deliver_single_nowcoder_job(&state, tab_id).await
        } else {
            let chat_btn_selector = "a.btn-startchat, a.op-btn-chat";
            let btn_found = wait_until_element_present(
                &state,
                tab_id,
                chat_btn_selector,
                "立即沟通/继续沟通按钮",
                "",
                8,
                None,
            )
            .await;

            if let Some(ref btn_info) = btn_found
                && wait_if_paused(&state).await
            {
                let btn_txt = btn_info.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if btn_txt.contains("继续沟通") {
                    state
                        .push_platform_log(
                            platform,
                            multi_mode,
                            "info",
                            "该岗位在 BOSS直聘已显示「继续沟通」，已同步写入去重库并跳过。",
                        )
                        .await;
                    true
                } else {
                    let _ = state
                        .bridge
                        .call(
                            "query_selector",
                            json!({
                                "tab_id": tab_id,
                                "selector": chat_btn_selector,
                                "action": "click"
                            }),
                            10,
                        )
                        .await;

                    let chat_input_selector =
                        "div#chat-input.chat-input[contenteditable='true'], #chat-input, textarea.input-area";
                    let greet_confirm = ".greet-boss-dialog .greet-boss-footer a.sure-btn";
                    let input_found = wait_until_element_present(
                        &state,
                        tab_id,
                        chat_input_selector,
                        "聊天输入框",
                        "",
                        10,
                        Some(greet_confirm),
                    )
                    .await;

                    if input_found.is_some() && wait_if_paused(&state).await {
                        if !cfg.greeting.trim().is_empty() {
                            let _ = state
                                .bridge
                                .call(
                                    "query_selector",
                                    json!({
                                        "tab_id": tab_id,
                                        "selector": chat_input_selector,
                                        "action": "type",
                                        "text": cfg.greeting
                                    }),
                                    10,
                                )
                                .await;
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            let _ = state
                                .bridge
                                .call(
                                    "query_selector",
                                    json!({
                                        "tab_id": tab_id,
                                        "selector": "button[type='send'], button.btn-send, .btn-send",
                                        "action": "click"
                                    }),
                                    10,
                                )
                                .await;
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }

                        if let Some(ref payload) = img_payload {
                            send_image_in_chat(&state, tab_id, payload).await;
                        }
                        true
                    } else {
                        false
                    }
                }
            } else {
                false
            }
        };

        let resolved_manually = state.take_manual_resolved();
        if resolved_manually {
            delivered_ok = true;
            stop_delivery_loop = false;
        }

        if delivered_ok {
            let _ = state.db.mark_delivered(platform, &job.url);
            {
                let mut st = state.status.lock().await;
                st.session_success += 1;
            }
            state.add_platform_delivered(platform, 1).await;
            if !multi_mode {
                state.refresh_counts_for(platform).await;
            }
            state
                .push_platform_log(
                    platform,
                    multi_mode,
                    "ok",
                    format!(
                        "[{}/{}] {}：{} | {}{}",
                        seq,
                        total,
                        if resolved_manually { "已手动确认解决并记为投递完成" } else { "投递完成" },
                        job.title,
                        job.company,
                        salary_display
                    ),
                )
                .await;
        } else if !stop_delivery_loop && !state.should_stop() {
            // 投递未成功：累计失败计数；前 2 次继续保留在「待投岗位」中，第 3 次仍失败则自动删除
            match state.db.record_delivery_failure(platform, &job.url, 3) {
                Ok((count, true)) => {
                    state.add_platform_delivered(platform, 0).await;
                    if !multi_mode {
                        state.refresh_counts_for(platform).await;
                    }
                    state
                        .push_platform_log(
                            platform,
                            multi_mode,
                            "warn",
                            format!(
                                "[{}/{}] 该岗位已连续 {} 次投递失败，已自动从「待投岗位」中删除：{} | {}",
                                seq, total, count, job.title, job.company
                            ),
                        )
                        .await;
                }
                Ok((count, false)) => {
                    state
                        .push_platform_log(
                            platform,
                            multi_mode,
                            "warn",
                            format!(
                                "[{}/{}] 投递未成功（累计失败 {}/3 次，继续保留在「待投岗位」中，满 3 次自动删除）：{} | {}",
                                seq, total, count, job.title, job.company
                            ),
                        )
                        .await;
                }
                Err(_) => {}
            }
        }

        if stop_delivery_loop {
            break;
        }

        if seq < total && !state.should_stop() {
            // 按单次投递起始时间扣除页面操作本身耗时，确保总节奏贴近设定的 interval_secs（保底 250ms 缓冲）
            let target_gap = Duration::from_secs(cfg.interval_secs.max(1));
            let remaining_gap = target_gap
                .saturating_sub(job_started.elapsed())
                .max(Duration::from_millis(250));
            tokio::time::sleep(remaining_gap).await;
        }
    }

    if let Some(tid) = deliver_tab_id {
        let _ = state
            .bridge
            .call("close_tab", json!({ "tab_id": tid }), 5)
            .await;
    }

    Ok(())
}

async fn run_single_platform_pipeline(
    state: Arc<AppState>,
    cfg: DeliverConfig,
    mode: String,
    multi_mode: bool,
) -> Result<(), String> {
    let platform = normalize_platform(&cfg.platform);
    let result = match mode.as_str() {
        "collect" => collect_all_keywords(state.clone(), cfg, multi_mode).await,
        "deliver" => deliver_queue(state.clone(), cfg, multi_mode).await,
        _ => match collect_all_keywords(state.clone(), cfg.clone(), multi_mode).await {
            Ok(_) if !state.should_stop() => deliver_queue(state.clone(), cfg, multi_mode).await,
            Ok(_) => Ok(()),
            Err(e) => Err(e),
        },
    };

    match &result {
        Ok(_) if state.should_stop() => {
            state
                .update_platform_task(platform, "stopped", "已停止")
                .await;
        }
        Ok(_) => {
            state.update_platform_task(platform, "done", "已完成").await;
        }
        Err(err) => {
            state
                .update_platform_task(platform, "error", err.clone())
                .await;
            state
                .push_platform_log(platform, multi_mode, "error", err.clone())
                .await;
        }
    }
    result
}

pub async fn run_job_mode(state: Arc<AppState>, cfg: DeliverConfig, mode: String) {
    state.stop_flag.store(false, Ordering::SeqCst);
    state.pause_flag.store(false, Ordering::SeqCst);
    state
        .skip_on_error_flag
        .store(cfg.skip_on_error, Ordering::SeqCst);
    {
        let mut st = state.status.lock().await;
        st.session_success = 0;
        st.city_progress.clear();
    }

    let targets = effective_selected_platforms(&cfg);
    state.init_platform_tasks(&targets).await;

    if targets.len() <= 1 {
        let mut single_cfg = cfg;
        single_cfg.platform = targets[0].to_string();
        let res = run_single_platform_pipeline(state.clone(), single_cfg, mode, false).await;
        if res.is_ok() && !state.should_stop() {
            state.push_log("ok", "当前任务已全部完成。").await;
        }
    } else {
        let names: Vec<&str> = targets.iter().map(|p| platform_label(p)).collect();
        let summary = format!("多平台并发运行中（{}）", names.join(" / "));
        let initial_phase = if mode == "deliver" {
            "delivering"
        } else {
            "collecting"
        };
        state.set_phase(initial_phase, summary).await;
        state
            .push_log(
                "info",
                format!(
                    "开始多平台异步并发任务（共 {} 个平台：{}），各平台在独立后台标签页并行运行。",
                    targets.len(),
                    names.join("、")
                ),
            )
            .await;

        let mut join_set = tokio::task::JoinSet::new();
        for plat in targets {
            let task_state = state.clone();
            let mut task_cfg = cfg.clone();
            task_cfg.platform = plat.to_string();
            let task_mode = mode.clone();
            join_set.spawn(async move {
                let _ = run_single_platform_pipeline(task_state, task_cfg, task_mode, true).await;
            });
        }

        while join_set.join_next().await.is_some() {}

        if !state.should_stop() {
            state
                .push_log(
                    "ok",
                    format!("多平台并发任务已全部完成（{}）。", names.join("、")),
                )
                .await;
        }
    }

    state.set_phase("idle", "").await;
    state.refresh_counts().await;
}
