//! config.rs —— 多平台（BOSS直聘 / 猎聘）搜索筛选参数、URL 构造、城市名映射与薪资字体解码

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomCity {
    pub name: String,
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliverConfig {
    /// 当前界面编辑的招聘平台："boss" | "liepin" | "shixiseng" | "job51" | "zhilian" | "nowcoder"
    #[serde(default = "default_platform")]
    pub platform: String,
    /// 勾选参与并发执行的招聘平台列表（为空时默认仅执行当前 platform）
    #[serde(default)]
    pub selected_platforms: Vec<String>,
    /// 岗位搜索关键词，支持中英文逗号或顿号分隔
    #[serde(default)]
    pub keywords: String,
    /// 每个（城市 × 关键词）采集的岗位数量上限
    #[serde(default = "default_per_keyword_count")]
    pub per_keyword_count: usize,

    // ===== BOSS直聘专属配置 =====
    #[serde(default)]
    pub cities: Vec<String>,
    #[serde(default)]
    pub custom_cities: Vec<CustomCity>,
    #[serde(default)]
    pub positions: Vec<String>,
    #[serde(default)]
    pub position_custom: String,
    #[serde(default)]
    pub job_type: String,
    #[serde(default)]
    pub degree: Vec<String>,
    #[serde(default)]
    pub greeting: String,
    #[serde(default)]
    pub image_path: String,

    // ===== 猎聘专属配置 =====
    /// 猎聘多城市代码列表（如 ["060020"] 表示南京，空数组表示全国/不限）
    #[serde(default = "default_liepin_cities")]
    pub liepin_cities: Vec<String>,
    /// 猎聘用户自定义城市选项
    #[serde(default)]
    pub liepin_custom_cities: Vec<CustomCity>,
    /// 猎聘发布/活跃时间 pubTime："" 不限 / "1" 1天内 / "3" 3天内活跃 / "7" 7天内 / "30" 30天内
    #[serde(default = "default_liepin_pub_time")]
    pub liepin_pub_time: String,
    /// 猎聘工作经验 workYearCode："" 不限 / "2" 实习生 / "1" 应届生 / "0$1" 0~1年 / "1$3" 1~3年 / "3$5" 3~5年 / "5$10" 5~10年 / "10$999" 10年以上
    #[serde(default = "default_liepin_work_year")]
    pub liepin_work_year: String,
    /// 猎聘学历要求 eduLevel："" 不限 / "050" 大专 / "040" 本科 / "030" 硕士 / "010" 博士
    #[serde(default = "default_liepin_edu_level")]
    pub liepin_edu_level: String,

    // ===== 实习僧专属配置 =====
    /// 实习僧多城市名称列表（实习僧 URL 的 city 参数直接使用中文城市名，如 ["南京", "上海"]）
    #[serde(default = "default_sxs_cities")]
    pub sxs_cities: Vec<String>,
    /// 实习僧自定义城市列表
    #[serde(default)]
    pub sxs_custom_cities: Vec<CustomCity>,
    /// 实习僧岗位类型 type："intern" 实习 / "campus" 校招
    #[serde(default = "default_sxs_type")]
    pub sxs_type: String,
    /// 实习僧学历要求 degree："" 不限 / "大专" / "本科" / "硕士" / "博士"
    #[serde(default = "default_sxs_degree")]
    pub sxs_degree: String,
    /// 实习僧每周工作天数 days："" 不限 / "1"~"5" / "6" 六天及以上
    #[serde(default)]
    pub sxs_days: String,
    /// 实习僧实习月份 months："" 不限 / "1" 一月 / "2" 两月 / "3" 三月 / "4" 三月以上
    #[serde(default)]
    pub sxs_months: String,
    /// 实习僧转正机会 official："" 不限 / "entry" 提供转正 / "no_entry" 不提供转正 / "discuss" 面议
    #[serde(default)]
    pub sxs_official: String,

    // ===== 前程无忧 51job 专属配置 =====
    /// 51job 多城市代码列表（jobArea 6位码，如 ["070200"] 南京）
    #[serde(default = "default_job51_cities")]
    pub job51_cities: Vec<String>,
    #[serde(default)]
    pub job51_custom_cities: Vec<CustomCity>,
    /// 51job 学历 degreefrom："" 不限 / "03" 大专 / "04" 本科 / "05" 硕士 / "06" 博士
    #[serde(default)]
    pub job51_degree: String,
    /// 51job 工作年限 workyear："" 不限 / "01" 无需经验 / "02" 1年以下 / "03" 1-3年 / "04" 3-5年 / "05" 5-10年
    #[serde(default)]
    pub job51_workyear: String,

    // ===== 智联招聘专属配置 =====
    /// 智联招聘多城市 jl 码列表（如 ["635"] 南京）
    #[serde(default = "default_zhilian_cities")]
    pub zhilian_cities: Vec<String>,
    #[serde(default)]
    pub zhilian_custom_cities: Vec<CustomCity>,
    /// 智联工作性质 et："" 不限 / "2" 全职 / "1" 兼职 / "4" 实习 / "5" 校园
    #[serde(default)]
    pub zhilian_et: String,
    /// 智联学历 el："" 不限 / "9" 初中及以下 / "7" 高中 / "12" 中专/中技 / "5" 大专 / "4" 本科 / "3" 硕士 / "10" MBA / "1" 博士
    #[serde(default)]
    pub zhilian_edu: String,
    /// 智联工作经验 we："" 全部 / "-1" 经验不限 / "0001" 1年以下 / "0103" 1-3年 / "0305" 3-5年 / "0510" 5-10年 / "1099" 10年以上
    #[serde(default)]
    pub zhilian_workexp: String,

    // ===== 牛客网专属配置 =====
    /// 牛客网多城市名称列表（直接使用中文城市名，如 ["南京", "上海"]）
    #[serde(default = "default_nowcoder_cities")]
    pub nowcoder_cities: Vec<String>,
    #[serde(default)]
    pub nowcoder_custom_cities: Vec<CustomCity>,
    /// 牛客网招聘通道 recruitType："2" 实习 / "1" 校招 / "3" 社招
    #[serde(default = "default_nowcoder_recruit_type")]
    pub nowcoder_recruit_type: String,

    // ===== 通用运行参数 =====
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u64,
    #[serde(default = "default_daily_limit")]
    pub daily_limit: usize,
    #[serde(default = "default_background_tab")]
    pub background_tab: bool,
    /// 未找到投递按钮或岗位已下线等页面异常时自动跳过（检测到风控验证/登录拦截仍会置顶提醒人工处理）
    #[serde(default = "default_skip_on_error")]
    pub skip_on_error: bool,
}

fn default_platform() -> String {
    "boss".to_string()
}
fn default_skip_on_error() -> bool {
    true
}
fn default_per_keyword_count() -> usize {
    30
}
fn default_liepin_cities() -> Vec<String> {
    vec!["060020".to_string()]
}
fn default_liepin_pub_time() -> String {
    "3".to_string()
}
fn default_liepin_work_year() -> String {
    "2".to_string()
}
fn default_liepin_edu_level() -> String {
    "040".to_string()
}
fn default_sxs_cities() -> Vec<String> {
    vec!["南京".to_string()]
}
fn default_sxs_type() -> String {
    "intern".to_string()
}
fn default_sxs_degree() -> String {
    "本科".to_string()
}
fn default_job51_cities() -> Vec<String> {
    vec!["070200".to_string()]
}
fn default_zhilian_cities() -> Vec<String> {
    vec!["635".to_string()]
}
fn default_nowcoder_cities() -> Vec<String> {
    vec!["南京".to_string()]
}
fn default_nowcoder_recruit_type() -> String {
    "2".to_string()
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
            platform: default_platform(),
            selected_platforms: Vec::new(),
            keywords: "AI应用开发".to_string(),
            per_keyword_count: default_per_keyword_count(),
            cities: vec!["101190100".to_string()],
            custom_cities: Vec::new(),
            positions: Vec::new(),
            position_custom: String::new(),
            job_type: String::new(),
            degree: vec!["203".to_string()],
            greeting: "您好，看到贵司岗位与我的背景很匹配，希望能有机会进一步沟通，附上我的简历请您查收。".to_string(),
            image_path: String::new(),
            liepin_cities: default_liepin_cities(),
            liepin_custom_cities: Vec::new(),
            liepin_pub_time: default_liepin_pub_time(),
            liepin_work_year: default_liepin_work_year(),
            liepin_edu_level: default_liepin_edu_level(),
            sxs_cities: default_sxs_cities(),
            sxs_custom_cities: Vec::new(),
            sxs_type: default_sxs_type(),
            sxs_degree: default_sxs_degree(),
            sxs_days: String::new(),
            sxs_months: String::new(),
            sxs_official: String::new(),
            job51_cities: default_job51_cities(),
            job51_custom_cities: Vec::new(),
            job51_degree: String::new(),
            job51_workyear: String::new(),
            zhilian_cities: default_zhilian_cities(),
            zhilian_custom_cities: Vec::new(),
            zhilian_et: String::new(),
            zhilian_edu: String::new(),
            zhilian_workexp: String::new(),
            nowcoder_cities: default_nowcoder_cities(),
            nowcoder_custom_cities: Vec::new(),
            nowcoder_recruit_type: default_nowcoder_recruit_type(),
            interval_secs: default_interval_secs(),
            daily_limit: default_daily_limit(),
            background_tab: default_background_tab(),
            skip_on_error: default_skip_on_error(),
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

/// 标准化平台标识（默认回退到 "boss"）
pub fn normalize_platform(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "liepin" => "liepin",
        "shixiseng" => "shixiseng",
        "job51" | "51job" => "job51",
        "zhilian" => "zhilian",
        "nowcoder" => "nowcoder",
        _ => "boss",
    }
}

pub fn platform_label(raw: &str) -> &'static str {
    match normalize_platform(raw) {
        "liepin" => "猎聘",
        "shixiseng" => "实习僧",
        "job51" => "51job",
        "zhilian" => "智联招聘",
        "nowcoder" => "牛客网",
        _ => "BOSS直聘",
    }
}

