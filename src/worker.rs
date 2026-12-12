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
    DeliverConfig, JobItem, build_search_url, city_display_name, decode_boss_salary,
    effective_cities, split_keywords,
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
}

pub struct AppState {
    pub bridge: Arc<BrowserBridge>,
    pub db: Arc<JobDb>,
    pub stop_flag: AtomicBool,
    pub pause_flag: AtomicBool,
    pub status: Mutex<WorkerStatus>,
    pub logs: Mutex<VecDeque<LogEntry>>,
    log_file_lock: std::sync::Mutex<()>,
}

impl AppState {
    pub fn new(bridge: Arc<BrowserBridge>, db: Arc<JobDb>) -> Arc<Self> {
        let (pending, delivered, delivered_today) = db.count_stats(PLATFORM_BOSS);
        let daily_limit = db.load_config().daily_limit;
        Arc::new(Self {
            bridge,
            db,
            stop_flag: AtomicBool::new(false),
            pause_flag: AtomicBool::new(false),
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
            }),
            logs: Mutex::new(VecDeque::with_capacity(400)),
            log_file_lock: std::sync::Mutex::new(()),
        })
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

    pub async fn refresh_counts(&self) {
        let (pending, delivered, delivered_today) = self.db.count_stats(PLATFORM_BOSS);
        let daily_limit = self.db.load_config().daily_limit;
        let mut st = self.status.lock().await;
        st.queue_total = pending;
        st.delivered_total = delivered;
        st.delivered_today = delivered_today;
        st.daily_limit = daily_limit;
    }

    pub fn should_stop(&self) -> bool {
        self.stop_flag.load(Ordering::SeqCst)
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

async fn wait_until_element_present(
    state: &Arc<AppState>,
    tab_id: u64,
    selector: &str,
    label: &str,
    initial_timeout_secs: u64,
    auto_click_confirm_selector: Option<&str>,
) -> Option<Value> {
    let start = Instant::now();
    let mut alerted = false;
    let mut confirmed_clicked = false;
    let prev_phase = state.status.lock().await.phase.clone();

    loop {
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
            alerted = true;
            let msg = format!(
                "未检测到【{}】，疑似出现风控验证，请在浏览器完成验证，完成后脚本自动继续。",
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
                .call(
                    "notify",
                    json!({
                        "tab_id": tab_id,
                        "title": "Boss直聘自动投递：需要人工验证",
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

        tokio::time::sleep(Duration::from_millis(1500)).await;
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

/// 阶段 1：按 城市 -> 关键词 依次采集，每完成一个关键词立刻写入 SQLite 去重并更新城市进度
pub async fn collect_all_keywords(state: Arc<AppState>, cfg: DeliverConfig) -> Result<(), String> {
    let keywords = split_keywords(&cfg.keywords);
    if keywords.is_empty() {
        return Err("请至少填写一个岗位搜索关键词".to_string());
    }
    let cities = effective_cities(&cfg);
    let per_kw = cfg.per_keyword_count.max(1);
    let mut search_tab_id: Option<u64> = None;
    let mut session_new_total = 0usize;

    // 清空上一轮的城市进度记录
    {
        let mut st = state.status.lock().await;
        st.city_progress.clear();
    }

    for (city_idx, city_code) in cities.iter().enumerate() {
        if !wait_if_paused(&state).await {
            break;
        }

        let city_name = city_display_name(&cfg, city_code);
        state
            .push_log("info", format!("开始采集「{}」的岗位", city_name))
            .await;

        {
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

            let search_url = build_search_url(&cfg, city_code, kw);
            state
                .set_phase("collecting", format!("正在采集「{}」- 关键词「{}」", city_name, kw))
                .await;

            // 复用同一个采集标签页，减少反复开关开销
            let tab_id = match search_tab_id {
                None => {
                    let res = state
                        .bridge
                        .call(
                            "open_tab",
                            json!({ "url": search_url, "active": !cfg.background_tab }),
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
                        // 若标签页被手动关闭，重新打开一个继续
                        let reopen = state
                            .bridge
                            .call(
                                "open_tab",
                                json!({ "url": search_url, "active": !cfg.background_tab }),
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
                "li.job-card-box, li.job-card-wrapper, a[href*='/job_detail/']",
                &format!("「{}」关键词「{}」的岗位列表", city_name, kw),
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
                    json!({ "tab_id": tab_id, "target": per_kw }),
                    timeout_secs,
                )
                .await;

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
                            salary: decode_boss_salary(raw_salary),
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

            // 立刻写入 SQLite 数据库并自动去重（跳过历史上已投递或已入队的岗位）
            let new_count = state
                .db
                .insert_collected_jobs(PLATFORM_BOSS, &batch)
                .unwrap_or(0);
            session_new_total += new_count;
            state.refresh_counts().await;

            {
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
                .push_log(
                    "ok",
                    format!("- 关键词「{}」，搜索到{}个新岗位", kw, new_count),
                )
                .await;
        }

        if state.should_stop() {
            break;
        }

        {
            let mut st = state.status.lock().await;
            if let Some(cp) = st.city_progress.get_mut(city_idx) {
                cp.done = true;
                cp.total_after_city = session_new_total;
            }
        }
        state
            .push_log(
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
    state.refresh_counts().await;
    Ok(())
}

/// 阶段 2：单标签页复用投递（只开 1 个新标签页，全程通过 goto 复用投递，减少浏览器开销）
pub async fn deliver_queue(state: Arc<AppState>, cfg: DeliverConfig) -> Result<(), String> {
    let pending = state.db.list_pending_jobs(PLATFORM_BOSS)?;
    if pending.is_empty() {
        state
            .push_log("info", "数据库中暂无待投递岗位，请先执行采集。")
            .await;
        return Ok(());
    }

    let img_payload = if cfg.image_path.trim().is_empty() {
        None
    } else {
        Some(load_image_payload(&cfg.image_path)?)
    };

    state
        .push_log(
            "info",
            format!(
                "开始批量投递：待投递 {} 个岗位，间隔 {} 秒，单标签页复用（{}）。",
                pending.len(),
                cfg.interval_secs,
                if cfg.background_tab { "后台静默" } else { "前台可见" }
            ),
        )
        .await;

    let total = pending.len();
    let mut deliver_tab_id: Option<u64> = None;

    for (idx, job) in pending.into_iter().enumerate() {
        if !wait_if_paused(&state).await {
            state.push_log("warn", "收到停止指令，已安全中止投递。").await;
            break;
        }

        // 检查每日投递上限（Boss直聘默认每日上限 150 个）；达到后保留剩余待投队列供次日继续
        let (remaining_pending, _, delivered_today) = state.db.count_stats(PLATFORM_BOSS);
        if cfg.daily_limit > 0 && delivered_today >= cfg.daily_limit {
            state
                .push_log(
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
        state
            .set_phase(
                "delivering",
                format!("[{}/{}] {} | {}", seq, total, job.title, job.company),
            )
            .await;
        state
            .push_log(
                "info",
                format!("[{}/{}] {} | {}{}", seq, total, job.title, job.company, salary_display),
            )
            .await;

        // 复用单个投递标签页：第 1 个岗位 open_tab，后续全部 goto 跳转，不关闭标签页
        let tab_id = match deliver_tab_id {
            None => {
                let open_res = state
                    .bridge
                    .call(
                        "open_tab",
                        json!({ "url": job.url, "active": !cfg.background_tab }),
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
                tid
            }
            Some(tid) => {
                let go_res = state
                    .bridge
                    .call("goto", json!({ "tab_id": tid, "url": job.url }), 20)
                    .await;
                if !go_res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                    // 兜底：若该标签页被人为关闭，重新开一个继续复用
                    let reopen = state
                        .bridge
                        .call(
                            "open_tab",
                            json!({ "url": job.url, "active": !cfg.background_tab }),
                            20,
                        )
                        .await;
                    if !reopen.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                        continue;
                    }
                    let new_tid = reopen.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0);
                    deliver_tab_id = Some(new_tid);
                    new_tid
                } else {
                    tid
                }
            }
        };

        // 1. 等待“立即沟通 / 继续沟通”按钮（缺失则置顶提醒人工验证）
        let chat_btn_selector = "a.btn-startchat, a.op-btn-chat";
        let btn_found = wait_until_element_present(
            &state,
            tab_id,
            chat_btn_selector,
            "立即沟通/继续沟通按钮",
            8,
            None,
        )
        .await;

        if btn_found.is_some() && wait_if_paused(&state).await {
            // 2. 点击沟通按钮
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

            // 3. 等待进入聊天页并检测到真正聊天输入框（期间自动点掉 .greet-boss-dialog 确认框）
            let chat_input_selector =
                "div#chat-input.chat-input[contenteditable='true'], #chat-input, textarea.input-area";
            let greet_confirm = ".greet-boss-dialog .greet-boss-footer a.sure-btn";
            let input_found = wait_until_element_present(
                &state,
                tab_id,
                chat_input_selector,
                "聊天输入框",
                10,
                Some(greet_confirm),
            )
            .await;

            if input_found.is_some() && wait_if_paused(&state).await {
                // 4. 输入打招呼文字并点击发送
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

                // 5. 发送本地图片简历（如已配置）
                if let Some(ref payload) = img_payload {
                    send_image_in_chat(&state, tab_id, payload).await;
                }

                // 6. 在 SQLite 中标记为已投递
                let _ = state.db.mark_delivered(PLATFORM_BOSS, &job.url);
                {
                    let mut st = state.status.lock().await;
                    st.session_success += 1;
                }
                state.refresh_counts().await;
                state
                    .push_log(
                        "ok",
                        format!("[{}/{}] 投递完成：{} | {}{}", seq, total, job.title, job.company, salary_display),
                    )
                    .await;
            }
        }

        if seq < total && !state.should_stop() {
            tokio::time::sleep(Duration::from_secs(cfg.interval_secs.max(1))).await;
        }
    }

    // 全部投递完成或停止后，统一关闭这 1 个复用标签页
    if let Some(tid) = deliver_tab_id {
        let _ = state
            .bridge
            .call("close_tab", json!({ "tab_id": tid }), 5)
            .await;
    }

    Ok(())
}

pub async fn run_job_mode(state: Arc<AppState>, cfg: DeliverConfig, mode: String) {
    state.stop_flag.store(false, Ordering::SeqCst);
    state.pause_flag.store(false, Ordering::SeqCst);
    {
        let mut st = state.status.lock().await;
        st.session_success = 0;
    }

    let result = match mode.as_str() {
        "collect" => collect_all_keywords(state.clone(), cfg).await,
        "deliver" => deliver_queue(state.clone(), cfg).await,
        _ => match collect_all_keywords(state.clone(), cfg.clone()).await {
            Ok(_) if !state.should_stop() => deliver_queue(state.clone(), cfg).await,
            Ok(_) => Ok(()),
            Err(e) => Err(e),
        },
    };

    if let Err(err) = result {
        state.push_log("error", err).await;
    } else if !state.should_stop() {
        state.push_log("ok", "当前任务已全部完成。").await;
    }
    state.set_phase("idle", "").await;
    state.refresh_counts().await;
}
