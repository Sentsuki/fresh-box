// 设置存储 —— 按「区」分行的键值表。
//
// 取代 `app_settings.json` + `backend_prefs.json` + `priority_config.json` +
// `config_override.json` 四个文件。
//
// 分区不是为了好看：`backend_prefs.json` 当初从 `app_settings.json` 里拆出来，
// 是因为后者任何一处解析失败都会把后端依赖的 `auto_close_connections` 一起
// 打回默认值（哪怕坏的是表格列宽这种无关字段）。
// 一区一行之后，这个问题变成 schema 的自然性质，不需要再靠「拆一个文件出来」
// 这种手工隔离。

use rusqlite::{OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};

use crate::errors::CommandError;

use super::Store;

/// 前端设置的各个区。`scope` 固定为 `app`，`key` 是区名。
pub const SCOPE_APP: &str = "app";

/// 后端唯一关心的那一区 —— 窗口关闭行为、切换节点后是否自动断连接。
pub const KEY_BEHAVIOR: &str = "behavior";

/// 档案相关的设置区（`ProfilesSettings`），选中的档案 id 就在里面。
///
/// 和前端读的是**同一个键**：一度这里另开了一个 `selectedProfile` 键，而前端
/// 读的是 `profiles` 区里的字段，两边各写各的谁也看不见谁。
pub const KEY_PROFILES: &str = "profiles";

/// 各档案上次生效的 Clash 模式（rule / global / direct）。`key` 是档案 id ——
/// 有哪些模式、默认是哪个都由那一份配置决定，共用一个值会在切换配置时把模式
/// 带到别的档案去。删档案时这一行跟着删（`profiles::delete`）。
///
/// 由 `services::resident` 的 `SubscribeClashMode` 订阅经 `remember_clash_mode`
/// 写入，启动合成配置时回填成 `clash_api.default_mode` —— 用户选的模式因此能跨
/// 重启保留，而 daemon 仍是运行期唯一的真相源（审计项 M-09）。
pub const SCOPE_CLASH_MODE: &str = "clashMode";

/// 按档案分开记之前，那个全局共用的模式所在的键 —— 只有
/// `adopt_legacy_clash_mode` 还认得它。
const LEGACY_KEY_CLASH_MODE: &str = "clashMode";

/// 最近一次交给 daemon 的是哪份档案（`RunningProfile`）。
const KEY_RUNNING_PROFILE: &str = "runningProfile";

/// 各档案的期望出口（`config::exit_expect`）。`key` 是档案 id —— 组名和节点名
/// 都只在那一份配置里有意义，删档案时这一行跟着删（`profiles::delete`）。
pub const SCOPE_EXIT_EXPECT: &str = "exitExpect";

/// 最近一次交给 daemon 启动的档案。
///
/// 和「选中的档案」是两回事：选中只是界面上的指向，重载失败、或者启动途中又点了
/// 别的档案时，两者就不一致。只在实例确实在跑时才有意义，所以读它要走
/// `services::singbox::running_profile_id`，停止时也不必清。
///
/// 存库而不是放内存：fresh-box 意外退出后再起来，daemon 里的实例可能还在跑。
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct RunningProfile {
    pub id: String,
    /// 没有记录时它会用的模式，见 `remember_clash_mode`。
    pub base_mode: String,
}

pub fn running_profile(store: &Store) -> Option<RunningProfile> {
    get_or_default(store, SCOPE_APP, KEY_RUNNING_PROFILE)
        .ok()
        .flatten()
}

pub fn set_running_profile(store: &Store, running: &RunningProfile) -> Result<(), CommandError> {
    set(store, SCOPE_APP, KEY_RUNNING_PROFILE, &Some(running))
}

pub fn last_clash_mode(store: &Store, profile_id: &str) -> Option<String> {
    get_or_default::<Option<String>>(store, SCOPE_CLASH_MODE, profile_id)
        .ok()
        .flatten()
        .filter(|value| !value.is_empty())
}

fn set_last_clash_mode(store: &Store, profile_id: &str, mode: &str) -> Result<(), CommandError> {
    set(store, SCOPE_CLASH_MODE, profile_id, &Some(mode))
}

