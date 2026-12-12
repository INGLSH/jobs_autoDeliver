//! browser.rs —— 路径管理、内嵌扩展释放、Chrome/Edge 探测与拉起模块
//!
//! 路径规范：
//! - 日志文件：    <exe同目录>\boss-deliver.log
//! - SQLite 库：   <exe同目录>\boss-deliver.db
//! - 扩展目录：    <exe同目录>\extension\
//! - 浏览器缓存：  %LOCALAPPDATA%\BossAutoDeliver\browser_profile\（避免把数百 MB 缓存塞在 exe 同目录）

use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const MANIFEST_JSON: &str = include_str!("../extension/manifest.json");
const BACKGROUND_JS: &str = include_str!("../extension/background.js");
const CONTENT_JS: &str = include_str!("../extension/content.js");

#[derive(Debug, Clone, Serialize)]
pub struct BrowserEnvInfo {
    pub extension_dir: String,
    pub log_file: String,
    pub db_file: String,
    pub chrome_path: Option<String>,
    pub edge_path: Option<String>,
}

/// 返回当前 exe 所在的目录
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 唯一日志文件路径：<exe同目录>\boss-deliver.log
pub fn log_file_path() -> PathBuf {
    exe_dir().join("boss-deliver.log")
}

/// SQLite 数据库文件路径：<exe同目录>\boss-deliver.db
pub fn db_file_path() -> PathBuf {
    exe_dir().join("boss-deliver.db")
}

/// 上传的图片简历存放目录：<exe同目录>\resumes\
pub fn resumes_dir() -> PathBuf {
    let dir = exe_dir().join("resumes");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// 浏览器独立用户配置目录（放在 %LOCALAPPDATA%，保持 exe 目录整洁）
pub fn browser_profile_root() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("BossAutoDeliver").join("browser_profile")
    } else {
        exe_dir().join("browser_profile")
    }
}

/// 将内嵌的 3 个扩展文件释放到 <exe同目录>\extension\
pub fn extract_embedded_extension() -> std::io::Result<PathBuf> {
    let ext_dir = exe_dir().join("extension");
    fs::create_dir_all(&ext_dir)?;
    fs::write(ext_dir.join("manifest.json"), MANIFEST_JSON)?;
    fs::write(ext_dir.join("background.js"), BACKGROUND_JS)?;
    fs::write(ext_dir.join("content.js"), CONTENT_JS)?;
    Ok(ext_dir)
}

pub fn find_chrome_exe() -> Option<PathBuf> {
    let mut candidates = vec![
        PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
        PathBuf::from(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"),
    ];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join(r"Google\Chrome\Application\chrome.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn find_edge_exe() -> Option<PathBuf> {
    let mut candidates = vec![
        PathBuf::from(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
        PathBuf::from(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
    ];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join(r"Microsoft\Edge\Application\msedge.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn detect_env_info() -> BrowserEnvInfo {
    BrowserEnvInfo {
        extension_dir: exe_dir().join("extension").to_string_lossy().to_string(),
        log_file: log_file_path().to_string_lossy().to_string(),
        db_file: db_file_path().to_string_lossy().to_string(),
        chrome_path: find_chrome_exe().map(|p| p.to_string_lossy().to_string()),
        edge_path: find_edge_exe().map(|p| p.to_string_lossy().to_string()),
    }
}

/// 尝试使用 --load-extension + 独立 --user-data-dir 拉起 Edge 或 Chrome
pub fn launch_browser_with_extension(browser_kind: &str, start_url: &str) -> Result<String, String> {
    let ext_dir = extract_embedded_extension().map_err(|e| format!("释放扩展文件失败: {}", e))?;
    let profile_dir = browser_profile_root().join(browser_kind);
    fs::create_dir_all(&profile_dir).map_err(|e| format!("创建浏览器配置目录失败: {}", e))?;

    let exe_path = match browser_kind {
        "edge" => find_edge_exe().ok_or_else(|| "未找到 Microsoft Edge (msedge.exe)".to_string())?,
        "chrome" => find_chrome_exe().ok_or_else(|| "未找到 Google Chrome (chrome.exe)".to_string())?,
        _ => return Err(format!("不支持的浏览器类型: {}", browser_kind)),
    };

    let ext_arg = format!("--load-extension={}", ext_dir.to_string_lossy());
    let profile_arg = format!("--user-data-dir={}", profile_dir.to_string_lossy());

    Command::new(&exe_path)
        .arg(&profile_arg)
        .arg(&ext_arg)
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg(start_url)
        .spawn()
        .map_err(|e| format!("启动浏览器失败: {}", e))?;

    Ok(format!("已启动 {}（扩展目录：{}）", exe_path.display(), ext_dir.display()))
}

/// 无黑窗地在系统默认浏览器中打开指定 URL
pub fn open_url_in_default_browser(url: &str) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let _ = Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

pub fn open_folder_in_explorer(dir: &Path) {
    let _ = Command::new("explorer").arg(dir).spawn();
}
