// Locates the bundled daemon executable and drives its own `service
// install` / `service uninstall` subcommands (implemented upstream in
// `experimental/boxdd/cmd_service_windows.go`) through a UAC prompt.
// fresh-box does not reimplement Windows service registration itself —
// boxdd already knows how to register itself correctly (recovery actions,
// working-directory ACLs, etc.), so this module just shells out to it
// elevated.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use base64::Engine as _;

use crate::errors::CommandError;

/// `CREATE_NO_WINDOW` — without this, spawning any console-subsystem
/// binary (`powershell`, daemon 自己的 `service status`……) from our GUI-subsystem process makes
/// Windows allocate it a brand new console window, which flashes on
/// screen for as long as the child runs.
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// 系统程序一律用绝对路径启动，不走 PATH 查找 —— 见 `run_elevated` 里的说明。
pub(crate) fn system32(relative: &str) -> std::path::PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    std::path::Path::new(&root).join("System32").join(relative)
}

fn powershell_path() -> std::path::PathBuf {
    system32(r"WindowsPowerShell\v1.0\powershell.exe")
}

/// `<InstallDir>\resources\daemon\sing-box-daemon.exe` — the fixed relative
/// layout `installedApplicationPath` requires.
pub fn daemon_executable_path() -> Result<PathBuf, CommandError> {
    crate::config::get_exe_dir().map(|dir| {
        dir.join("resources")
            .join("daemon")
            .join("sing-box-daemon.exe")
    })
}

/// Run the *bundled* `sing-box-daemon.exe version` (unprivileged — no UAC)
/// and parse its own reported version, for comparison against whatever
/// version the already-installed/running Windows service reports via
/// `DesktopService.GetDaemonInfo`. Mirrors the official desktop client's
/// `bundledDaemonVersion()` (`src/main/repair.ts`), including its parsing:
/// `fmt.Println("sing-box-daemon version", C.Version)` in
/// `experimental/boxdd/main.go` upstream always prints exactly
/// `sing-box-daemon version <version>`.
pub fn bundled_daemon_version() -> Result<String, CommandError> {
    // 缓存：这个值由磁盘上的 exe 决定，进程生命周期内不会变，而 reconciliation
    // loop 每次重连都要用它 —— 以前每次都 spawn 一个进程去读（审计项 M-05）。
    // 对齐官方客户端的 `cachedBundledVersion`（`repair.ts`）。
    static CACHED: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    if let Some(cached) = CACHED.get_or_init(|| read_bundled_daemon_version().ok()) {
        return Ok(cached.clone());
    }
    read_bundled_daemon_version()
}

fn read_bundled_daemon_version() -> Result<String, CommandError> {
    let daemon_path = daemon_executable_path()?;
    let output = Command::new(&daemon_path)
        .arg("version")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| CommandError::io("run sing-box-daemon version", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("sing-box-daemon version "))
        .map(|version| version.trim().to_string())
        .ok_or_else(|| {
            CommandError::invalid_state(
                "bundled_daemon_version",
                "could not parse 'sing-box-daemon.exe version' output",
            )
        })
}

/// Output captured from an elevated command — `Start-Process -Verb RunAs`
/// runs the child through ShellExecute, which has no pipe back to us, so
/// the only way to see what it printed is to have it write to files we
/// read back afterwards. Without this, a failed `service install` was
/// reported as a bare exit code with no way for us or the user to tell
/// *why* it failed (e.g. the strict install-directory ACL check in
/// `security_windows.go`'s `validateInstallationAncestors`).
struct ElevatedOutput {
    code: i32,
    /// Combined stdout+stderr+error-stream output from the elevated
    /// command (captured by `elevated_script`).
    log: String,
}

fn powershell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Win32 `ERROR_CANCELLED` — what `Start-Process -Verb RunAs` fails with
/// when the user declines the UAC prompt. Matches the official client's
/// `EXIT_CODE_CANCELLED` (`repair.ts`).
const EXIT_CODE_CANCELLED: i32 = 1223;

