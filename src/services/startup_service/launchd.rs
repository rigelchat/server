#[cfg(target_os = "macos")]
use std::fs;
#[cfg(target_os = "macos")]
use std::path::{Path, PathBuf};

use super::xml_escape;
#[cfg(target_os = "macos")]
use super::{
    ScopeChoice, ServiceAction, ServiceScope, StartupOutcome, exec_command_output, is_root,
    resolve_unix_scope, run_command, validate_clean_path,
};

#[cfg(target_os = "macos")]
const LAUNCHD_LABEL: &str = "chat.rigel.server";

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn render_launchd_plist(exe_path: &str, work_dir: &str, log_path: &str) -> String {
    let exe = xml_escape(exe_path);
    let wd = xml_escape(work_dir);
    let log = xml_escape(log_path);

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
             <key>Label</key>\n\
             <string>chat.rigel.server</string>\n\
             <key>ProgramArguments</key>\n\
             <array>\n\
                 <string>{exe}</string>\n\
             </array>\n\
             <key>WorkingDirectory</key>\n\
             <string>{wd}</string>\n\
             <key>RunAtLoad</key>\n\
             <true/>\n\
             <key>KeepAlive</key>\n\
             <dict>\n\
                 <key>SuccessfulExit</key>\n\
                 <false/>\n\
             </dict>\n\
             <key>StandardOutPath</key>\n\
             <string>{log}</string>\n\
             <key>StandardErrorPath</key>\n\
             <string>{log}</string>\n\
         </dict>\n\
         </plist>\n"
    )
}

#[cfg(target_os = "macos")]
fn launchd_plist_path(scope: ServiceScope) -> Result<PathBuf, String> {
    match scope {
        ServiceScope::System => Ok(PathBuf::from(format!(
            "/Library/LaunchDaemons/{LAUNCHD_LABEL}.plist"
        ))),
        ServiceScope::User => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| "Unable to determine HOME directory.".to_string())?;
            Ok(home.join(format!("Library/LaunchAgents/{LAUNCHD_LABEL}.plist")))
        }
    }
}

#[cfg(target_os = "macos")]
const LAUNCHCTL_BIN: &str = "/bin/launchctl";

#[cfg(target_os = "macos")]
fn launchd_domain(scope: ServiceScope) -> Result<String, String> {
    match scope {
        ServiceScope::System => Ok("system".to_string()),
        ServiceScope::User => {
            let uid = run_command("/usr/bin/id", &["-u"])?;
            Ok(format!("gui/{uid}"))
        }
    }
}

#[cfg(target_os = "macos")]
fn resolve_installed_launchd_scope(
    choice: ScopeChoice,
    verb: &str,
    allow_non_root_system_read: bool,
) -> Result<(ServiceScope, PathBuf), String> {
    let mut scope = resolve_unix_scope(choice);
    let mut plist_path = launchd_plist_path(scope)?;

    if !plist_path.exists() {
        if choice == ScopeChoice::Auto {
            let other = if scope == ServiceScope::System {
                ServiceScope::User
            } else {
                ServiceScope::System
            };
            if let Ok(other_path) = launchd_plist_path(other)
                && other_path.exists()
            {
                if other == ServiceScope::System && allow_non_root_system_read {
                    scope = other;
                    plist_path = other_path;
                } else {
                    let hint = if other == ServiceScope::System {
                        format!(
                            "A system-wide LaunchDaemon exists. Re-run with: sudo rigel-server {verb} --system"
                        )
                    } else {
                        format!(
                            "A user-level LaunchAgent exists. Re-run with: rigel-server {verb} --user"
                        )
                    };
                    return Err(hint);
                }
            }
        }
        if !plist_path.exists() {
            return Err(format!(
                "No launchd plist found at {}.",
                plist_path.display()
            ));
        }
    }

    if scope == ServiceScope::System && !allow_non_root_system_read && !is_root() {
        return Err(format!(
            "Managing a system-wide LaunchDaemon requires root privileges. Re-run with sudo rigel-server {verb}."
        ));
    }

    Ok((scope, plist_path))
}

#[cfg(target_os = "macos")]
pub(super) fn install_launchd(
    choice: ScopeChoice,
    exe_str: &str,
    work_str: &str,
    start: bool,
    mut notes: Vec<String>,
) -> Result<StartupOutcome, String> {
    let scope = resolve_unix_scope(choice);
    if scope == ServiceScope::System && !is_root() {
        return Err(
            "Installing a system-wide LaunchDaemon requires root privileges. Re-run with sudo, or pass --user."
                .to_string(),
        );
    }

    let plist_path = launchd_plist_path(scope)?;
    if let Some(parent) = plist_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create '{}': {err}", parent.display()))?;
    }

    let log_path = Path::new(work_str).join("rigel-server.log");
    let log_str = validate_clean_path("log path", &log_path)?;
    let plist_xml = render_launchd_plist(exe_str, work_str, &log_str);
    fs::write(&plist_path, plist_xml)
        .map_err(|err| format!("Failed to write '{}': {err}", plist_path.display()))?;

    let plist_str = plist_path.to_string_lossy().into_owned();
    let domain = launchd_domain(scope)?;
    if start {
        let target = format!("{domain}/{LAUNCHD_LABEL}");
        let _ = run_command(LAUNCHCTL_BIN, &["bootout", &target]);
        run_command(LAUNCHCTL_BIN, &["bootstrap", &domain, &plist_str])?;
    } else {
        notes.push(format!(
            "Start it anytime with: rigel-server service start (or: launchctl bootstrap {domain} {plist_str})"
        ));
    }
    notes.push(format!("Logs will be written to: {log_str}"));

    Ok(StartupOutcome {
        summary: format!("Registered launchd plist at {}.", plist_path.display()),
        notes,
    })
}

