// ipc.rs —— IPC 边界的装配。
//
// 两套处理器，按命令名分派：
//
//   host 域   走 `tauri-specta`：命令签名和类型一起生成到 `src/gen/host.ts`，
//             前端不再手抄 —— 这是 `types/app.ts` 那份手写镜像的终点。
//   daemon 域 走原生 `generate_handler!`。它们的签名用了 `ipc::Response` 和
//             `Channel<InvokeResponseBody>`：specta 描述不了这两个类型，而换成
//             能描述的（比如 `Vec<u8>`）会让载荷退回 JSON 数字数组，毁掉阶段
//             2/3 建立的二进制透传路径。宁可让这三个留在类型护栏之外 —— 它们
//             只有三个，而且不携带任何业务类型（service 名、method 名、一坨
//             字节），漂移风险本来就最小。
//
// 绑定由 `fresh-box --export-bindings <path>`（`pnpm gen:host`）生成，只导出
// 就退出，不起窗口。为什么不放在 `cargo test` 里，见 `tests/bindings.rs`。

use crate::commands;

/// 把 host 域的命令签名与类型导出成 `src/gen/host.ts`。
///
/// 在一条大栈的线程上跑：specta 的类型导出是递归的，`AppSettings` 那种嵌套
/// 结构在 Windows 默认 1 MB 的主线程栈上会直接溢出。
pub fn export_bindings(path: &str) -> Result<(), String> {
    let path = path.to_string();
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            specta_builder()
                .export(specta_typescript::Typescript::default(), &path)
                .map_err(|e| e.to_string())
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "binding export thread panicked".to_string())?
}

/// host 域的 specta builder。`invoke_handler` 用它注册命令，`export_bindings`
/// 用它导出 TypeScript —— 两边必须是同一个定义，否则生成的绑定和真正注册的命令
/// 会悄悄对不上。
fn specta_builder() -> tauri_specta::Builder<tauri::Wry> {
    tauri_specta::Builder::new()
        .commands(tauri_specta::collect_commands![
            commands::singbox::start_singbox,
            commands::singbox::stop_singbox,
            commands::singbox::get_daemon_state,
            commands::singbox::retry_daemon_connection,
            commands::singbox::take_over_daemon,
            commands::singbox::is_daemon_service_installed,
            commands::singbox::install_daemon_service,
            commands::singbox::uninstall_daemon_service,
            commands::singbox::repair_daemon_service,
            commands::app::is_autostart_enabled,
            commands::app::enable_autostart,
            commands::app::disable_autostart,
            commands::config::list_profiles,
            commands::config::import_profile_file,
            commands::config::import_profile_data,
            commands::config::export_profile,
            commands::config::delete_profile,
            commands::config::rename_profile,
            commands::config::edit_subscription_url,
            commands::config::set_subscription_auto_update,
            commands::config::open_config_file,
            commands::config::open_app_directory,
            commands::config::load_app_settings,
            commands::config::save_app_settings,
            commands::config_override::enable_config_override,
            commands::config_override::disable_config_override,
            commands::config_override::save_config_override,
            commands::config_override::clear_config_override,
            commands::config_override::load_config_override,
            commands::config_override::is_config_override_enabled,
            commands::priority::save_priority_config,
            commands::priority::load_priority_config,
            commands::priority::check_config_fields,
            commands::exit_expect::load_exit_expect,
            commands::exit_expect::set_exit_expect,
            commands::core::get_core_info,
            commands::core::get_working_directory,
            commands::core::destroy_working_directory,
            commands::diagnostics::record_frontend_error,
            commands::app::update_mica_theme,
            commands::config::add_subscription,
            commands::config::update_subscription,
            commands::reports::list_crash_reports_all,
            commands::reports::read_crash_report,
            commands::reports::delete_crash_report,
            commands::reports::delete_all_crash_reports,
            commands::reports::export_crash_report,
            commands::reports::list_oom_reports,
            commands::reports::read_oom_report,
            commands::reports::delete_oom_report,
            commands::reports::delete_all_oom_reports,
            commands::reports::export_oom_report,
            commands::reports::list_power_reports,
            commands::reports::read_power_report,
            commands::reports::delete_power_report,
            commands::reports::delete_all_power_reports,
            commands::reports::export_power_report,
        ])
        // 相位类型不出现在任何命令签名里（它通过事件推送给前端），得单独导出。
        .typ::<crate::services::singbox::ConnectionPhase>()
        // 抛异常而不是返回 `{status:"ok"|"error"}` 联合：整个前端已经是
        // try/catch 的写法（`invokeCommand` 一直这么包），换成 Result 风格要
        // 改每一个调用点，而收益只是换个错误表达方式。`CommandError` 的
        // 判别式联合仍然会导出，`getErrorKind` 照样能按 `kind` 分支。
        .error_handling(tauri_specta::ErrorHandlingMode::Throw)
        // 一个类型只导出一份。默认会把带 `#[serde(default)]` /
        // `skip_serializing_if` 的类型拆成 `Foo_Serialize` 和 `Foo_Deserialize`，
        // 前端两个方向用的是同一个形状，拆开只会让每处都要挑一份。
        .disable_serde_phases()
}

/// 装好的 invoke handler：host 域走 specta，`daemon_*` 走原生 handler。
pub fn invoke_handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    // rc.30 的 `invoke_handler(&self)` 返回 `impl ... + 'static`，但在 edition
    // 2024 的 RPIT 捕获规则下它仍然捕获了 `&self` 的生命周期（编译器提示的
    // "overcapturing"，要上游加 `+ use<R>` 才能修）。所以 builder 必须活得和
    // 返回的闭包一样久 —— 它本来就是一份进程级、只读的描述，放进 `OnceLock`
    // 名副其实，不是为了绕编译器硬造的全局。
    static BUILDER: std::sync::OnceLock<tauri_specta::Builder<tauri::Wry>> =
        std::sync::OnceLock::new();
    let specta_handler = BUILDER.get_or_init(specta_builder).invoke_handler();
    #[allow(clippy::type_complexity)]
    let bridge_handler: Box<dyn Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync> =
        Box::new(tauri::generate_handler![
            commands::bridge::daemon_unary,
            commands::bridge::daemon_stream,
            commands::bridge::daemon_cancel,
        ]);

    move |invoke| {
        if invoke.message.command().starts_with("daemon_") {
            bridge_handler(invoke)
        } else {
            specta_handler(invoke)
        }
    }
}