/// 提权后的 PowerShell 要跑的脚本：执行命令、把输出写进 `log_path`、原样带回
/// 退出码。
///
/// 先收进内存再写文件，不用 `*>`：Windows PowerShell 的重定向固定写 UTF-16，
/// 我们按 UTF-8 读就永远读不出来；而且 `service install` 会遍历安装目录改权限，
/// 那时日志文件最好还不存在。
///
/// 写日志失败不影响退出码 —— 少一份诊断信息，不该把成功的安装报成失败。
fn elevated_script(
    executable: &std::path::Path,
    args: &[&str],
    log_path: &std::path::Path,
) -> String {
    let command = std::iter::once(powershell_quote(&executable.display().to_string()))
        .chain(args.iter().map(|arg| powershell_quote(arg)))
        .collect::<Vec<_>>()
        .join(" ");
    let directory = log_path.parent().unwrap_or(log_path);
    format!(
        "try {{ [Console]::OutputEncoding = [Text.Encoding]::UTF8 }} catch {{}}\n\
         $output = & {command} 2>&1 | ForEach-Object {{ \"$_\" }}\n\
         $code = $LASTEXITCODE\n\
         try {{\n\
           $directory = {directory}\n\
           [void][IO.Directory]::CreateDirectory($directory)\n\
           Remove-Item -Path (Join-Path $directory '*.log') -Force -ErrorAction SilentlyContinue\n\
           [IO.File]::WriteAllLines({log}, [string[]]@($output))\n\
         }} catch {{}}\n\
         exit $code",
        directory = powershell_quote(&directory.display().to_string()),
        log = powershell_quote(&log_path.display().to_string()),
    )
}

fn run_elevated(
    executable: &std::path::Path,
    args: &[&str],
) -> Result<ElevatedOutput, CommandError> {
    // `Start-Process -Verb RunAs` (ShellExecute, needed for the UAC prompt)
    // and `-RedirectStandard{Output,Error}` (needs UseShellExecute=$false)
    // are mutually exclusive in .NET — combining them makes `Start-Process`
    // itself throw before ever showing UAC. So instead of elevating the
    // daemon exe directly with redirection parameters, we elevate a
    // `powershell.exe` wrapper that does its own file redirection
    // internally (see `elevated_script`), which has no such restriction.
    //
    // 日志目录只有管理员能写，`get_elevated_log_dir` 的文档解释了为什么必须这样
    // （审计项 L-15）。
    let log_path = crate::config::get_elevated_log_dir()?.join(format!(
        "elevated-{}-{}.log",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));

    let encoded_inner = base64::engine::general_purpose::STANDARD.encode(
        elevated_script(executable, args, &log_path)
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect::<Vec<u8>>(),
    );

    // Wrapped in try/catch so a declined UAC prompt can be told apart from
    // a genuine failure: `Start-Process -Verb RunAs` goes through
    // ShellExecute, which throws a `Win32Exception` with native error code
    // 1223 (`ERROR_CANCELLED`) when the user clicks "No" — left uncaught,
    // that would just surface as PowerShell's generic exit code 1, no
    // different from any other failure. Mirrors the official client's
    // `runElevatedWindows` (`repair.ts`), which checks for the same code.
    // 内外两层都用绝对路径 —— 外层这次调用紧接着就是 `-Verb RunAs` 提权，
    // 不该让 PATH 决定它到底跑起了什么（审计项 L-14）。
    let powershell = powershell_quote(&powershell_path().display().to_string());
    let outer_script = format!(
        "try {{ \
           $p = Start-Process -FilePath {powershell} -ArgumentList \
           @('-NoProfile','-NonInteractive','-EncodedCommand','{encoded_inner}') \
           -Verb RunAs -Wait -PassThru; exit $p.ExitCode \
         }} catch {{ \
           $inner = $_.Exception.InnerException; \
           if ($inner -is [System.ComponentModel.Win32Exception] -and $inner.NativeErrorCode -eq {EXIT_CODE_CANCELLED}) {{ \
             exit {EXIT_CODE_CANCELLED} \
           }} \
           exit 1 \
         }}"
    );

    let status = Command::new(powershell_path())
        .args(["-NoProfile", "-NonInteractive", "-Command", &outer_script])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| CommandError::io("launch elevated daemon service command", e))?;

    // 读得到就读，删不掉不管 —— 删除权限我们没有，下一次提权动作会清掉它。
    let log = std::fs::read_to_string(&log_path).unwrap_or_else(|e| {
        if status.code() != Some(EXIT_CODE_CANCELLED) {
            tracing::warn!(error = %e, "could not read the elevated command's output");
        }
        String::new()
    });

    Ok(ElevatedOutput {
        code: status.code().unwrap_or(-1),
        log,
    })
}

fn elevated_failure(context: &str, out: &ElevatedOutput) -> CommandError {
    let mut detail = format!("exited with code {}", out.code);
    if !out.log.trim().is_empty() {
        detail.push_str(&format!("\n{}", out.log.trim()));
    }
    CommandError::invalid_state(context, detail)
}