#[cfg(target_os = "macos")]
pub(super) fn uninstall_launchd(choice: ScopeChoice) -> Result<StartupOutcome, String> {
    let (scope, plist_path) = resolve_installed_launchd_scope(choice, "service uninstall", false)?;

    if let Ok(domain) = launchd_domain(scope) {
        let target = format!("{domain}/{LAUNCHD_LABEL}");
        let _ = run_command(LAUNCHCTL_BIN, &["bootout", &target]);
    }
    fs::remove_file(&plist_path)
        .map_err(|err| format!("Failed to remove '{}': {err}", plist_path.display()))?;

    Ok(StartupOutcome {
        summary: format!("Removed launchd plist {}.", plist_path.display()),
        notes: Vec::new(),
    })
}

#[cfg(target_os = "macos")]
pub(super) fn control_launchd(
    choice: ScopeChoice,
    action: ServiceAction,
) -> Result<StartupOutcome, String> {
    let is_status = action == ServiceAction::Status;
    let (scope, plist_path) =
        resolve_installed_launchd_scope(choice, action.cli_subcommand(), is_status)?;
    let plist_str = plist_path.to_string_lossy().into_owned();
    let domain = launchd_domain(scope)?;
    let target = format!("{domain}/{LAUNCHD_LABEL}");
    let is_loaded = exec_command_output(LAUNCHCTL_BIN, &["print", &target], &[])?
        .status
        .success();

    match action {
        ServiceAction::Start => {
            if is_loaded {
                run_command(LAUNCHCTL_BIN, &["kickstart", &target])?;
            } else {
                run_command(LAUNCHCTL_BIN, &["bootstrap", &domain, &plist_str])?;
            }
            Ok(StartupOutcome {
                summary: format!("Started macOS launchd service '{LAUNCHD_LABEL}'."),
                notes: Vec::new(),
            })
        }
        ServiceAction::Stop => {
            if is_loaded {
                run_command(LAUNCHCTL_BIN, &["bootout", &target])?;
                Ok(StartupOutcome {
                    summary: format!("Stopped macOS launchd service '{LAUNCHD_LABEL}'."),
                    notes: Vec::new(),
                })
            } else {
                Ok(StartupOutcome {
                    summary: format!("macOS launchd service '{LAUNCHD_LABEL}' is already stopped."),
                    notes: Vec::new(),
                })
            }
        }
        ServiceAction::Restart => {
            if is_loaded {
                run_command(LAUNCHCTL_BIN, &["kickstart", "-k", &target])?;
            } else {
                run_command(LAUNCHCTL_BIN, &["bootstrap", &domain, &plist_str])?;
            }
            Ok(StartupOutcome {
                summary: format!("Restarted macOS launchd service '{LAUNCHD_LABEL}'."),
                notes: Vec::new(),
            })
        }
        ServiceAction::Status => {
            let output = exec_command_output(LAUNCHCTL_BIN, &["print", &target], &[])?;
            if !output.status.success() {
                return Ok(StartupOutcome {
                    summary: format!(
                        "macOS launchd service '{LAUNCHD_LABEL}' is stopped (not loaded)."
                    ),
                    notes: vec![format!("Plist: {}", plist_path.display())],
                });
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            let mut details = Vec::new();
            for line in stdout.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("state = ")
                    || trimmed.starts_with("pid = ")
                    || trimmed.starts_with("last exit code = ")
                {
                    details.push(trimmed.to_string());
                }
            }
            let summary = if details.is_empty() {
                format!("macOS launchd service '{LAUNCHD_LABEL}' is loaded.")
            } else {
                format!(
                    "macOS launchd service '{LAUNCHD_LABEL}' ({})",
                    details.join(", ")
                )
            };
            Ok(StartupOutcome {
                summary,
                notes: vec![format!("Plist: {}", plist_path.display())],
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_launchd_plist_with_xml_escaping() {
        let plist = render_launchd_plist(
            "/opt/R&D/rigel-server",
            "/opt/R&D/data",
            "/opt/R&D/data/rigel-server.log",
        );
        assert!(plist.contains("<string>/opt/R&amp;D/rigel-server</string>"));
        assert!(plist.contains("<key>SuccessfulExit</key>"));
    }
}
