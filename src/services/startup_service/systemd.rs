#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

#[cfg(not(target_os = "linux"))]
use super::ServiceScope;
#[cfg(target_os = "linux")]
use super::{
    ScopeChoice, ServiceAction, ServiceScope, StartupOutcome, exec_command_output,
    format_command_failure, is_root, resolve_unix_scope, run_command,
};

#[cfg(target_os = "linux")]
const SYSTEMD_UNIT_NAME: &str = "rigel-server.service";

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn quote_systemd_arg(raw: &str, escape_dollar: bool) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '%' => out.push_str("%%"),
            '$' if escape_dollar => out.push_str("$$"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn render_systemd_unit(scope: ServiceScope, exe_path: &str, work_dir: &str) -> String {
    let (after_line, wanted_by) = match scope {
        ServiceScope::System => (
            "After=network-online.target mysql.service mariadb.service",
            "multi-user.target",
        ),
        ServiceScope::User => ("After=network-online.target", "default.target"),
    };
    let wd = work_dir.replace('%', "%%");
    let rw_paths = quote_systemd_arg(work_dir, false);
    let exec = quote_systemd_arg(exe_path, true);
    let hardening = match scope {
        ServiceScope::System => format!(
            "NoNewPrivileges=yes\n\
             PrivateTmp=yes\n\
             ProtectSystem=strict\n\
             ProtectHome=read-only\n\
             ReadWritePaths={rw_paths}\n"
        ),
        ServiceScope::User => "NoNewPrivileges=yes\n".to_string(),
    };

    format!(
        "[Unit]\n\
         Description=Rigel Server\n\
         {after_line}\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         WorkingDirectory={wd}\n\
         ExecStart={exec}\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         {hardening}\
         \n\
         [Install]\n\
         WantedBy={wanted_by}\n"
    )
}

#[cfg(target_os = "linux")]
fn systemd_unit_path(scope: ServiceScope) -> Result<PathBuf, String> {
    match scope {
        ServiceScope::System => Ok(PathBuf::from(format!(
            "/etc/systemd/system/{SYSTEMD_UNIT_NAME}"
        ))),
        ServiceScope::User => {
            let base = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
                .ok_or_else(|| {
                    "Unable to determine user config directory (HOME / XDG_CONFIG_HOME not set)."
                        .to_string()
                })?;
            Ok(base.join("systemd/user").join(SYSTEMD_UNIT_NAME))
        }
    }
}

#[cfg(target_os = "linux")]
fn systemctl_bin() -> &'static str {
    if std::path::Path::new("/usr/bin/systemctl").exists() {
        "/usr/bin/systemctl"
    } else if std::path::Path::new("/bin/systemctl").exists() {
        "/bin/systemctl"
    } else {
        "systemctl"
    }
}

#[cfg(target_os = "linux")]
fn run_systemctl(scope: ServiceScope, args: &[&str]) -> Result<String, String> {
    let bin = systemctl_bin();
    match scope {
        ServiceScope::System => run_command(bin, args),
        ServiceScope::User => {
            let mut full_args = Vec::with_capacity(args.len() + 1);
            full_args.push("--user");
            full_args.extend_from_slice(args);
            run_command(bin, &full_args)
        }
    }
}

#[cfg(target_os = "linux")]
fn resolve_installed_systemd_scope(
    choice: ScopeChoice,
    verb: &str,
    allow_non_root_system_read: bool,
) -> Result<(ServiceScope, PathBuf), String> {
    let mut scope = resolve_unix_scope(choice);
    let mut unit_path = systemd_unit_path(scope)?;

    if !unit_path.exists() {
        if choice == ScopeChoice::Auto {
            let other = if scope == ServiceScope::System {
                ServiceScope::User
            } else {
                ServiceScope::System
            };
            if let Ok(other_path) = systemd_unit_path(other)
                && other_path.exists()
            {
                if other == ServiceScope::System && allow_non_root_system_read {
                    scope = other;
                    unit_path = other_path;
                } else {
                    let hint = if other == ServiceScope::System {
                        format!(
                            "A system-wide service exists. Re-run with: sudo rigel-server {verb} --system"
                        )
                    } else {
                        format!(
                            "A user-level service exists. Re-run with: rigel-server {verb} --user"
                        )
                    };
                    return Err(hint);
                }
            }
        }
        if !unit_path.exists() {
            return Err(format!(
                "No systemd startup unit found at {}.",
                unit_path.display()
            ));
        }
    }

    if scope == ServiceScope::System && !allow_non_root_system_read && !is_root() {
        return Err(format!(
            "Managing a system-wide systemd service requires root privileges. Re-run with sudo rigel-server {verb}."
        ));
    }

    Ok((scope, unit_path))
}