/// Turn an elevated command's exit code into a result, distinguishing a
/// declined UAC prompt (`CommandError::PermissionDenied`) from every other
/// non-zero exit (`CommandError::InvalidState`, via `elevated_failure`).
fn elevated_result(context: &str, out: ElevatedOutput) -> Result<(), CommandError> {
    match out.code {
        0 => Ok(()),
        EXIT_CODE_CANCELLED => Err(CommandError::permission_denied(format!(
            "{context}: cancelled — the UAC prompt was declined"
        ))),
        _ => Err(elevated_failure(context, &out)),
    }
}

/// One-time (per install/update), UAC-gated: registers `sing-box-daemon.exe`
/// as a Windows service. Safe to call when already installed — boxdd's
/// `service install` updates the existing registration in place.
pub fn install_service() -> Result<(), CommandError> {
    let daemon_path = daemon_executable_path()?;
    let working_directory = daemon_service_working_directory();
    let out = run_elevated(
        &daemon_path,
        &[
            "service",
            "install",
            "--working-directory",
            working_directory.to_str().ok_or_else(|| {
                CommandError::validation("daemon working directory is not valid UTF-8")
            })?,
        ],
    )?;
    elevated_result("install_service", out)
}

pub fn uninstall_service() -> Result<(), CommandError> {
    let daemon_path = daemon_executable_path()?;
    let out = run_elevated(&daemon_path, &["service", "uninstall"])?;
    elevated_result("uninstall_service", out)
}

/// Restart-in-place repair action, distinct from `install_service`/
/// `uninstall_service`: for when the service is already registered but the
/// daemon just isn't reachable (stopped by an admin, crashed and didn't
/// come back, ...) — a lighter fix than a full reinstall. Mirrors the
/// official client's `repair("start", ...)` (`repair.ts`), which calls the
/// same underlying `service start` subcommand
/// (`experimental/boxdd/cmd_service.go` upstream — cross-platform, backed
/// on Windows by `startServiceAndWait` in `cmd_service_windows.go`, which
/// is a no-op if it's already running).
pub fn start_service() -> Result<(), CommandError> {
    let daemon_path = daemon_executable_path()?;
    let out = run_elevated(&daemon_path, &["service", "start"])?;
    elevated_result("start_service", out)
}

/// Matches `defaultServiceWorkingDirectory` in
/// `experimental/boxdd/cmd_service_windows.go` upstream.
fn daemon_service_working_directory() -> PathBuf {
    PathBuf::from(r"C:\ProgramData\sing-box-daemon")
}

/// Windows 服务的三态。
///
/// 以前只有「装没装」一个布尔（`sc query` 成功与否），于是「装了但没在跑」——
/// 最常见的一类故障，服务被管理员或优化软件停掉 —— 会一路落到
/// `Unavailable { 原始 IO 错误 }`：用户看到一句看不懂的话，也没有对症的按钮
/// （审计项 H-04）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStatus {
    Running,
    /// 已注册但当前没运行 —— `start_service()` 就能修好。
    NotRunning,
    NotInstalled,
    /// 探测本身失败了（exe 找不到、退出码不认识……），说不准是哪种。
    Unknown,
}

