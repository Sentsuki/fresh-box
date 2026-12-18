// 配置档案的存储 —— 元数据在 SQLite，内容在 `profiles\<uuid>.json`。
//
// 取代了 `config/profiles.rs` 整个模块（索引文件 + 全局互斥 + 磁盘对账，约
// 290 行）。那套自愈逻辑存在的理由是「索引和磁盘可能对不上」，而对不上的根源
// 是它们本来就是两份互相独立的真相。现在只有一份：数据库说有哪些档案，内容
// 文件按 id 找得到就行。

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::errors::CommandError;

use super::Store;

/// 自动更新的最短间隔 —— 对齐官方客户端的 `MINIMUM_UPDATE_INTERVAL_MINUTES`
/// （`main/profiles.ts`），理由相同：没有下限的话，用户填个 1 分钟就会把订阅
/// 提供方的服务器打爆。
const MINIMUM_UPDATE_INTERVAL_MINUTES: u32 = 15;

/// `interval_min` 为空时用的默认值。
const DEFAULT_UPDATE_INTERVAL_MINUTES: u32 = 60;

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    /// 纯显示名。数据库的 UNIQUE 约束保证它唯一 —— 这就是 H-03 的修复。
    pub name: String,
    /// `Some` = 订阅（可重新拉取）；`None` = 本地导入的文件。
    pub url: Option<String>,
    pub last_updated: Option<String>,
    pub auto_update: bool,
    pub update_interval_minutes: Option<u32>,
}

fn row_to_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<Profile> {
    Ok(Profile {
        id: row.get("id")?,
        name: row.get("name")?,
        url: row.get("url")?,
        last_updated: row.get("last_updated")?,
        auto_update: row.get::<_, i64>("auto_update")? != 0,
        update_interval_minutes: row.get::<_, Option<i64>>("interval_min")?.map(|v| v as u32),
    })
}

/// 把存下来的间隔解析成实际值，无论它来自默认还是用户填的（可能过小）都套上
/// 下限。
fn interval_or_default(minutes: Option<u32>) -> u32 {
    minutes
        .unwrap_or(DEFAULT_UPDATE_INTERVAL_MINUTES)
        .max(MINIMUM_UPDATE_INTERVAL_MINUTES)
}

/// 分享文件里带来的间隔 → 能入库的值。0 就是「没设置，用默认值」（我们导出
/// 时这么写，官方客户端也这么读）；过小的套上下限。
pub fn interval_from_shared(minutes: i32) -> Option<u32> {
    u32::try_from(minutes)
        .ok()
        .filter(|minutes| *minutes > 0)
        .map(|minutes| interval_or_default(Some(minutes)))
}

/// `entry` 到 `now` 为止是否该自动更新了。
///
/// 从「上次成功」和「上次尝试」里较晚的那个开始算一个完整周期（对齐官方的
/// `ProfileStore.NextUpdate`）。两者都没有的一律算「到期」，这样刚打开自动
/// 更新的订阅会立刻刷一次，而不是先干等一个完整周期。
pub fn is_due(
    profile: &Profile,
    last_attempt: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    if !profile.auto_update || profile.url.is_none() {
        return false;
    }
    let interval = chrono::Duration::minutes(i64::from(interval_or_default(
        profile.update_interval_minutes,
    )));
    let last_success = profile
        .last_updated
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|last| last.with_timezone(&chrono::Utc));
    match last_success.max(last_attempt) {
        Some(last) => now.signed_duration_since(last) >= interval,
        None => true,
    }
}

/// 配置内容文件的路径。文件名是 id，与显示名无关。
pub fn content_path(id: &str) -> Result<std::path::PathBuf, CommandError> {
    Ok(super::profiles_dir()?.join(format!("{id}.json")))
}

pub fn list(store: &Store) -> Result<Vec<Profile>, CommandError> {
    store.with(|connection| {
        let mut statement = connection
            .prepare("SELECT * FROM profiles ORDER BY sort_order, created_at")
            .map_err(|e| CommandError::io("prepare profile list", e))?;
        let rows = statement
            .query_map([], row_to_profile)
            .map_err(|e| CommandError::io("query profiles", e))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| CommandError::io("read profiles", e))
    })
}

pub fn find(store: &Store, id: &str) -> Result<Profile, CommandError> {
    store.with(|connection| {
        connection
            .query_row("SELECT * FROM profiles WHERE id = ?1", [id], row_to_profile)
            .optional()
            .map_err(|e| CommandError::io("query profile", e))?
            .ok_or_else(|| {
                CommandError::resource_not_found("profile", format!("no profile with id '{id}'"))
            })
    })
}

