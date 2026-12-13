//! db.rs —— 轻量 SQLite 多平台岗位去重与配置数据库
//!
//! 面向未来多招聘平台扩展（platform 字段区分 'boss' / 'zhilian' / '51job' / 'liepin' 等）：
//! - jobs 表使用 UNIQUE(platform, job_key) 唯一索引：
//!   采集阶段直接 INSERT OR IGNORE，历史已投递与队列内岗位瞬间去重，并精确返回本次真正新增的新岗位数；
//! - kv_store 表保存配置（含自定义城市列表），避免散落多个 JSON 文件。

use crate::config::{DeliverConfig, JobItem, dedup_key, decode_boss_salary};
use chrono::Local;
use rusqlite::{Connection, params};
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;

pub const PLATFORM_BOSS: &str = "boss";
#[allow(dead_code)]
pub const PLATFORM_LIEPIN: &str = "liepin";
#[allow(dead_code)]
pub const PLATFORM_SHIXISENG: &str = "shixiseng";

#[derive(Debug, Clone, Serialize)]
pub struct PendingJobRow {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub company: String,
    pub salary: String,
    pub city_code: String,
    pub keyword: String,
    pub collected_at: String,
    pub fail_count: i64,
}

pub struct JobDb {
    conn: Mutex<Connection>,
}