/// 归一化去重后的并发执行平台列表（若未多选则回退为当前界面所在平台）
pub fn effective_selected_platforms(cfg: &DeliverConfig) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for raw in &cfg.selected_platforms {
        let p = normalize_platform(raw);
        if !out.contains(&p) {
            out.push(p);
        }
    }
    if out.is_empty() {
        out.push(normalize_platform(&cfg.platform));
    }
    out
}

/// 根据平台与城市代码解析为可读中文城市名
pub fn city_display_name(platform: &str, cfg: &DeliverConfig, code: &str) -> String {
    let c = code.trim();
    if c.is_empty() {
        return "不限城市".to_string();
    }

    if matches!(normalize_platform(platform), "shixiseng" | "nowcoder") {
        return c.to_string();
    }

    if normalize_platform(platform) == "zhilian" {
        if let Some(custom) = cfg.zhilian_custom_cities.iter().find(|item| item.code.trim() == c)
            && !custom.name.trim().is_empty()
        {
            return custom.name.trim().to_string();
        }
        return match c {
            "489" => "全国",
            "635" => "南京",
            "538" => "上海",
            "530" => "北京",
            "653" => "杭州",
            "639" => "苏州",
            "765" => "深圳",
            "763" => "广州",
            "801" => "成都",
            "736" => "武汉",
            "854" => "西安",
            "664" => "合肥",
            "749" => "长沙",
            "551" => "重庆",
            "531" => "天津",
            "636" => "无锡",
            "654" => "宁波",
            "682" => "厦门",
            "702" => "济南",
            "703" => "青岛",
            "719" => "郑州",
            _ => return c.to_string(),
        }
        .to_string();
    }

    if normalize_platform(platform) == "job51" {
        if let Some(custom) = cfg.job51_custom_cities.iter().find(|item| item.code.trim() == c)
            && !custom.name.trim().is_empty()
        {
            return custom.name.trim().to_string();
        }
        return match c {
            "000000" => "全国",
            "070200" => "南京",
            "020000" => "上海",
            "010000" => "北京",
            "080200" => "杭州",
            "070300" => "苏州",
            "040000" => "深圳",
            "030200" => "广州",
            "090200" => "成都",
            "180200" => "武汉",
            "200200" => "西安",
            "150200" => "合肥",
            "190200" => "长沙",
            "060000" => "重庆",
            "050000" => "天津",
            "070400" => "无锡",
            "080300" => "宁波",
            "110300" => "厦门",
            "120200" => "济南",
            "120300" => "青岛",
            "170200" => "郑州",
            _ => return c.to_string(),
        }
        .to_string();
    }

    if normalize_platform(platform) == "liepin" {
        if let Some(custom) = cfg.liepin_custom_cities.iter().find(|item| item.code.trim() == c)
            && !custom.name.trim().is_empty()
        {
            return custom.name.trim().to_string();
        }
        return match c {
            "410" => "全国",
            "060020" => "南京",
            "020" => "上海",
            "010" => "北京",
            "070020" => "杭州",
            "060080" => "苏州",
            "050090" => "深圳",
            "050020" => "广州",
            "280020" => "成都",
            "170020" => "武汉",
            "270020" => "西安",
            "080020" => "合肥",
            "180020" => "长沙",
            "040" => "重庆",
            "030" => "天津",
            "060100" => "无锡",
            "070030" => "宁波",
            "090040" => "厦门",
            "250020" => "济南",
            "250070" => "青岛",
            "150020" => "郑州",
            _ => return c.to_string(),
        }
        .to_string();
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

pub fn effective_cities(platform: &str, cfg: &DeliverConfig) -> Vec<String> {
    let src = match normalize_platform(platform) {
        "liepin" => &cfg.liepin_cities,
        "shixiseng" => &cfg.sxs_cities,
        "job51" => &cfg.job51_cities,
        "zhilian" => &cfg.zhilian_cities,
        "nowcoder" => &cfg.nowcoder_cities,
        _ => &cfg.cities,
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for c in src {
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

/// 根据当前平台构造搜索页完整 URL
pub fn build_search_url(platform: &str, cfg: &DeliverConfig, city_code: &str, keyword: &str) -> String {
    match normalize_platform(platform) {
        "liepin" => build_liepin_search_url(cfg, city_code, keyword),
        "shixiseng" => build_shixiseng_search_url(cfg, city_code, keyword),
        "job51" => build_job51_search_url(cfg, city_code, keyword),
        "zhilian" => build_zhilian_search_url(cfg, city_code, keyword),
        "nowcoder" => build_nowcoder_search_url(cfg, city_code, keyword),
        _ => build_boss_search_url(cfg, city_code, keyword),
    }
}

/// 构造牛客网搜索页 URL（支持 实习=2 / 校招=1 / 社招=3）：
/// https://www.nowcoder.com/jobs/intern/center?recruitType=2&city=南京&query=Python
pub fn build_nowcoder_search_url(cfg: &DeliverConfig, city_name: &str, keyword: &str) -> String {
    let rt = match cfg.nowcoder_recruit_type.trim() {
        "1" => "1",
        "3" => "3",
        _ => "2",
    };
    let base = match rt {
        "1" => "https://www.nowcoder.com/jobs/school/jobs",
        "3" => "https://www.nowcoder.com/jobs/fulltime/center",
        _ => "https://www.nowcoder.com/jobs/intern/center",
    };

    let mut params = vec![format!("recruitType={}", rt)];
    let city = city_name.trim();
    if !city.is_empty() && city != "全国" {
        params.push(format!("city={}", urlencoding::encode(city)));
    }
    let kw = keyword.trim();
    if !kw.is_empty() {
        params.push(format!("query={}", urlencoding::encode(kw)));
    }
    format!("{}?{}", base, params.join("&"))
}

/// 构造智联招聘新版分栏搜索页 URL：
/// https://www.zhaopin.com/jobs/?jl=635&kw=Python&et=5&el=4&we=0103
pub fn build_zhilian_search_url(cfg: &DeliverConfig, city_code: &str, keyword: &str) -> String {
    let jl = if city_code.trim().is_empty() {
        "489"
    } else {
        city_code.trim()
    };
    let mut params: Vec<String> = vec![format!("jl={}", urlencoding::encode(jl))];
    let kw = keyword.trim();
    if !kw.is_empty() {
        params.push(format!("kw={}", urlencoding::encode(kw)));
    }
    let et = cfg.zhilian_et.trim();
    if !et.is_empty() && et != "-1" {
        params.push(format!("et={}", urlencoding::encode(et)));
    }
    let edu = cfg.zhilian_edu.trim();
    if !edu.is_empty() && edu != "-1" {
        params.push(format!("el={}", urlencoding::encode(edu)));
    }
    let we = cfg.zhilian_workexp.trim();
    if !we.is_empty() && we != "-99" {
        params.push(format!("we={}", urlencoding::encode(we)));
    }
    format!("https://www.zhaopin.com/jobs/?{}", params.join("&"))
}

/// 构造前程无忧 51job 搜索页 URL：
/// https://we.51job.com/pc/search?jobArea=070200&keyword=...&degreefrom=04&workyear=01
pub fn build_job51_search_url(cfg: &DeliverConfig, city_code: &str, keyword: &str) -> String {
    let mut params: Vec<String> = Vec::new();
    let city = city_code.trim();
    if !city.is_empty() {
        params.push(format!("jobArea={}", urlencoding::encode(city)));
    }
    let kw = keyword.trim();
    if !kw.is_empty() {
        params.push(format!("keyword={}", urlencoding::encode(kw)));
    }
    let deg = cfg.job51_degree.trim();
    if !deg.is_empty() {
        params.push(format!("degreefrom={}", urlencoding::encode(deg)));
    }
    let wy = cfg.job51_workyear.trim();
    if !wy.is_empty() {
        params.push(format!("workyear={}", urlencoding::encode(wy)));
    }
    params.push("searchType=2".to_string());
    format!("https://we.51job.com/pc/search?{}", params.join("&"))
}

/// 构造实习僧指定页码的搜索页 URL（支持 page=1, 2, 3... 直接换页采集）
pub fn build_shixiseng_search_url_page(
    cfg: &DeliverConfig,
    city_name: &str,
    keyword: &str,
    page: usize,
) -> String {
    let sxs_type = if cfg.sxs_type.trim().is_empty() {
        "intern"
    } else {
        cfg.sxs_type.trim()
    };
    let city = if city_name.trim() == "全国" {
        ""
    } else {
        city_name.trim()
    };

    format!(
        "https://www.shixiseng.com/interns?page={}&type={}&keyword={}&area=&months={}&days={}&degree={}&official={}&enterprise=&salary=-0&publishTime=&sortType=&city={}&internExtend=",
        page.max(1),
        urlencoding::encode(sxs_type),
        urlencoding::encode(keyword.trim()),
        urlencoding::encode(cfg.sxs_months.trim()),
        urlencoding::encode(cfg.sxs_days.trim()),
        urlencoding::encode(cfg.sxs_degree.trim()),
        urlencoding::encode(cfg.sxs_official.trim()),
        urlencoding::encode(city),
    )
}

pub fn build_shixiseng_search_url(cfg: &DeliverConfig, city_name: &str, keyword: &str) -> String {
    build_shixiseng_search_url_page(cfg, city_name, keyword, 1)
}

pub fn build_boss_search_url(cfg: &DeliverConfig, city_code: &str, keyword: &str) -> String {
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

/// 构造猎聘搜索页 URL：
/// https://www.liepin.com/zhaopin/?key=...&dq=060020&city=060020&pubTime=3&workYearCode=2&eduLevel=040&scene=condition
pub fn build_liepin_search_url(cfg: &DeliverConfig, city_code: &str, keyword: &str) -> String {
    let mut params: Vec<String> = Vec::new();

    let kw = keyword.trim();
    if !kw.is_empty() {
        params.push(format!("key={}", urlencoding::encode(kw)));
    }

    let city = city_code.trim();
    if !city.is_empty() {
        params.push(format!("dq={}", urlencoding::encode(city)));
        params.push(format!("city={}", urlencoding::encode(city)));
    }

    let pub_time = cfg.liepin_pub_time.trim();
    if !pub_time.is_empty() {
        params.push(format!("pubTime={}", urlencoding::encode(pub_time)));
    }

    let work_year = cfg.liepin_work_year.trim();
    if !work_year.is_empty() {
        // 保留 0$1 / 3$5 中的 $ 符号以贴合猎聘原始 URL 规范
        params.push(format!("workYearCode={}", work_year));
    }

    let edu = cfg.liepin_edu_level.trim();
    if !edu.is_empty() {
        params.push(format!("eduLevel={}", urlencoding::encode(edu)));
    }

    params.push("scene=condition".to_string());
    format!("https://www.liepin.com/zhaopin/?{}", params.join("&"))
}

/// 去掉 URL 的 query 参数用于去重（兼容各平台；51job / 智联列表页直投模式分别使用 #job51_id / #zl_id 作为唯一键）
pub fn dedup_key(url: &str) -> String {
    if let Some((_, frag)) = url.split_once('#') {
        for part in frag.split('&') {
            if let Some(id) = part.strip_prefix("job51_id=") {
                if !id.is_empty() {
                    return format!("job51:{}", id);
                }
            }
            if let Some(id) = part.strip_prefix("zl_id=") {
                if !id.is_empty() {
                    return format!("zhilian:{}", id);
                }
            }
        }
    }
    url.split('?').next().unwrap_or(url).to_string()
}

/// 解析智联招聘列表页直投格式 URL：`<search_url>#zl_id=<id>`
/// 返回 `(不含 fragment 的搜索页 URL, 解码后的 job_id)`
pub fn parse_zhilian_url(url: &str) -> Option<(String, String)> {
    let (base, frag) = url.split_once('#')?;
    for part in frag.split('&') {
        if let Some(raw_id) = part.strip_prefix("zl_id=") {
            if !raw_id.is_empty() {
                let decoded = urlencoding::decode(raw_id)
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| raw_id.to_string());
                return Some((base.to_string(), decoded));
            }
        }
    }
    None
}

/// 解析 51job 列表页直投格式 URL：`<search_url>#job51_id=<id>&page=<page>`
/// 返回 `(不含 fragment 的搜索页 URL, 解码后的 job_id, 页码)`
pub fn parse_job51_url(url: &str) -> Option<(String, String, usize)> {
    let (base, frag) = url.split_once('#')?;
    let mut job_id: Option<String> = None;
    let mut page_num: usize = 1;
    for part in frag.split('&') {
        if let Some(raw_id) = part.strip_prefix("job51_id=") {
            if !raw_id.is_empty() {
                let decoded = urlencoding::decode(raw_id)
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| raw_id.to_string());
                job_id = Some(decoded);
            }
        } else if let Some(raw_page) = part.strip_prefix("page=") {
            if let Ok(p) = raw_page.parse::<usize>() {
                page_num = p.max(1);
            }
        }
    }
    Some((base.to_string(), job_id?, page_num))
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
    }

    #[test]
    fn test_build_boss_search_url() {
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
            build_search_url("boss", &cfg, "101190100", "ai应用开发"),
            "https://www.zhipin.com/web/geek/jobs?city=101190100&position=100109,100301&jobType=1902&degree=203&query=ai%E5%BA%94%E7%94%A8%E5%BC%80%E5%8F%91"
        );
    }

    #[test]
    fn test_build_liepin_search_url_and_city_name() {
        let cfg = DeliverConfig {
            platform: "liepin".to_string(),
            liepin_cities: vec!["060020".to_string()],
            liepin_pub_time: "3".to_string(),
            liepin_work_year: "0$1".to_string(),
            liepin_edu_level: "040".to_string(),
            ..Default::default()
        };
        assert_eq!(city_display_name("liepin", &cfg, "060020"), "南京");
        assert_eq!(city_display_name("liepin", &cfg, "020"), "上海");
        assert_eq!(
            build_search_url("liepin", &cfg, "060020", "AI应用开发"),
            "https://www.liepin.com/zhaopin/?key=AI%E5%BA%94%E7%94%A8%E5%BC%80%E5%8F%91&dq=060020&city=060020&pubTime=3&workYearCode=0$1&eduLevel=040&scene=condition"
        );
    }

    #[test]
    fn test_build_shixiseng_search_url() {
        let cfg = DeliverConfig {
            platform: "shixiseng".to_string(),
            sxs_cities: vec!["南京".to_string()],
            sxs_type: "intern".to_string(),
            sxs_degree: "本科".to_string(),
            sxs_days: "5".to_string(),
            sxs_months: "4".to_string(),
            sxs_official: "entry".to_string(),
            ..Default::default()
        };
        assert_eq!(
            build_search_url("shixiseng", &cfg, "南京", "AI应用"),
            "https://www.shixiseng.com/interns?page=1&type=intern&keyword=AI%E5%BA%94%E7%94%A8&area=&months=4&days=5&degree=%E6%9C%AC%E7%A7%91&official=entry&enterprise=&salary=-0&publishTime=&sortType=&city=%E5%8D%97%E4%BA%AC&internExtend="
        );

        let unlimited = DeliverConfig {
            platform: "shixiseng".to_string(),
            sxs_type: "intern".to_string(),
            sxs_degree: "".to_string(),
            sxs_days: "".to_string(),
            sxs_months: "".to_string(),
            sxs_official: "".to_string(),
            ..Default::default()
        };
        assert_eq!(
            build_search_url("shixiseng", &unlimited, "南京", "AI应用"),
            "https://www.shixiseng.com/interns?page=1&type=intern&keyword=AI%E5%BA%94%E7%94%A8&area=&months=&days=&degree=&official=&enterprise=&salary=-0&publishTime=&sortType=&city=%E5%8D%97%E4%BA%AC&internExtend="
        );
    }

    #[test]
    fn test_build_job51_search_url() {
        let cfg = DeliverConfig {
            platform: "job51".to_string(),
            job51_cities: vec!["070200".to_string()],
            job51_degree: "04".to_string(),
            job51_workyear: "01".to_string(),
            ..Default::default()
        };
        assert_eq!(city_display_name("job51", &cfg, "070200"), "南京");
        assert_eq!(
            build_search_url("job51", &cfg, "070200", "Python"),
            "https://we.51job.com/pc/search?jobArea=070200&keyword=Python&degreefrom=04&workyear=01&searchType=2"
        );
    }

    #[test]
    fn test_job51_dedup_key_and_parse() {
        let u1 = "https://we.51job.com/pc/search?jobArea=070200&keyword=Python&searchType=2#job51_id=174104865&page=1";
        let u2 = "https://we.51job.com/pc/search?jobArea=020000&keyword=AI&searchType=2#job51_id=174104865&page=3";
        let u3 = "https://we.51job.com/pc/search?jobArea=070200&keyword=Python&searchType=2#job51_id=173939976&page=1";
        assert_eq!(dedup_key(u1), "job51:174104865");
        assert_eq!(dedup_key(u1), dedup_key(u2));
        assert_ne!(dedup_key(u1), dedup_key(u3));

        let (base, jid, page) = parse_job51_url(u2).expect("should parse job51 url");
        assert_eq!(
            base,
            "https://we.51job.com/pc/search?jobArea=020000&keyword=AI&searchType=2"
        );
        assert_eq!(jid, "174104865");
        assert_eq!(page, 3);
        assert!(parse_job51_url("https://jobs.51job.com/all/coAG5SN1Y9AjwHYQBiUDw.html").is_none());
    }

    #[test]
    fn test_build_zhilian_search_url() {
        let cfg = DeliverConfig {
            platform: "zhilian".to_string(),
            zhilian_cities: vec!["635".to_string()],
            zhilian_et: "5".to_string(),
            zhilian_edu: "4".to_string(),
            zhilian_workexp: "0103".to_string(),
            ..Default::default()
        };
        assert_eq!(city_display_name("zhilian", &cfg, "635"), "南京");
        assert_eq!(
            build_search_url("zhilian", &cfg, "635", "Python"),
            "https://www.zhaopin.com/jobs/?jl=635&kw=Python&et=5&el=4&we=0103"
        );

        let z1 = "https://www.zhaopin.com/jobs/?jl=635&kw=Python#zl_id=CC120384240J40859149316";
        let z2 = "https://www.zhaopin.com/jobs/?jl=530&kw=AI#zl_id=CC120384240J40859149316";
        assert_eq!(dedup_key(z1), "zhilian:CC120384240J40859149316");
        assert_eq!(dedup_key(z1), dedup_key(z2));
        let (base, jid) = parse_zhilian_url(z1).expect("should parse zhilian url");
        assert_eq!(base, "https://www.zhaopin.com/jobs/?jl=635&kw=Python");
        assert_eq!(jid, "CC120384240J40859149316");
    }

    #[test]
    fn test_build_nowcoder_search_url() {
        let cfg = DeliverConfig {
            platform: "nowcoder".to_string(),
            nowcoder_cities: vec!["南京".to_string()],
            nowcoder_recruit_type: "2".to_string(),
            ..Default::default()
        };
        assert_eq!(city_display_name("nowcoder", &cfg, "南京"), "南京");
        assert_eq!(
            build_search_url("nowcoder", &cfg, "南京", "AI算法"),
            "https://www.nowcoder.com/jobs/intern/center?recruitType=2&city=%E5%8D%97%E4%BA%AC&query=AI%E7%AE%97%E6%B3%95"
        );
    }
}