/// 记下 daemon 报告的模式，归到正在跑的那份档案名下。
///
/// 还没有记录、而模式就是配置自己的默认值时不记：用户没选过，记下来反而会把
/// 默认值钉死，以后订阅改了 `default_mode` 也不生效。
pub fn remember_clash_mode(store: &Store, mode: &str) -> Result<(), CommandError> {
    let running = match running_profile(store) {
        Some(running) => running,
        None => match selected_profile(store)? {
            Some(id) => RunningProfile {
                id,
                base_mode: String::new(),
            },
            None => return Ok(()),
        },
    };
    if last_clash_mode(store, &running.id).is_none()
        && mode.eq_ignore_ascii_case(&running.base_mode)
    {
        return Ok(());
    }
    set_last_clash_mode(store, &running.id, mode)
}

/// 把以前那个全局共用的模式归到当前选中的档案名下，然后删掉旧的那行。
///
/// 不接过来的话，更新之后第一次启动会悄悄从 Global / Direct 变回 Rule —— 流量
/// 走向变了而用户什么都没做。
pub fn adopt_legacy_clash_mode(store: &Store) -> Result<(), CommandError> {
    let legacy: Option<String> = get_or_default(store, SCOPE_APP, LEGACY_KEY_CLASH_MODE)?;
    let Some(mode) = legacy.filter(|value| !value.is_empty()) else {
        return Ok(());
    };
    if let Some(id) = selected_profile(store)?
        && last_clash_mode(store, &id).is_none()
    {
        set_last_clash_mode(store, &id, &mode)?;
    }
    store.with(|connection| {
        connection
            .execute(
                "DELETE FROM settings WHERE scope = ?1 AND key = ?2",
                params![SCOPE_APP, LEGACY_KEY_CLASH_MODE],
            )
            .map_err(|e| CommandError::io("drop the legacy clash mode", e))?;
        Ok(())
    })
}