impl JobDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|e| format!("打开 SQLite 数据库失败: {}", e))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;

            CREATE TABLE IF NOT EXISTS jobs (
                id            INTEGER PRIMARY KEY AUTOINCREMENT,
                platform      TEXT NOT NULL,
                job_key       TEXT NOT NULL,
                url           TEXT NOT NULL,
                title         TEXT NOT NULL,
                company       TEXT NOT NULL DEFAULT '',
                salary        TEXT NOT NULL DEFAULT '',
                area          TEXT NOT NULL DEFAULT '',
                city_code     TEXT NOT NULL DEFAULT '',
                keyword       TEXT NOT NULL DEFAULT '',
                status        TEXT NOT NULL DEFAULT 'pending',
                collected_at  TEXT NOT NULL,
                delivered_at  TEXT,
                fail_count    INTEGER NOT NULL DEFAULT 0,
                UNIQUE(platform, job_key)
            );
            CREATE INDEX IF NOT EXISTS idx_jobs_platform_status ON jobs(platform, status);

            CREATE TABLE IF NOT EXISTS kv_store (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            ",
        )
        .map_err(|e| format!("初始化数据库表失败: {}", e))?;

        // 兼容旧版数据库：自动补充 fail_count 列（已存在时忽略错误）
        let _ = conn.execute(
            "ALTER TABLE jobs ADD COLUMN fail_count INTEGER NOT NULL DEFAULT 0",
            [],
        );

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// 兼容迁移旧版 JSON 中的已投递去重记录（仅在首次运行时静默导入）
    pub fn migrate_legacy_delivered(&self, legacy_json_path: &Path) {
        if !legacy_json_path.is_file() {
            return;
        }
        let Ok(raw) = std::fs::read_to_string(legacy_json_path) else {
            return;
        };
        let Ok(urls) = serde_json::from_str::<Vec<String>>(&raw) else {
            return;
        };
        if urls.is_empty() {
            return;
        }
        let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        if let Ok(mut conn) = self.conn.lock()
            && let Ok(tx) = conn.transaction()
        {
            for url in urls {
                let key = dedup_key(&url);
                let _ = tx.execute(
                    "INSERT OR IGNORE INTO jobs (platform, job_key, url, title, status, collected_at, delivered_at)
                     VALUES (?1, ?2, ?3, '(历史已投递)', 'delivered', ?4, ?4)",
                    params![PLATFORM_BOSS, key, url, now],
                );
            }
            let _ = tx.commit();
        }
    }

    /// 批量写入新采集的岗位，依赖 UNIQUE(platform, job_key) 自动过滤历史已投递与重复项，
    /// 返回本次真正新增进数据库的新岗位条数。
    pub fn insert_collected_jobs(&self, platform: &str, items: &[JobItem]) -> Result<usize, String> {
        let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let mut conn = self.conn.lock().map_err(|_| "数据库锁异常".to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let mut inserted = 0usize;

        {
            let mut stmt = tx
                .prepare(
                    "INSERT OR IGNORE INTO jobs
                     (platform, job_key, url, title, company, salary, area, city_code, keyword, status, collected_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', ?10)",
                )
                .map_err(|e| e.to_string())?;

            for item in items {
                let key = dedup_key(&item.url);
                let clean_salary = decode_boss_salary(&item.salary);
                let changed = stmt
                    .execute(params![
                        platform,
                        key,
                        item.url,
                        item.title,
                        item.company,
                        clean_salary,
                        item.area,
                        item.city_code,
                        item.keyword,
                        now
                    ])
                    .map_err(|e| e.to_string())?;
                if changed > 0 {
                    inserted += 1;
                }
            }
        }

        tx.commit().map_err(|e| e.to_string())?;
        Ok(inserted)
    }

    /// 取出指定平台所有待投递（status = 'pending'）的岗位
    pub fn list_pending_jobs(&self, platform: &str) -> Result<Vec<JobItem>, String> {
        let conn = self.conn.lock().map_err(|_| "数据库锁异常".to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT url, title, company, salary, area, city_code, keyword
                 FROM jobs
                 WHERE platform = ?1 AND status = 'pending'
                 ORDER BY id ASC",
            )
            .map_err(|e| e.to_string())?;

        let rows = stmt
            .query_map(params![platform], |row| {
                let raw_salary: String = row.get(3)?;
                Ok(JobItem {
                    url: row.get(0)?,
                    title: row.get(1)?,
                    company: row.get(2)?,
                    salary: decode_boss_salary(&raw_salary),
                    area: row.get(4)?,
                    city_code: row.get(5)?,
                    keyword: row.get(6)?,
                })
            })
            .map_err(|e| e.to_string())?;

        let mut list = Vec::new();
        for r in rows {
            if let Ok(item) = r {
                list.push(item);
            }
        }
        Ok(list)
    }

    /// 将指定岗位标记为已投递
    pub fn mark_delivered(&self, platform: &str, url: &str) -> Result<(), String> {
        let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let key = dedup_key(url);
        let conn = self.conn.lock().map_err(|_| "数据库锁异常".to_string())?;
        conn.execute(
            "UPDATE jobs SET status = 'delivered', delivered_at = ?1, fail_count = 0 WHERE platform = ?2 AND job_key = ?3",
            params![now, platform, key],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 记录一次待投岗位投递失败（fail_count + 1）：
    /// - 失败次数 < max_failures 时继续保留在 pending 队列中，返回 (当前失败次数, false)
    /// - 达到 max_failures（默认 3 次）时自动删除该异常岗位，返回 (当前失败次数, true)
    pub fn record_delivery_failure(
        &self,
        platform: &str,
        url: &str,
        max_failures: i64,
    ) -> Result<(i64, bool), String> {
        let key = dedup_key(url);
        let conn = self.conn.lock().map_err(|_| "数据库锁异常".to_string())?;
        conn.execute(
            "UPDATE jobs SET fail_count = fail_count + 1 WHERE platform = ?1 AND job_key = ?2 AND status = 'pending'",
            params![platform, key],
        )
        .map_err(|e| e.to_string())?;

        let new_count: i64 = conn
            .query_row(
                "SELECT fail_count FROM jobs WHERE platform = ?1 AND job_key = ?2 AND status = 'pending'",
                params![platform, key],
                |r| r.get(0),
            )
            .unwrap_or(0);

        if new_count >= max_failures.max(1) {
            conn.execute(
                "DELETE FROM jobs WHERE platform = ?1 AND job_key = ?2 AND status = 'pending'",
                params![platform, key],
            )
            .map_err(|e| e.to_string())?;
            return Ok((new_count, true));
        }

        Ok((new_count, false))
    }

    /// 统计指定平台的 (待投递数, 历史已投递总数, 今日已投递数)
    pub fn count_stats(&self, platform: &str) -> (usize, usize, usize) {
        let Ok(conn) = self.conn.lock() else {
            return (0, 0, 0);
        };
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE platform = ?1 AND status = 'pending'",
                params![platform],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let delivered: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE platform = ?1 AND status = 'delivered'",
                params![platform],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let today_prefix = format!("{}%", Local::now().format("%Y-%m-%d"));
        let delivered_today: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE platform = ?1 AND status = 'delivered' AND delivered_at LIKE ?2",
                params![platform, today_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);
        (
            pending.max(0) as usize,
            delivered.max(0) as usize,
            delivered_today.max(0) as usize,
        )
    }

    /// 列出指定平台所有待投递岗位（含自增 id，供前端“待投岗位”页面分组展示与删除）
    pub fn list_pending_rows(&self, platform: &str) -> Result<Vec<PendingJobRow>, String> {
        let conn = self.conn.lock().map_err(|_| "数据库锁异常".to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, url, title, company, salary, city_code, keyword, collected_at, fail_count
                 FROM jobs
                 WHERE platform = ?1 AND status = 'pending'
                 ORDER BY city_code ASC, keyword ASC, id ASC",
            )
            .map_err(|e| e.to_string())?;

        let rows = stmt
            .query_map(params![platform], |row| {
                let raw_salary: String = row.get(4)?;
                Ok(PendingJobRow {
                    id: row.get(0)?,
                    url: row.get(1)?,
                    title: row.get(2)?,
                    company: row.get(3)?,
                    salary: decode_boss_salary(&raw_salary),
                    city_code: row.get(5)?,
                    keyword: row.get(6)?,
                    collected_at: row.get(7)?,
                    fail_count: row.get(8)?,
                })
            })
            .map_err(|e| e.to_string())?;

        let mut list = Vec::new();
        for r in rows {
            if let Ok(item) = r {
                list.push(item);
            }
        }
        Ok(list)
    }

    /// 按城市删除待投岗位（不影响已投递历史去重记录）
    pub fn delete_pending_by_city(&self, platform: &str, city_code: &str) -> Result<usize, String> {
        let conn = self.conn.lock().map_err(|_| "数据库锁异常".to_string())?;
        conn.execute(
            "DELETE FROM jobs WHERE platform = ?1 AND status = 'pending' AND city_code = ?2",
            params![platform, city_code],
        )
        .map_err(|e| e.to_string())
    }

    /// 按关键词删除待投岗位（若传入 city_code 则仅删该城市下的该关键词；否则删全部城市下的该关键词）
    pub fn delete_pending_by_keyword(
        &self,
        platform: &str,
        city_code: Option<&str>,
        keyword: &str,
    ) -> Result<usize, String> {
        let conn = self.conn.lock().map_err(|_| "数据库锁异常".to_string())?;
        if let Some(cc) = city_code {
            conn.execute(
                "DELETE FROM jobs WHERE platform = ?1 AND status = 'pending' AND city_code = ?2 AND keyword = ?3",
                params![platform, cc, keyword],
            )
            .map_err(|e| e.to_string())
        } else {
            conn.execute(
                "DELETE FROM jobs WHERE platform = ?1 AND status = 'pending' AND keyword = ?2",
                params![platform, keyword],
            )
            .map_err(|e| e.to_string())
        }
    }

    /// 按单条 id 删除待投岗位
    pub fn delete_pending_by_id(&self, platform: &str, id: i64) -> Result<usize, String> {
        let conn = self.conn.lock().map_err(|_| "数据库锁异常".to_string())?;
        conn.execute(
            "DELETE FROM jobs WHERE platform = ?1 AND status = 'pending' AND id = ?2",
            params![platform, id],
        )
        .map_err(|e| e.to_string())
    }

    /// 清空指定平台已投递记录（保留待投递队列）
    pub fn clear_delivered(&self, platform: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "数据库锁异常".to_string())?;
        conn.execute(
            "DELETE FROM jobs WHERE platform = ?1 AND status = 'delivered'",
            params![platform],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_config(&self) -> DeliverConfig {
        let Ok(conn) = self.conn.lock() else {
            return DeliverConfig::default();
        };
        let raw: Result<String, _> = conn.query_row(
            "SELECT value FROM kv_store WHERE key = 'config'",
            [],
            |r| r.get(0),
        );
        raw.ok()
            .and_then(|s| serde_json::from_str::<DeliverConfig>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_config(&self, cfg: &DeliverConfig) -> Result<(), String> {
        let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
        let conn = self.conn.lock().map_err(|_| "数据库锁异常".to_string())?;
        conn.execute(
            "INSERT INTO kv_store (key, value) VALUES ('config', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![json],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_sqlite_dedup_and_multi_platform() {
        let tmp = PathBuf::from(std::env::temp_dir()).join("boss_deliver_test_dedup.db");
        let _ = std::fs::remove_file(&tmp);
        let db = JobDb::open(&tmp).unwrap();

        let item = JobItem {
            url: "https://www.zhipin.com/job_detail/abc.html?lid=123".to_string(),
            title: "Agent开发".to_string(),
            company: "测试公司".to_string(),
            salary: "\u{e032}\u{e036}-\u{e034}\u{e031}K".to_string(),
            area: "上海".to_string(),
            city_code: "101020100".to_string(),
            keyword: "agent开发".to_string(),
        };

        // 首次采集插入 1 条
        assert_eq!(db.insert_collected_jobs(PLATFORM_BOSS, &[item.clone()]).unwrap(), 1);
        // 相同 URL（不同 query 参数）自动去重，新增 0 条
        let mut dup = item.clone();
        dup.url = "https://www.zhipin.com/job_detail/abc.html?lid=999".to_string();
        assert_eq!(db.insert_collected_jobs(PLATFORM_BOSS, &[dup]).unwrap(), 0);

        // 薪资乱码自动解码
        let pending = db.list_pending_jobs(PLATFORM_BOSS).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].salary, "15-30K");

        // 标记已投递后，再次采集同岗位依然被去重
        db.mark_delivered(PLATFORM_BOSS, &item.url).unwrap();
        assert_eq!(db.count_stats(PLATFORM_BOSS), (0, 1, 1));
        assert_eq!(db.insert_collected_jobs(PLATFORM_BOSS, &[item.clone()]).unwrap(), 0);

        // 其他招聘平台独立命名空间不冲突
        assert_eq!(db.insert_collected_jobs("zhilian", &[item]).unwrap(), 1);
        assert_eq!(db.count_stats("zhilian"), (1, 0, 0));

        // 按城市与关键词删除待投岗位测试
        assert_eq!(db.delete_pending_by_keyword("zhilian", Some("101020100"), "agent开发").unwrap(), 1);
        assert_eq!(db.count_stats("zhilian"), (0, 0, 0));

        // 连续 3 次投递失败自动删除测试
        let fail_item = JobItem {
            url: "https://www.liepin.com/job/999.shtml".to_string(),
            title: "异常测试岗".to_string(),
            company: "测试公司".to_string(),
            salary: "20-30k".to_string(),
            area: "南京".to_string(),
            city_code: "060020".to_string(),
            keyword: "AI".to_string(),
        };
        assert_eq!(db.insert_collected_jobs("liepin", &[fail_item.clone()]).unwrap(), 1);
        assert_eq!(db.record_delivery_failure("liepin", &fail_item.url, 3).unwrap(), (1, false));
        assert_eq!(db.count_stats("liepin").0, 1);
        assert_eq!(db.record_delivery_failure("liepin", &fail_item.url, 3).unwrap(), (2, false));
        assert_eq!(db.count_stats("liepin").0, 1);
        assert_eq!(db.record_delivery_failure("liepin", &fail_item.url, 3).unwrap(), (3, true));
        assert_eq!(db.count_stats("liepin").0, 0);

        let _ = std::fs::remove_file(&tmp);
    }
}