#[cfg(target_os = "linux")]
pub(super) fn install_systemd(
    choice: ScopeChoice,
    exe_str: &str,
    work_str: &str,
    start: bool,
    mut notes: Vec<String>,
) -> Result<StartupOutcome, String> {
    let scope = resolve_unix_scope(choice);
    if scope == ServiceScope::System && !is_root() {
        return Err(
            "Installing a system-wide systemd service requires root privileges. Re-run with sudo, or pass --user."
                .to_string(),
        );
    }

    let unit_path = systemd_unit_path(scope)?;
    if let Some(parent) = unit_path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "Failed to create systemd directory '{}': {err}",
                parent.display()
            )
        })?;
    }

    let unit_content = render_systemd_unit(scope, exe_str, work_str);
    fs::write(&unit_path, unit_content)
        .map_err(|err| format!("Failed to write '{}': {err}", unit_path.display()))?;

    run_systemctl(scope, &["daemon-reload"])?;
    let enable_args: &[&str] = if start {
        &["enable", "--now", SYSTEMD_UNIT_NAME]
    } else {
        &["enable", SYSTEMD_UNIT_NAME]
    };
    run_systemctl(scope, enable_args)?;

    if !start {
        notes.push(match scope {
            ServiceScope::System => {
                "Start it anytime with: sudo rigel-server service start (or sudo systemctl start rigel-server)".to_string()
            }
            ServiceScope::User => {
                "Start it anytime with: rigel-server service start (or systemctl --user start rigel-server)".to_string()
            }
        });
    }
    if scope == ServiceScope::User {
        notes.push(
            "Tip: to keep a user service running after logout, run: sudo loginctl enable-linger $USER"
                .to_string(),
        );
    }

    Ok(StartupOutcome {
        summary: format!(
            "Registered {} systemd startup unit at {}.",
            if scope == ServiceScope::System {
                "system"
            } else {
                "user"
            },
            unit_path.display()
        ),
        notes,
    })
}

#[cfg(target_os = "linux")]
pub(super) fn uninstall_systemd(choice: ScopeChoice) -> Result<StartupOutcome, String> {
    let (scope, unit_path) = resolve_installed_systemd_scope(choice, "service uninstall", false)?;

    let _ = run_systemctl(scope, &["disable", "--now", SYSTEMD_UNIT_NAME]);
    fs::remove_file(&unit_path)
        .map_err(|err| format!("Failed to remove '{}': {err}", unit_path.display()))?;
    run_systemctl(scope, &["daemon-reload"])?;

    Ok(StartupOutcome {
        summary: format!("Removed systemd startup unit {}.", unit_path.display()),
        notes: Vec::new(),
    })
}

#[cfg(target_os = "linux")]
pub(super) fn control_systemd(
    choice: ScopeChoice,
    action: ServiceAction,
) -> Result<StartupOutcome, String> {
    let is_status = action == ServiceAction::Status;
    let (scope, unit_path) =
        resolve_installed_systemd_scope(choice, action.cli_subcommand(), is_status)?;

    match action {
        ServiceAction::Start => {
            run_systemctl(scope, &["start", SYSTEMD_UNIT_NAME])?;
            Ok(StartupOutcome {
                summary: format!("Started systemd service '{SYSTEMD_UNIT_NAME}'."),
                notes: Vec::new(),
            })
        }
        ServiceAction::Stop => {
            run_systemctl(scope, &["stop", SYSTEMD_UNIT_NAME])?;
            Ok(StartupOutcome {
                summary: format!("Stopped systemd service '{SYSTEMD_UNIT_NAME}'."),
                notes: Vec::new(),
            })
        }
        ServiceAction::Restart => {
            run_systemctl(scope, &["restart", SYSTEMD_UNIT_NAME])?;
            Ok(StartupOutcome {
                summary: format!("Restarted systemd service '{SYSTEMD_UNIT_NAME}'."),
                notes: Vec::new(),
            })
        }
        ServiceAction::Status => {
            let args: &[&str] = match scope {
                ServiceScope::System => &["status", SYSTEMD_UNIT_NAME, "--no-pager"],
                ServiceScope::User => &["--user", "status", SYSTEMD_UNIT_NAME, "--no-pager"],
            };
            let bin = systemctl_bin();
            let output = exec_command_output(bin, args, &[])?;
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if !stdout.is_empty() {
                Ok(StartupOutcome {
                    summary: stdout,
                    notes: vec![format!("Unit file: {}", unit_path.display())],
                })
            } else if output.status.success() {
                Ok(StartupOutcome {
                    summary: format!("systemd service '{SYSTEMD_UNIT_NAME}' is active."),
                    notes: vec![format!("Unit file: {}", unit_path.display())],
                })
            } else if !stderr.is_empty() {
                Err(format_command_failure("systemctl", args, &output))
            } else {
                Ok(StartupOutcome {
                    summary: format!(
                        "systemd service '{SYSTEMD_UNIT_NAME}' is inactive (exit {}).",
                        output.status
                    ),
                    notes: vec![format!("Unit file: {}", unit_path.display())],
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_systemd_units_for_system_and_user_scopes() {
        let sys_unit = render_systemd_unit(
            ServiceScope::System,
            "/opt/rigel/my server/rigel-server",
            "/opt/rigel/100%data",
        );
        assert!(sys_unit.contains("WantedBy=multi-user.target"));
        assert!(sys_unit.contains("mysql.service"));
        assert!(sys_unit.contains("WorkingDirectory=/opt/rigel/100%%data\n"));
        assert!(sys_unit.contains(r#"ExecStart="/opt/rigel/my server/rigel-server""#));
        assert!(sys_unit.contains("NoNewPrivileges=yes"));
        assert!(sys_unit.contains("PrivateTmp=yes"));
        assert!(sys_unit.contains("ProtectSystem=strict"));
        assert!(sys_unit.contains(r#"ReadWritePaths="/opt/rigel/100%%data""#));

        let user_unit = render_systemd_unit(
            ServiceScope::User,
            "/home/alice/.local/bin/rigel-server",
            "/home/alice/rigel",
        );
        assert!(user_unit.contains("WantedBy=default.target"));
        assert!(user_unit.contains("NoNewPrivileges=yes"));
        assert!(!user_unit.contains("mysql.service"));
    }
}
