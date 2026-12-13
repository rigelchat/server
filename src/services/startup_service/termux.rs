#[cfg(target_os = "android")]
use std::process::Command;
#[cfg(target_os = "android")]
use std::thread;
#[cfg(target_os = "android")]
use std::time::Duration;
use std::{
    fs,
    path::{Path, PathBuf},
};

use super::{ScopeChoice, validate_clean_path};
#[cfg(target_os = "android")]
use super::{
    ServiceAction, StartupOutcome, exec_command_output, format_command_failure,
    run_command_with_env,
};

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const DEFAULT_TERMUX_PREFIX: &str = "/data/data/com.termux/files/usr";
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const TERMUX_SERVICE_NAME: &str = "rigel-server";

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn shell_single_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn termux_prefix_from(raw: Option<&str>) -> String {
    raw.map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .unwrap_or_else(|| DEFAULT_TERMUX_PREFIX.to_string())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn termux_prefix() -> String {
    termux_prefix_from(std::env::var("PREFIX").ok().as_deref())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn termux_sh_path_for(prefix: &str) -> String {
    format!("{prefix}/bin/sh")
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn termux_service_root_from(prefix: &str, raw_svdir: Option<&str>) -> PathBuf {
    if let Some(svdir) = raw_svdir
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        && Path::new(svdir).is_absolute()
    {
        return PathBuf::from(svdir);
    }
    PathBuf::from(prefix).join("var/service")
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn termux_service_root(prefix: &str) -> PathBuf {
    termux_service_root_from(prefix, std::env::var("SVDIR").ok().as_deref())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn termux_log_dir(prefix: &Path) -> PathBuf {
    prefix.join("var/log/sv").join(TERMUX_SERVICE_NAME)
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn render_termux_service_run(sh_path: &str, exe_path: &str, work_dir: &str) -> String {
    let wd = shell_single_quote(work_dir);
    let exe = shell_single_quote(exe_path);

    format!(
        "#!{sh_path}\n\
         exec 2>&1\n\
         if command -v termux-wake-lock >/dev/null 2>&1; then\n\
             termux-wake-lock >/dev/null 2>&1 || true\n\
         fi\n\
         cd {wd} || exit 1\n\
         exec {exe}\n"
    )
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn render_termux_log_run(sh_path: &str, log_dir: &str) -> String {
    let dir = shell_single_quote(log_dir);
    format!(
        "#!{sh_path}\n\
         mkdir -p {dir} || exit 1\n\
         exec svlogd -tt {dir}\n"
    )
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn find_sv_program(prefix: &Path) -> Option<PathBuf> {
    let prefix_sv = prefix.join("bin/sv");
    if prefix_sv.is_file() {
        return Some(prefix_sv);
    }
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join("sv"))
        .find(|candidate| candidate.is_file())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn validate_termux_services_ready(
    sv_bin: Option<PathBuf>,
    service_root: &Path,
) -> Result<PathBuf, String> {
    match sv_bin {
        Some(bin) if service_root.is_dir() => Ok(bin),
        _ => Err(format!(
            "termux-services is not installed or initialized (missing 'sv' or '{}').\n\
             Install it in Termux with:\n  pkg install termux-services\n\
             Then restart Termux once so runsvdir starts, and re-run your command.",
            service_root.display()
        )),
    }
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn set_executable_mode(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|err| {
            format!(
                "Failed to set executable permissions on '{}': {err}",
                path.display()
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn write_termux_service_files(
    prefix: &Path,
    service_dir: &Path,
    sh_path: &str,
    exe_str: &str,
    work_str: &str,
    start: bool,
) -> Result<PathBuf, String> {
    let log_sub_dir = service_dir.join("log");
    fs::create_dir_all(&log_sub_dir).map_err(|err| {
        format!(
            "Failed to create service directory '{}': {err}",
            log_sub_dir.display()
        )
    })?;

    // Write or clear the `down` marker before placing the executable `run` script
    // so an active `runsvdir` loop cannot start the service when `--now` is omitted.
    let down_path = service_dir.join("down");
    if start {
        if down_path.exists() {
            fs::remove_file(&down_path)
                .map_err(|err| format!("Failed to remove '{}': {err}", down_path.display()))?;
        }
    } else if !down_path.exists() {
        fs::write(&down_path, "")
            .map_err(|err| format!("Failed to write '{}': {err}", down_path.display()))?;
    }

    let log_dir = termux_log_dir(prefix);
    let log_run_path = log_sub_dir.join("run");
    if fs::symlink_metadata(&log_run_path).is_ok() {
        fs::remove_file(&log_run_path)
            .map_err(|err| format!("Failed to replace '{}': {err}", log_run_path.display()))?;
    }

    let svlogger = prefix.join("share/termux-services/svlogger");
    #[cfg(unix)]
    let linked_svlogger = if svlogger.exists() {
        std::os::unix::fs::symlink(&svlogger, &log_run_path)
            .map_err(|err| format!("Failed to symlink '{}': {err}", log_run_path.display()))?;
        true
    } else {
        false
    };
    #[cfg(not(unix))]
    let linked_svlogger = {
        let _ = &svlogger;
        false
    };

    if !linked_svlogger {
        let log_dir_str = validate_clean_path("log directory", &log_dir)?;
        let log_script = render_termux_log_run(sh_path, &log_dir_str);
        fs::write(&log_run_path, log_script)
            .map_err(|err| format!("Failed to write '{}': {err}", log_run_path.display()))?;
        set_executable_mode(&log_run_path)?;
    }

    let run_path = service_dir.join("run");
    let run_script = render_termux_service_run(sh_path, exe_str, work_str);
    fs::write(&run_path, run_script)
        .map_err(|err| format!("Failed to write '{}': {err}", run_path.display()))?;
    set_executable_mode(&run_path)?;

    Ok(log_dir.join("current"))
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn validate_termux_scope(choice: ScopeChoice) -> Result<(), String> {
    if choice == ScopeChoice::System {
        return Err(
            "System-wide services are not supported on Android/Termux. Run without --system (or pass --user)."
                .to_string(),
        );
    }
    Ok(())
}

#[cfg(target_os = "android")]
fn legacy_termux_boot_script_path() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".termux/boot/rigel-server.sh"))
}

#[cfg(target_os = "android")]
fn run_sv(sv_bin: &Path, service_root: &Path, args: &[&str]) -> Result<String, String> {
    let sv_str = sv_bin.to_string_lossy();
    let svdir_str = service_root.to_string_lossy();
    run_command_with_env(sv_str.as_ref(), args, &[("SVDIR", svdir_str.as_ref())])
}

#[cfg(target_os = "android")]
fn run_sv_output(
    sv_bin: &Path,
    service_root: &Path,
    args: &[&str],
) -> Result<std::process::Output, String> {
    let sv_str = sv_bin.to_string_lossy();
    let svdir_str = service_root.to_string_lossy();
    exec_command_output(sv_str.as_ref(), args, &[("SVDIR", svdir_str.as_ref())])
}

#[cfg(target_os = "android")]
fn is_runsvdir_definitely_stopped() -> bool {
    match Command::new("pgrep").args(["-x", "runsvdir"]).output() {
        Ok(output) => !output.status.success(),
        Err(_) => false,
    }
}

#[cfg(target_os = "android")]
fn wait_for_runsv_supervisor(service_dir: &Path) -> bool {
    let ok_pipe = service_dir.join("supervise/ok");
    if ok_pipe.exists() {
        return true;
    }
    if is_runsvdir_definitely_stopped() {
        return false;
    }
    // `runsvdir` rescans `$SVDIR` every ~5 seconds when a new service folder appears.
    for _ in 0..24 {
        thread::sleep(Duration::from_millis(250));
        if ok_pipe.exists() {
            return true;
        }
    }
    false
}

#[cfg(target_os = "android")]
fn is_service_running(sv_bin: &Path, service_root: &Path) -> bool {
    run_sv_output(sv_bin, service_root, &["status", TERMUX_SERVICE_NAME])
        .is_ok_and(|out| out.status.success())
}

#[cfg(target_os = "android")]
pub(super) fn install_termux(
    choice: ScopeChoice,
    exe_str: &str,
    work_str: &str,
    start: bool,
    mut notes: Vec<String>,
) -> Result<StartupOutcome, String> {
    validate_termux_scope(choice)?;

    let prefix_str = termux_prefix();
    let prefix = Path::new(&prefix_str);
    let sh_path = termux_sh_path_for(&prefix_str);
    let service_root = termux_service_root(&prefix_str);
    let sv_bin = validate_termux_services_ready(find_sv_program(prefix), &service_root)?;

    let service_dir = service_root.join(TERMUX_SERVICE_NAME);
    let was_supervised = service_dir.join("supervise/ok").exists();
    let log_file =
        write_termux_service_files(prefix, &service_dir, &sh_path, exe_str, work_str, start)?;

    if start {
        if wait_for_runsv_supervisor(&service_dir) {
            if was_supervised && is_service_running(&sv_bin, &service_root) {
                run_sv(
                    &sv_bin,
                    &service_root,
                    &["-w", "15", "restart", TERMUX_SERVICE_NAME],
                )?;
            } else {
                run_sv(
                    &sv_bin,
                    &service_root,
                    &["-w", "15", "start", TERMUX_SERVICE_NAME],
                )?;
            }
        } else {
            notes.push(format!(
                "Supervisor 'runsvdir' is not running yet. Restart Termux once so termux-services initializes, then run: rigel-server service start (or: sv up {TERMUX_SERVICE_NAME})"
            ));
        }
    } else {
        notes.push(format!(
            "Enable automatic startup and start now with: sv-enable {TERMUX_SERVICE_NAME} (or start once with: rigel-server service start)"
        ));
    }

    notes.push(format!(
        "Manage anytime with: rigel-server service {{start|stop|restart|status}} (or: sv {{up|down|restart|status}} {TERMUX_SERVICE_NAME})"
    ));
    notes.push(format!("Logs will be written to: {}", log_file.display()));

    if let Some(legacy) = legacy_termux_boot_script_path()
        && legacy.exists()
    {
        notes.push(format!(
            "Note: legacy Termux:Boot script found at {}. Remove it if no longer needed so it does not conflict with termux-services.",
            legacy.display()
        ));
    }

    Ok(StartupOutcome {
        summary: format!("Registered Termux service at {}.", service_dir.display()),
        notes,
    })
}

#[cfg(target_os = "android")]
pub(super) fn uninstall_termux(choice: ScopeChoice) -> Result<StartupOutcome, String> {
    validate_termux_scope(choice)?;

    let prefix_str = termux_prefix();
    let prefix = Path::new(&prefix_str);
    let service_root = termux_service_root(&prefix_str);
    let service_dir = service_root.join(TERMUX_SERVICE_NAME);
    let legacy_boot = legacy_termux_boot_script_path();

    if !service_dir.exists() {
        if let Some(legacy) = legacy_boot
            && legacy.exists()
        {
            fs::remove_file(&legacy)
                .map_err(|err| format!("Failed to remove '{}': {err}", legacy.display()))?;
            return Ok(StartupOutcome {
                summary: format!("Removed legacy Termux:Boot script {}.", legacy.display()),
                notes: vec![
                    "If rigel-server is still running in the background, stop it with: pkill -x rigel-server"
                        .to_string(),
                ],
            });
        }
        return Err(format!(
            "No Termux service found at {}.",
            service_dir.display()
        ));
    }

    if service_dir.join("supervise/ok").exists()
        && let Some(sv_bin) = find_sv_program(prefix)
    {
        let exit_res = run_sv(
            &sv_bin,
            &service_root,
            &["-w", "15", "exit", TERMUX_SERVICE_NAME],
        );
        if exit_res.is_err() {
            let _ = run_sv(
                &sv_bin,
                &service_root,
                &["-w", "15", "force-stop", TERMUX_SERVICE_NAME],
            );
        }
    }

    if let Err(first_err) = fs::remove_dir_all(&service_dir) {
        thread::sleep(Duration::from_millis(250));
        fs::remove_dir_all(&service_dir)
            .map_err(|_| format!("Failed to remove '{}': {first_err}", service_dir.display()))?;
    }

    let mut notes = Vec::new();
    if let Some(legacy) = legacy_boot
        && legacy.exists()
        && fs::remove_file(&legacy).is_ok()
    {
        notes.push(format!(
            "Also removed legacy Termux:Boot script {}.",
            legacy.display()
        ));
    }

    Ok(StartupOutcome {
        summary: format!("Removed Termux service {}.", service_dir.display()),
        notes,
    })
}

#[cfg(target_os = "android")]
pub(super) fn control_termux(
    choice: ScopeChoice,
    action: ServiceAction,
) -> Result<StartupOutcome, String> {
    validate_termux_scope(choice)?;

    let prefix_str = termux_prefix();
    let prefix = Path::new(&prefix_str);
    let service_root = termux_service_root(&prefix_str);
    let sv_bin = validate_termux_services_ready(find_sv_program(prefix), &service_root)?;
    let service_dir = service_root.join(TERMUX_SERVICE_NAME);

    if !service_dir.exists() {
        return Err(format!(
            "No Termux service found at {}. Register it first with: rigel-server service install --now",
            service_dir.display()
        ));
    }

    let autostart_disabled = service_dir.join("down").exists();
    let log_file = termux_log_dir(prefix).join("current");

    match action {
        ServiceAction::Start | ServiceAction::Restart => {
            if !wait_for_runsv_supervisor(&service_dir) {
                return Err(format!(
                    "Termux service supervisor (runsv) is not active for '{}'. Restart Termux once so runsvdir starts, then retry.",
                    service_dir.display()
                ));
            }
            let sv_cmd = if action == ServiceAction::Start {
                "start"
            } else {
                "restart"
            };
            run_sv(
                &sv_bin,
                &service_root,
                &["-w", "15", sv_cmd, TERMUX_SERVICE_NAME],
            )?;

            let mut notes = Vec::new();
            if autostart_disabled {
                notes.push(format!(
                    "Note: autostart is disabled ('down' file present). Run 'sv-enable {TERMUX_SERVICE_NAME}' to start automatically when Termux opens."
                ));
            }
            let verb_done = if action == ServiceAction::Start {
                "Started"
            } else {
                "Restarted"
            };
            Ok(StartupOutcome {
                summary: format!("{verb_done} Termux service '{TERMUX_SERVICE_NAME}'."),
                notes,
            })
        }
        ServiceAction::Stop => {
            if !service_dir.join("supervise/ok").exists() {
                return Err(format!(
                    "Termux service supervisor (runsv) is not active for '{}'.",
                    service_dir.display()
                ));
            }
            run_sv(
                &sv_bin,
                &service_root,
                &["-w", "15", "stop", TERMUX_SERVICE_NAME],
            )?;
            Ok(StartupOutcome {
                summary: format!("Stopped Termux service '{TERMUX_SERVICE_NAME}'."),
                notes: Vec::new(),
            })
        }
        ServiceAction::Status => {
            let mut notes = vec![
                format!("Service directory: {}", service_dir.display()),
                format!(
                    "Autostart: {}",
                    if autostart_disabled {
                        "disabled (run 'sv-enable rigel-server' to enable)"
                    } else {
                        "enabled"
                    }
                ),
                format!("Log file: {}", log_file.display()),
            ];

            if !service_dir.join("supervise/ok").exists() {
                notes.push(
                    "Note: runsv supervisor is not active yet (restart Termux if you just installed termux-services)."
                        .to_string(),
                );
                return Ok(StartupOutcome {
                    summary: format!(
                        "Termux service '{TERMUX_SERVICE_NAME}' is stopped (supervisor not active)."
                    ),
                    notes,
                });
            }

            let args = ["status", TERMUX_SERVICE_NAME];
            let output = run_sv_output(&sv_bin, &service_root, &args)?;
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let valid_status_code =
                output.status.success() || matches!(output.status.code(), Some(3 | 4));
            if !stdout.is_empty() && valid_status_code {
                Ok(StartupOutcome {
                    summary: stdout,
                    notes,
                })
            } else {
                Err(format_command_failure("sv", &args, &output))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(not(unix), ignore = "requires Unix path semantics")]
    fn resolves_termux_prefix_and_svdir() {
        assert_eq!(termux_prefix_from(None), DEFAULT_TERMUX_PREFIX);
        assert_eq!(termux_prefix_from(Some("  ")), DEFAULT_TERMUX_PREFIX);
        assert_eq!(
            termux_prefix_from(Some("/bad\npath")),
            DEFAULT_TERMUX_PREFIX
        );
        assert_eq!(
            termux_prefix_from(Some("/data/data/com.termux/files/usr/")),
            "/data/data/com.termux/files/usr"
        );

        assert_eq!(
            termux_service_root_from("/custom/usr", None),
            PathBuf::from("/custom/usr/var/service")
        );
        assert_eq!(
            termux_service_root_from("/custom/usr", Some("relative/path")),
            PathBuf::from("/custom/usr/var/service")
        );
        assert_eq!(
            termux_service_root_from("/custom/usr", Some("/tmp/svdir/")),
            PathBuf::from("/tmp/svdir")
        );
    }

    #[test]
    fn renders_termux_service_scripts_with_safe_shell_quoting() {
        let run_script = render_termux_service_run(
            "/data/data/com.termux/files/usr/bin/sh",
            "/data/data/com.termux/files/home/o'brien/rigel-server",
            "/data/data/com.termux/files/home/o'brien",
        );
        assert!(run_script.starts_with("#!/data/data/com.termux/files/usr/bin/sh\n"));
        assert!(run_script.contains("exec 2>&1\n"));
        assert!(run_script.contains("termux-wake-lock"));
        assert!(
            run_script.contains("cd '/data/data/com.termux/files/home/o'\\''brien' || exit 1\n")
        );
        assert!(
            run_script
                .contains("exec '/data/data/com.termux/files/home/o'\\''brien/rigel-server'\n")
        );

        let log_script = render_termux_log_run(
            "/data/data/com.termux/files/usr/bin/sh",
            "/data/data/com.termux/files/usr/var/log/sv/rigel-server",
        );
        assert!(log_script.contains("exec svlogd -tt "));
    }

    #[test]
    fn writes_termux_service_layout_and_toggles_down_marker() {
        let base = std::env::temp_dir().join(format!(
            "rigel-termux-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let prefix = base.join("usr");
        let svlogger = prefix.join("share/termux-services/svlogger");
        fs::create_dir_all(svlogger.parent().unwrap()).unwrap();
        fs::write(&svlogger, "#!/bin/sh\n").unwrap();

        let service_dir = prefix.join("var/service/rigel-server");

        let log_file = write_termux_service_files(
            &prefix,
            &service_dir,
            "/data/data/com.termux/files/usr/bin/sh",
            "/tmp/rigel-server",
            "/tmp",
            false,
        )
        .unwrap();

        assert!(service_dir.join("down").exists());
        assert!(service_dir.join("run").is_file());
        assert!(service_dir.join("log/run").exists());
        assert_eq!(log_file, prefix.join("var/log/sv/rigel-server/current"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(service_dir.join("run"))
                .unwrap()
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0);
            assert_eq!(
                fs::read_link(service_dir.join("log/run")).unwrap(),
                svlogger
            );
        }

        // Re-running with `start = true` removes the `down` marker.
        write_termux_service_files(
            &prefix,
            &service_dir,
            "/data/data/com.termux/files/usr/bin/sh",
            "/tmp/rigel-server",
            "/tmp",
            true,
        )
        .unwrap();
        assert!(!service_dir.join("down").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_missing_termux_services_and_system_scope() {
        assert!(validate_termux_scope(ScopeChoice::System).is_err());
        assert!(validate_termux_scope(ScopeChoice::User).is_ok());
        assert!(validate_termux_scope(ScopeChoice::Auto).is_ok());

        let err = validate_termux_services_ready(None, Path::new("/nonexistent/var/service"))
            .unwrap_err();
        assert!(err.contains("pkg install termux-services"));
    }
}