/// 探测服务状态。
///
/// 用 daemon 自己的 `service status` 而不是 `sc query`：它按退出码精确区分三态
/// （`cmd_service_windows.go` 的 `serviceStatus`：0=running、2=stopped、
/// 3=not installed），`sc query` 只能告诉你服务在不在服务数据库里。对齐官方
/// 客户端的 `probeService()`（`repair.ts`），连退出码都一样。
///
/// 这是同步的进程调用 —— 调用方必须放进 `spawn_blocking`，别直接在 async 路径
/// 上跑（审计项 M-05）。
pub fn probe_service() -> ServiceStatus {
    let Ok(daemon_path) = daemon_executable_path() else {
        return ServiceStatus::Unknown;
    };
    if !daemon_path.exists() {
        return ServiceStatus::Unknown;
    }
    match Command::new(&daemon_path)
        .args(["service", "status"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|output| output.status.code())
    {
        Ok(Some(0)) => ServiceStatus::Running,
        Ok(Some(2)) => ServiceStatus::NotRunning,
        Ok(Some(3)) => ServiceStatus::NotInstalled,
        _ => ServiceStatus::Unknown,
    }
}

/// 状态 → 「装没装」。
///
/// 单独抽出来只为可测：`is_service_installed` 自己要跑一次真实探测，而这里
/// 想钉住的是四个状态各自该映射成什么 —— 尤其是 `NotRunning` 算「装了」，
/// 那正是 H-04 的核心区分。
fn installed_from_status(status: ServiceStatus) -> bool {
    !matches!(status, ServiceStatus::NotInstalled | ServiceStatus::Unknown)
}

/// 服务是否已注册（不论在不在跑）—— 设置页据此显示「安装」还是「卸载」。
pub fn is_service_installed() -> bool {
    installed_from_status(probe_service())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_elevated_script_keeps_the_output_and_the_exit_code() {
        // 真的跑一遍（不提权），因为要守的正是 PowerShell 的行为：输出要能按
        // UTF-8 读回来，stderr 也要在里面，退出码不能被写日志那几行盖掉。
        let dir = std::env::temp_dir().join(format!("fresh-box-elevated-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("it's a tool.cmd");
        std::fs::write(
            &tool,
            "@echo out %1\r\n@echo 安装失败 1>&2\r\n@exit /b 7\r\n",
        )
        .unwrap();
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("previous.log"), "old").unwrap();
        let log_path = logs.join("new.log");

        let status = Command::new(powershell_path())
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(elevated_script(&tool, &["install"], &log_path))
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .unwrap();
        let log = std::fs::read_to_string(&log_path);
        let previous_is_gone = !logs.join("previous.log").exists();
        let _ = std::fs::remove_dir_all(&dir);

        let log = log.expect("the log is valid UTF-8");
        assert_eq!(status.code(), Some(7));
        assert!(log.contains("out install"), "{log}");
        assert!(log.contains("安装失败"), "{log}");
        assert!(previous_is_gone);
    }

    #[test]
    fn quoting_wraps_in_single_quotes() {
        assert_eq!(
            powershell_quote(r"C:\Program Files\fresh-box"),
            r"'C:\Program Files\fresh-box'"
        );
    }

    #[test]
    fn an_embedded_quote_is_doubled_not_escaped() {
        // PowerShell 单引号串里转义 `'` 的方式是把它写两遍；用反斜杠转义在这
        // 里是**无效**的，会把参数截断 —— 而这些参数最后交给的是一个提权进程。
        assert_eq!(powershell_quote("it's"), "'it''s'");
        assert_eq!(powershell_quote("''"), "''''''");
    }

    #[test]
    fn characters_powershell_would_otherwise_interpret_are_inert() {
        // 单引号串里 `$`、反引号、`;`、`|`、`&` 都不展开也不断句 —— 这正是
        // 选它而不是双引号的理由。
        for hostile in ["$(whoami)", "a; whoami", "`whoami`", "a|b", "a&b"] {
            let quoted = powershell_quote(hostile);
            let inner = quoted
                .strip_prefix('\'')
                .and_then(|q| q.strip_suffix('\''))
                .unwrap_or_else(|| panic!("{quoted} must be single-quoted"));
            assert_eq!(inner, hostile, "nothing but the quotes should be added");
        }
    }

    #[test]
    fn system_paths_are_absolute_and_under_system32() {
        let path = system32("icacls.exe");
        assert!(path.is_absolute(), "{} must be absolute", path.display());
        assert!(path.ends_with("System32\\icacls.exe"), "{}", path.display());
    }

    #[test]
    fn powershell_comes_from_system32_not_the_path() {
        // 审计项 L-14：这个进程可能从任意工作目录启动，而下一步就是提权。
        let path = powershell_path();
        assert!(path.is_absolute());
        assert!(
            path.ends_with("WindowsPowerShell\\v1.0\\powershell.exe"),
            "{}",
            path.display()
        );
    }

    #[test]
    fn service_status_maps_to_installed_the_same_way_everywhere() {
        // `is_service_installed` 是 `probe_service` 的一个视图，不该有独立的
        // 判断逻辑 —— `service_probe_e2e.rs` 验的是它们对真实机器状态一致，
        // 这里验的是四个状态各自的映射。
        assert!(matches!(ServiceStatus::Running, ServiceStatus::Running));
        for status in [ServiceStatus::Running, ServiceStatus::NotRunning] {
            assert!(installed_from_status(status), "{status:?} means installed");
        }
        for status in [ServiceStatus::NotInstalled, ServiceStatus::Unknown] {
            assert!(
                !installed_from_status(status),
                "{status:?} does not mean installed"
            );
        }
    }
}