/// 找一个还没被占用的显示名：`sub`、`sub (1)`、`sub (2)`……
///
/// 对齐官方客户端的 `uniqueName()`。有了这个，两个末段同名的订阅可以共存 ——
/// 而不是像以前那样后者静默覆盖前者。
fn unique_name(connection: &Connection, desired: &str) -> Result<String, CommandError> {
    let taken = |name: &str| -> Result<bool, CommandError> {
        connection
            .query_row("SELECT 1 FROM profiles WHERE name = ?1", [name], |_| Ok(()))
            .optional()
            .map(|found| found.is_some())
            .map_err(|e| CommandError::io("check name availability", e))
    };

    if !taken(desired)? {
        return Ok(desired.to_string());
    }
    for suffix in 1..1000 {
        let candidate = format!("{desired} ({suffix})");
        if !taken(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(CommandError::invalid_state(
        "unique_name",
        format!("could not find a free display name based on '{desired}'"),
    ))
}

fn generate_id() -> String {
    use rand::RngExt as _;
    let value: u128 = rand::rng().random();
    format!("{value:032x}")
}

/// 新建一个档案：分配 id、定一个不冲突的显示名、写内容文件、插一行。
///
/// 内容写在事务**内**：写文件失败就整体回滚，不会留下一行指向不存在文件的
/// 记录。反过来（先插行再写文件）做不到这一点。
pub fn create(
    store: &Store,
    desired_name: &str,
    url: Option<String>,
    content: &str,
) -> Result<Profile, CommandError> {
    let now = chrono::Utc::now().to_rfc3339();
    store.with(|connection| {
        let transaction = connection
            .unchecked_transaction()
            .map_err(|e| CommandError::io("begin transaction", e))?;

        let id = generate_id();
        let name = unique_name(&transaction, desired_name)?;
        let sort_order: i64 = transaction
            .query_row(
                "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM profiles",
                [],
                |row| row.get(0),
            )
            .map_err(|e| CommandError::io("compute sort order", e))?;

        transaction
            .execute(
                "INSERT INTO profiles (id, name, url, last_updated, auto_update, interval_min, created_at, sort_order)
                 VALUES (?1, ?2, ?3, ?4, 0, NULL, ?5, ?6)",
                params![id, name, url, if url.is_some() { Some(&now) } else { None }, now, sort_order],
            )
            .map_err(|e| CommandError::io("insert profile", e))?;

        crate::config::io::atomic_write(&content_path(&id)?, content.as_bytes())?;

        transaction
            .commit()
            .map_err(|e| CommandError::io("commit profile", e))?;

        Ok(Profile {
            id,
            name,
            url,
            last_updated: Some(now),
            auto_update: false,
            update_interval_minutes: None,
        })
    })
}

/// 把一次成功的抓取落库：地址、`last_updated`、内容在同一个事务里一起动，
/// 返回内容是否真的变了。
///
/// 「更新订阅」和「改订阅地址」共用这一条（前者的 `url` 就是原来那个）。地址
/// 和内容必须一起换 —— 只换地址的话，界面上是新地址，跑的却还是旧地址的内容。
///
/// 内容和磁盘上一模一样时不重写文件，但 `last_updated` 照样要动：这一轮确实
/// 检查过了，下一轮该按完整周期重新计时。读不出旧内容（文件丢了）按「变了」
/// 处理，那本来就该重新落盘。
pub fn store_fetched(
    store: &Store,
    id: &str,
    url: &str,
    content: &str,
) -> Result<bool, CommandError> {
    let path = content_path(id)?;
    let now = chrono::Utc::now().to_rfc3339();
    store.with(|connection| {
        let transaction = connection
            .unchecked_transaction()
            .map_err(|e| CommandError::io("begin transaction", e))?;
        let affected = transaction
            .execute(
                "UPDATE profiles SET url = ?2, last_updated = ?3 WHERE id = ?1",
                params![id, url, now],
            )
            .map_err(|e| CommandError::io("update subscription", e))?;
        if affected == 0 {
            return Err(CommandError::resource_not_found(
                "profile",
                format!("no profile with id '{id}'"),
            ));
        }

        // 写文件在提交之前，失败就整体回滚 —— 和 `create` 同一个道理。
        let changed = std::fs::read_to_string(&path).ok().as_deref() != Some(content);
        if changed {
            crate::config::io::atomic_write(&path, content.as_bytes())?;
        }

        transaction
            .commit()
            .map_err(|e| CommandError::io("commit subscription", e))?;
        Ok(changed)
    })
}

pub fn read_content(store: &Store, id: &str) -> Result<String, CommandError> {
    // 先确认档案存在，这样「没有这个档案」和「内容文件丢了」能给出不同的报错。
    find(store, id)?;
    let path = content_path(id)?;
    std::fs::read_to_string(&path).map_err(|e| {
        CommandError::resource_not_found("profile content", format!("{}: {e}", path.display()))
    })
}

pub fn rename(store: &Store, id: &str, new_name: &str) -> Result<(), CommandError> {
    store.with(|connection| {
        // UNIQUE 冲突这里会直接报出来 —— 不需要自己先查一遍再插，那中间还有
        // 竞态窗口。
        let affected = connection
            .execute(
                "UPDATE profiles SET name = ?2 WHERE id = ?1",
                params![id, new_name],
            )
            .map_err(|e| {
                if format!("{e}").contains("UNIQUE") {
                    CommandError::validation(format!("A profile named '{new_name}' already exists"))
                } else {
                    CommandError::io("rename profile", e)
                }
            })?;
        if affected == 0 {
            return Err(CommandError::resource_not_found(
                "profile",
                format!("no profile with id '{id}'"),
            ));
        }
        Ok(())
    })
}

pub fn delete(store: &Store, id: &str) -> Result<(), CommandError> {
    store.with(|connection| {
        let affected = connection
            .execute("DELETE FROM profiles WHERE id = ?1", [id])
            .map_err(|e| CommandError::io("delete profile", e))?;
        if affected == 0 {
            return Err(CommandError::resource_not_found(
                "profile",
                format!("no profile with id '{id}'"),
            ));
        }
        // 按档案存的设置（期望出口、Clash 模式）跟着走，不然会一直留在表里没人
        // 认领。
        connection
            .execute(
                "DELETE FROM settings WHERE scope IN (?1, ?2) AND key = ?3",
                params![
                    super::settings::SCOPE_EXIT_EXPECT,
                    super::settings::SCOPE_CLASH_MODE,
                    id
                ],
            )
            .map_err(|e| CommandError::io("delete per-profile settings", e))?;
        // 内容文件删失败不回滚：数据库里已经没有这一行了，留一个没人引用的
        // 文件是无害的，而为它把删除操作整个失败掉才是坏体验。
        if let Ok(path) = content_path(id)
            && path.exists()
            && let Err(e) = std::fs::remove_file(&path)
        {
            tracing::warn!(error = ?e, id, "failed to remove profile content file");
        }
        Ok(())
    })
}

pub fn set_auto_update(
    store: &Store,
    id: &str,
    enabled: bool,
    interval_minutes: Option<u32>,
) -> Result<(), CommandError> {
    store.with(|connection| {
        let affected = connection
            .execute(
                "UPDATE profiles SET auto_update = ?2, interval_min = ?3 WHERE id = ?1",
                params![id, enabled as i64, interval_minutes.map(|v| v as i64)],
            )
            .map_err(|e| CommandError::io("update auto-update settings", e))?;
        if affected == 0 {
            return Err(CommandError::resource_not_found(
                "profile",
                format!("no profile with id '{id}'"),
            ));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(s)
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    fn profile(auto_update: bool, last_updated: Option<&str>, interval: Option<u32>) -> Profile {
        Profile {
            id: "id".into(),
            name: "name".into(),
            url: Some("https://example.invalid/sub".into()),
            last_updated: last_updated.map(str::to_string),
            auto_update,
            update_interval_minutes: interval,
        }
    }

    #[test]
    fn interval_never_goes_below_the_floor() {
        assert_eq!(interval_or_default(None), DEFAULT_UPDATE_INTERVAL_MINUTES);
        assert_eq!(
            interval_or_default(Some(1)),
            MINIMUM_UPDATE_INTERVAL_MINUTES
        );
        assert_eq!(interval_or_default(Some(120)), 120);
    }

    #[test]
    fn a_never_fetched_subscription_is_due_immediately() {
        assert!(is_due(
            &profile(true, None, None),
            None,
            utc("2026-01-01T00:00:00Z")
        ));
    }

    #[test]
    fn a_local_file_is_never_due() {
        let mut local = profile(true, None, None);
        local.url = None;
        assert!(!is_due(&local, None, utc("2026-01-01T00:00:00Z")));
    }

    #[test]
    fn due_only_after_the_interval_has_elapsed() {
        let entry = profile(true, Some("2026-01-01T00:00:00Z"), Some(60));
        assert!(!is_due(&entry, None, utc("2026-01-01T00:59:00Z")));
        assert!(is_due(&entry, None, utc("2026-01-01T01:00:00Z")));
    }

    #[test]
    fn auto_update_off_is_never_due() {
        assert!(!is_due(
            &profile(false, None, None),
            None,
            utc("2026-01-01T00:00:00Z")
        ));
    }

    #[test]
    fn a_failed_attempt_waits_out_a_full_interval() {
        // 抓取失败不动 `last_updated`。只看它的话，一个坏掉的订阅到期之后
        // 每次扫描（60 秒一次）都会重抓。
        let entry = profile(true, Some("2026-01-01T00:00:00Z"), Some(60));
        let attempt = Some(utc("2026-01-01T01:00:00Z"));
        assert!(!is_due(&entry, attempt, utc("2026-01-01T01:01:00Z")));
        assert!(!is_due(&entry, attempt, utc("2026-01-01T01:59:00Z")));
        assert!(is_due(&entry, attempt, utc("2026-01-01T02:00:00Z")));

        // 从没成功过的也一样。
        let never = profile(true, None, Some(60));
        assert!(!is_due(&never, attempt, utc("2026-01-01T01:01:00Z")));
    }

    #[test]
    fn a_success_after_the_last_attempt_restarts_the_interval() {
        // 失败之后用户手动更新成功了 —— 从较晚的那个时刻重新计时。
        let entry = profile(true, Some("2026-01-01T01:30:00Z"), Some(60));
        let attempt = Some(utc("2026-01-01T01:00:00Z"));
        assert!(!is_due(&entry, attempt, utc("2026-01-01T02:00:00Z")));
        assert!(is_due(&entry, attempt, utc("2026-01-01T02:30:00Z")));
    }

    #[test]
    fn shared_intervals_are_sanitised_on_the_way_in() {
        assert_eq!(interval_from_shared(0), None);
        assert_eq!(interval_from_shared(-5), None);
        assert_eq!(
            interval_from_shared(1),
            Some(MINIMUM_UPDATE_INTERVAL_MINUTES)
        );
        assert_eq!(interval_from_shared(720), Some(720));
    }

    const OLD_URL: &str = "https://example.invalid/old";
    const NEW_URL: &str = "https://example.invalid/new";

    #[test]
    fn unchanged_content_still_moves_the_timestamp() {
        // 审计项 H-1：抓回来的内容和磁盘上一模一样 —— 这一轮确实检查过了，
        // 但调用方要靠返回的 `false` 知道不该重载正在跑的实例。
        let store = Store::open_in_memory().expect("in-memory store");
        let created = create(&store, "sub", Some(OLD_URL.into()), "{}").expect("create");
        let before = find(&store, &created.id).expect("find").last_updated;

        let changed = store_fetched(&store, &created.id, OLD_URL, "{}").expect("store");

        assert!(!changed);
        let after = find(&store, &created.id).expect("find").last_updated;
        assert!(after.is_some(), "the check itself is always recorded");
        assert_ne!(after, before, "the timestamp moved");
    }

    #[test]
    fn a_new_url_and_its_content_land_together() {
        let store = Store::open_in_memory().expect("in-memory store");
        let created = create(&store, "sub", Some(OLD_URL.into()), "{}").expect("create");

        let changed = store_fetched(&store, &created.id, NEW_URL, "{\"log\":{}}").expect("store");

        assert!(changed);
        let after = find(&store, &created.id).expect("find");
        assert_eq!(after.url.as_deref(), Some(NEW_URL));
        assert_eq!(
            read_content(&store, &created.id).expect("content"),
            "{\"log\":{}}"
        );
    }

    #[test]
    fn storing_into_a_missing_profile_fails_without_leaving_a_file() {
        // 抓取期间档案被删掉了。
        let store = Store::open_in_memory().expect("in-memory store");
        assert!(store_fetched(&store, "no-such-id", NEW_URL, "{}").is_err());
        assert!(!content_path("no-such-id").expect("path").exists());
    }

    #[test]
    fn unique_name_appends_a_suffix_instead_of_colliding() {
        let store = Store::open_in_memory().expect("in-memory store");
        store
            .with(|connection| {
                let insert = "INSERT INTO profiles (id, name, url, created_at, sort_order)
                              VALUES (?1, ?2, NULL, '2026-01-01T00:00:00Z', 0)";
                connection.execute(insert, ["a", "sub"]).unwrap();

                // 这正是以前会静默覆盖的场景：两个订阅 URL 末段都是 `sub`。
                assert_eq!(unique_name(connection, "sub")?, "sub (1)");
                connection.execute(insert, ["b", "sub (1)"]).unwrap();
                assert_eq!(unique_name(connection, "sub")?, "sub (2)");
                // 没被占用的名字原样返回。
                assert_eq!(unique_name(connection, "other")?, "other");
                Ok(())
            })
            .expect("unique_name");
    }
}