/// 读一个区，没有或解析失败就返回默认值。
///
/// 解析失败按「没有」处理而不是报错：一区设置坏掉不该让应用起不来，而它坏了
/// 也影响不到别的区。
pub fn get_or_default<T: DeserializeOwned + Default>(
    store: &Store,
    scope: &str,
    key: &str,
) -> Result<T, CommandError> {
    let raw: Option<String> = store.with(|connection| {
        connection
            .query_row(
                "SELECT value FROM settings WHERE scope = ?1 AND key = ?2",
                params![scope, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| CommandError::io("read setting", e))
    })?;

    Ok(raw
        .and_then(|value| match serde_json::from_str::<T>(&value) {
            Ok(parsed) => Some(parsed),
            Err(e) => {
                tracing::warn!(error = ?e, scope, key, "setting failed to parse, using default");
                None
            }
        })
        .unwrap_or_default())
}

pub fn set<T: Serialize>(
    store: &Store,
    scope: &str,
    key: &str,
    value: &T,
) -> Result<(), CommandError> {
    let encoded = encode(value)?;
    store.with(|connection| write_one(connection, scope, key, &encoded))
}

/// 把一个值编码成存进 `settings.value` 的那串 JSON。
///
/// 单独抽出来是为了 `set_all`：那里要在**进事务之前**把所有区都编码好 ——
/// 编码是纯 CPU 且可能失败的，让它发生在事务里只会平白拉长持锁时间，而且
/// 一个区序列化失败就得回滚已经写进去的那几个。
pub fn encode<T: Serialize>(value: &T) -> Result<String, CommandError> {
    serde_json::to_string(value).map_err(|e| CommandError::json("serialize setting", e))
}

fn write_one(
    connection: &rusqlite::Connection,
    scope: &str,
    key: &str,
    encoded: &str,
) -> Result<(), CommandError> {
    connection
        .execute(
            "INSERT INTO settings (scope, key, value) VALUES (?1, ?2, ?3)
             ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
            params![scope, key, encoded],
        )
        .map_err(|e| CommandError::io("write setting", e))?;
    Ok(())
}

/// 一次事务写完多个区。
///
/// `save_app_settings` 一次要写 8 个区，以前是 8 条独立语句 = 8 次 WAL 提交，
/// 而且没有原子性：中途失败（或进程正好这时没了）会留下半份设置 —— 比如
/// 「关窗行为」那一区已经改了、别的还是旧的。前端每动一个开关就整包保存一次，
/// 所以这条路走得相当频繁（审计项 M-4）。
pub fn set_all(store: &Store, scope: &str, entries: &[(&str, String)]) -> Result<(), CommandError> {
    store.with(|connection| {
        let transaction = connection
            .unchecked_transaction()
            .map_err(|e| CommandError::io("begin settings transaction", e))?;
        for (key, encoded) in entries {
            write_one(&transaction, scope, key, encoded)?;
        }
        transaction
            .commit()
            .map_err(|e| CommandError::io("commit settings transaction", e))
    })
}

/// 当前选中的配置档案 id（没选过则为 `None`）。
pub fn selected_profile(store: &Store) -> Result<Option<String>, CommandError> {
    let profiles: crate::config::app_settings::ProfilesSettings =
        get_or_default(store, SCOPE_APP, KEY_PROFILES)?;
    Ok(profiles
        .selected_profile_id
        .filter(|value| !value.is_empty()))
}

pub fn set_selected_profile(store: &Store, id: Option<&str>) -> Result<(), CommandError> {
    let mut profiles: crate::config::app_settings::ProfilesSettings =
        get_or_default(store, SCOPE_APP, KEY_PROFILES)?;
    profiles.selected_profile_id = id.map(str::to_string);
    set(store, SCOPE_APP, KEY_PROFILES, &profiles)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Behavior {
        theme_mode: String,
        auto_close_connections: bool,
    }

    #[test]
    fn round_trips_a_section() {
        let store = Store::open_in_memory().expect("store");
        let value = Behavior {
            theme_mode: "dark".into(),
            auto_close_connections: true,
        };
        set(&store, SCOPE_APP, KEY_BEHAVIOR, &value).expect("write");
        let read: Behavior = get_or_default(&store, SCOPE_APP, KEY_BEHAVIOR).expect("read");
        assert_eq!(read, value);
    }

    #[test]
    fn a_missing_section_reads_as_default() {
        let store = Store::open_in_memory().expect("store");
        let read: Behavior = get_or_default(&store, SCOPE_APP, "nope").expect("read");
        assert_eq!(read, Behavior::default());
    }

    #[test]
    fn a_corrupt_section_cannot_take_down_its_neighbours() {
        // 这条守的正是 `backend_prefs.json` 当初拆分要解决的问题：以前
        // `app_settings.json` 里任何一处坏掉，后端依赖的行为设置就一起被打回
        // 默认值。现在坏的那一区自己回默认，别的区毫发无损。
        let store = Store::open_in_memory().expect("store");
        let good = Behavior {
            theme_mode: "dark".into(),
            auto_close_connections: true,
        };
        set(&store, SCOPE_APP, KEY_BEHAVIOR, &good).expect("write good section");
        store
            .with(|connection| {
                connection
                    .execute(
                        "INSERT INTO settings (scope, key, value) VALUES (?1, 'broken', '{not json')",
                        [SCOPE_APP],
                    )
                    .map_err(|e| CommandError::io("insert corrupt section", e))?;
                Ok(())
            })
            .expect("insert corrupt section");

        let broken: Behavior = get_or_default(&store, SCOPE_APP, "broken").expect("read");
        assert_eq!(broken, Behavior::default());
        let intact: Behavior = get_or_default(&store, SCOPE_APP, KEY_BEHAVIOR).expect("read");
        assert_eq!(
            intact, good,
            "a corrupt neighbour must not affect this section"
        );
    }

    #[test]
    fn set_all_writes_every_section_atomically() {
        // 审计项 M-4：一次事务，不是 N 条独立语句。原子性这一半没法在单进程
        // 里直接观测（没有可注入的中途失败点），能钉住的是「一次调用把每个
        // 区都写对了」，以及它和逐个 `set` 的结果一致。
        let store = Store::open_in_memory().expect("in-memory store");
        let entries = [
            (
                "a",
                encode(&Behavior {
                    auto_close_connections: true,
                    ..Default::default()
                })
                .expect("encode"),
            ),
            (
                "b",
                encode(&Behavior {
                    auto_close_connections: false,
                    ..Default::default()
                })
                .expect("encode"),
            ),
            (
                "c",
                encode(&Behavior {
                    auto_close_connections: true,
                    ..Default::default()
                })
                .expect("encode"),
            ),
        ];
        set_all(&store, SCOPE_APP, &entries).expect("set_all");

        assert!(
            get_or_default::<Behavior>(&store, SCOPE_APP, "a")
                .expect("read")
                .auto_close_connections
        );
        assert!(
            !get_or_default::<Behavior>(&store, SCOPE_APP, "b")
                .expect("read")
                .auto_close_connections
        );
        assert!(
            get_or_default::<Behavior>(&store, SCOPE_APP, "c")
                .expect("read")
                .auto_close_connections
        );
    }

    #[test]
    fn set_all_overwrites_in_place_rather_than_accumulating_rows() {
        // `ON CONFLICT ... DO UPDATE` 在事务里也要照常生效 —— 前端每动一个
        // 开关就整包保存一次，写重复了就会变成一张只涨不消的表。
        let store = Store::open_in_memory().expect("in-memory store");
        for value in [true, false, true] {
            let entries = [(
                "a",
                encode(&Behavior {
                    auto_close_connections: value,
                    ..Default::default()
                })
                .expect("encode"),
            )];
            set_all(&store, SCOPE_APP, &entries).expect("set_all");
        }

        let rows: i64 = store
            .with(|connection| {
                connection
                    .query_row(
                        "SELECT COUNT(*) FROM settings WHERE scope = ?1 AND key = 'a'",
                        [SCOPE_APP],
                        |row| row.get(0),
                    )
                    .map_err(|e| crate::errors::CommandError::io("count", e))
            })
            .expect("count");
        assert_eq!(rows, 1);
        assert!(
            get_or_default::<Behavior>(&store, SCOPE_APP, "a")
                .expect("read")
                .auto_close_connections
        );
    }

    /// 选中的档案 id 必须和前端读的是同一个键 —— 曾经不是（后端另开了一个
    /// `selectedProfile` 键，前端读 `profiles` 区），两边各写各的。
    fn run(store: &Store, id: &str, base_mode: &str) {
        let running = RunningProfile {
            id: id.into(),
            base_mode: base_mode.into(),
        };
        set_running_profile(store, &running).unwrap();
    }

    #[test]
    fn each_profile_remembers_its_own_clash_mode() {
        let store = Store::open_in_memory().unwrap();
        run(&store, "a", "Rule");
        remember_clash_mode(&store, "Global").unwrap();
        run(&store, "b", "Rule");
        remember_clash_mode(&store, "Direct").unwrap();

        assert_eq!(last_clash_mode(&store, "a").as_deref(), Some("Global"));
        assert_eq!(last_clash_mode(&store, "b").as_deref(), Some("Direct"));
    }

    #[test]
    fn the_profiles_own_default_is_not_pinned_until_the_user_picks_a_mode() {
        let store = Store::open_in_memory().unwrap();
        run(&store, "a", "Rule");
        remember_clash_mode(&store, "rule").unwrap();
        assert_eq!(last_clash_mode(&store, "a"), None);

        // 切走再切回来就是用户选的了，得记住。
        remember_clash_mode(&store, "Global").unwrap();
        remember_clash_mode(&store, "Rule").unwrap();
        assert_eq!(last_clash_mode(&store, "a").as_deref(), Some("Rule"));
    }

    #[test]
    fn an_unknown_running_profile_falls_back_to_the_selected_one() {
        let store = Store::open_in_memory().unwrap();
        remember_clash_mode(&store, "Global").unwrap();
        set_selected_profile(&store, Some("a")).unwrap();
        remember_clash_mode(&store, "Global").unwrap();
        assert_eq!(last_clash_mode(&store, "a").as_deref(), Some("Global"));
    }

    #[test]
    fn the_old_shared_clash_mode_moves_to_the_selected_profile() {
        let store = Store::open_in_memory().unwrap();
        set(&store, SCOPE_APP, LEGACY_KEY_CLASH_MODE, &Some("Global")).unwrap();
        set_selected_profile(&store, Some("a")).unwrap();

        adopt_legacy_clash_mode(&store).unwrap();
        assert_eq!(last_clash_mode(&store, "a").as_deref(), Some("Global"));

        // 只搬一次：旧的那行已经没了，之后选中别的档案不会再被套上。
        set_selected_profile(&store, Some("b")).unwrap();
        adopt_legacy_clash_mode(&store).unwrap();
        assert_eq!(last_clash_mode(&store, "b"), None);
    }

    #[test]
    fn selected_profile_lives_in_the_profiles_section() {
        let store = Store::open_in_memory().expect("store");
        set_selected_profile(&store, Some("abc")).unwrap();
        let section: crate::config::app_settings::ProfilesSettings =
            get_or_default(&store, SCOPE_APP, KEY_PROFILES).unwrap();
        assert_eq!(section.selected_profile_id.as_deref(), Some("abc"));
    }

    #[test]
    fn selected_profile_round_trips_and_clears() {
        let store = Store::open_in_memory().expect("store");
        assert_eq!(selected_profile(&store).unwrap(), None);
        set_selected_profile(&store, Some("abc")).unwrap();
        assert_eq!(selected_profile(&store).unwrap(), Some("abc".into()));
        set_selected_profile(&store, None).unwrap();
        assert_eq!(selected_profile(&store).unwrap(), None);
    }
}
