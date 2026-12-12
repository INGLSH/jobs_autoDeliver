//! config.rs —— 搜索筛选参数、Boss直聘 URL 构造、城市名映射与薪资字体解码

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomCity {
    pub name: String,
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliverConfig {
    /// 岗位搜索关键词，支持中英文逗号或顿号分隔
    #[serde(default)]
    pub keywords: String,
    /// 每个（城市 × 关键词）采集的岗位数量上限（触底自动提前停止）
    #[serde(default = "default_per_keyword_count")]
    pub per_keyword_count: usize,
    /// 多城市代码列表（如 ["101190100", "101020100"]，空数组表示不限城市）
    #[serde(default)]
    pub cities: Vec<String>,
    /// 用户自定义添加的城市选项（持久保存在 SQLite 配置中）
    #[serde(default)]
    pub custom_cities: Vec<CustomCity>,
    /// 职位类型编码列表
    #[serde(default)]
    pub positions: Vec<String>,
    /// 自定义补充职位编码（逗号分隔）
    #[serde(default)]
    pub position_custom: String,
    /// 求职类型："" 不限 / "1901" 全职 / "1902" 实习 / "1903" 兼职
    #[serde(default)]
    pub job_type: String,
    /// 学历要求代码列表（空数组表示不限）
    #[serde(default)]
    pub degree: Vec<String>,
    /// 打招呼文字内容
    #[serde(default)]
    pub greeting: String,
    /// 本地图片简历绝对路径（留空则只发文字）
    #[serde(default)]
    pub image_path: String,
    /// 两个岗位之间的投递间隔（秒），默认 2 秒
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u64,
    /// 每日最大投递数量（Boss直聘默认上限 150，0 表示不限制）
    #[serde(default = "default_daily_limit")]
    pub daily_limit: usize,
    /// 是否使用后台静默新标签页投递
    #[serde(default = "default_background_tab")]
    pub background_tab: bool,
}

fn default_per_keyword_count() -> usize {
    30
}
fn default_interval_secs() -> u64 {
    2
}
fn default_daily_limit() -> usize {
    150
}
fn default_background_tab() -> bool {
    true
}

impl Default for DeliverConfig {
    fn default() -> Self {
        Self {
            keywords: "ai应用开发".to_string(),
            per_keyword_count: 30,
            cities: vec!["101190100".to_string()],
            custom_cities: Vec::new(),
            positions: Vec::new(),
            position_custom: String::new(),
            job_type: String::new(),
            degree: vec!["203".to_string()],
            greeting: "您好，看到贵司岗位与我的背景很匹配，希望能有机会进一步沟通，附上我的简历请您查收。".to_string(),
            image_path: String::new(),
            interval_secs: 2,
            daily_limit: 150,
            background_tab: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobItem {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub company: String,
    #[serde(default)]
    pub salary: String,
    #[serde(default)]
    pub area: String,
    #[serde(default)]
    pub city_code: String,
    #[serde(default)]
    pub keyword: String,
}

/// 将城市代码解析为可读中文名称（优先查用户自定义城市，其次查内置城市表）
pub fn city_display_name(cfg: &DeliverConfig, code: &str) -> String {
    let c = code.trim();
    if c.is_empty() {
        return "不限城市".to_string();
    }
    if let Some(custom) = cfg.custom_cities.iter().find(|item| item.code.trim() == c)
        && !custom.name.trim().is_empty()
    {
        return custom.name.trim().to_string();
    }
    match c {
        "100010000" => "全国",
        "101190100" => "南京",
        "101020100" => "上海",
        "101010100" => "北京",
        "101210100" => "杭州",
        "101190400" => "苏州",
        "101280600" => "深圳",
        "101280100" => "广州",
        "101270100" => "成都",
        "101200100" => "武汉",
        "101110100" => "西安",
        "101220100" => "合肥",
        "101250100" => "长沙",
        "101040100" => "重庆",
        "101030100" => "天津",
        "101190200" => "无锡",
        "101210400" => "宁波",
        "101230200" => "厦门",
        "101120100" => "济南",
        "101120200" => "青岛",
        "101180100" => "郑州",
        _ => return c.to_string(),
    }
    .to_string()
}

/// 解码 Boss 直聘薪资混淆字体（支持 U+E031..U+E03A 及 U+E8F0..U+E8F9）
pub fn decode_boss_salary(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let code = ch as u32;
        if (0xE031..=0xE03A).contains(&code) {
            if let Some(digit) = char::from_u32('0' as u32 + (code - 0xE031)) {
                out.push(digit);
            }
        } else if (0xE8F0..=0xE8F9).contains(&code) {
            if let Some(digit) = char::from_u32('0' as u32 + (code - 0xE8F0)) {
                out.push(digit);
            }
        } else if (0xE000..=0xF8FF).contains(&code) {
            // 过滤其他不可渲染的私有区字符
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

/// 将用户输入的关键词按中文逗号、英文逗号、顿号、分号、换行拆分并去重
pub fn split_keywords(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for part in raw.split([',', '，', '、', '\n', ';', '；']) {
        let trimmed = part.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub fn merged_positions(cfg: &DeliverConfig) -> String {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for p in &cfg.positions {
        let t = p.trim();
        if !t.is_empty() && seen.insert(t.to_string()) {
            out.push(t.to_string());
        }
    }
    for p in cfg.position_custom.split([',', '，', '、', ' ', ';', '；']) {
        let t = p.trim();
        if !t.is_empty() && seen.insert(t.to_string()) {
            out.push(t.to_string());
        }
    }
    out.join(",")
}

pub fn effective_cities(cfg: &DeliverConfig) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for c in &cfg.cities {
        for part in c.split([',', '，', '、', ' ']) {
            let t = part.trim();
            if !t.is_empty() && seen.insert(t.to_string()) {
                out.push(t.to_string());
            }
        }
    }
    if out.is_empty() {
        vec![String::new()]
    } else {
        out
    }
}

pub fn build_search_url(cfg: &DeliverConfig, city_code: &str, keyword: &str) -> String {
    let mut params: Vec<String> = Vec::new();

    let city = city_code.trim();
    if !city.is_empty() {
        params.push(format!("city={}", urlencoding::encode(city)));
    }

    let pos = merged_positions(cfg);
    if !pos.is_empty() {
        params.push(format!("position={}", pos));
    }

    let jt = cfg.job_type.trim();
    if !jt.is_empty() {
        params.push(format!("jobType={}", urlencoding::encode(jt)));
    }

    let deg = cfg
        .degree
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(",");
    if !deg.is_empty() {
        params.push(format!("degree={}", deg));
    }

    let kw = keyword.trim();
    if !kw.is_empty() {
        params.push(format!("query={}", urlencoding::encode(kw)));
    }

    if params.is_empty() {
        "https://www.zhipin.com/web/geek/jobs".to_string()
    } else {
        format!("https://www.zhipin.com/web/geek/jobs?{}", params.join("&"))
    }
}

pub fn dedup_key(url: &str) -> String {
    url.split('?').next().unwrap_or(url).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decode_boss_salary() {
        assert_eq!(
            decode_boss_salary("\u{e032}\u{e036}-\u{e034}\u{e031}K·\u{e032}\u{e035}薪"),
            "15-30K·14薪"
        );
        assert_eq!(decode_boss_salary("\u{e8f1}\u{e8f2}-\u{e8f2}\u{e8f0}K"), "12-20K");
        assert_eq!(decode_boss_salary("面议"), "面议");
    }

    #[test]
    fn test_build_search_url_matches_boss_format() {
        let cfg = DeliverConfig {
            keywords: "ai应用开发".to_string(),
            cities: vec!["101190100".to_string()],
            positions: vec!["100109".to_string()],
            position_custom: "100301".to_string(),
            job_type: "1902".to_string(),
            degree: vec!["203".to_string()],
            ..Default::default()
        };
        assert_eq!(
            build_search_url(&cfg, "101190100", "ai应用开发"),
            "https://www.zhipin.com/web/geek/jobs?city=101190100&position=100109,100301&jobType=1902&degree=203&query=ai%E5%BA%94%E7%94%A8%E5%BC%80%E5%8F%91"
        );
    }
}
