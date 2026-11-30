mod launchd;
mod systemd;
mod termux;
mod windows;

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
    target_os = "android"
))]
use std::process::{Command, Output};

/// Scope preference selected via CLI flags (`--user`, `--system`, or auto-detect).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeChoice {
    Auto,
    User,
    System,
}

impl ScopeChoice {
    /// Converts `--user` / `--system` CLI flags into a [`ScopeChoice`].
    pub fn from_flags(user: bool, system: bool) -> Self {
        if user {
            Self::User
        } else if system {
            Self::System
        } else {
            Self::Auto
        }
    }
}

/// Concrete service installation scope resolved for the current platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceScope {
    User,
    System,
}

/// Lifecycle control action for an already-registered service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
    Status,
}

impl ServiceAction {
    /// Human-readable verb used in CLI error messages.
    pub fn verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Status => "query status for",
        }
    }

    /// CLI subcommand path used in follow-up instructions.
    #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
    pub fn cli_subcommand(self) -> &'static str {
        match self {
            Self::Start => "service start",
            Self::Stop => "service stop",
            Self::Restart => "service restart",
            Self::Status => "service status",
        }
    }
}

/// User-facing summary and follow-up instructions returned by service operations.
#[derive(Debug, Clone)]
pub struct StartupOutcome {
    pub summary: String,
    pub notes: Vec<String>,
}

/// Registers Rigel Server as an OS startup service and optionally starts it immediately.
pub fn install_startup(
    scope: ScopeChoice,
    dir: Option<PathBuf>,
    start: bool,
) -> Result<StartupOutcome, String> {
    let raw_exe = std::env::current_exe()
        .map_err(|err| format!("Failed to resolve current executable path: {err}"))?;
    let exe_path = clean_display_path(fs::canonicalize(&raw_exe).unwrap_or(raw_exe));
    let exe_str = validate_clean_path("executable path", &exe_path)?;

    let raw_dir = match dir {
        Some(d) => d,
        None => std::env::current_dir()
            .map_err(|err| format!("Failed to resolve current working directory: {err}"))?,
    };
    let work_dir = clean_display_path(
        fs::canonicalize(&raw_dir)
            .map_err(|err| format!("Invalid working directory '{}': {err}", raw_dir.display()))?,
    );
    if !work_dir.is_dir() {
        return Err(format!(
            "Working directory '{}' is not a directory.",
            work_dir.display()
        ));
    }
    let work_str = validate_clean_path("working directory", &work_dir)?;

    let mut notes = Vec::new();
    if !work_dir.join(".env").exists() {
        notes.push(format!(
            "Warning: no .env file found in '{}'. Make sure required environment variables are configured there before starting.",
            work_dir.display()
        ));
    }

    #[cfg(target_os = "linux")]
    {
        systemd::install_systemd(scope, &exe_str, &work_str, start, notes)
    }
    #[cfg(target_os = "macos")]
    {
        launchd::install_launchd(scope, &exe_str, &work_str, start, notes)
    }
    #[cfg(target_os = "windows")]
    {
        windows::install_windows(scope, &exe_str, &work_str, start, notes)
    }
    #[cfg(target_os = "android")]
    {
        termux::install_termux(scope, &exe_str, &work_str, start, notes)
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows",
        target_os = "android"
    )))]
    {
        let _ = (scope, exe_str, work_str, work_dir, start, notes);
        Err(
            "Automatic startup configuration is not supported on this operating system."
                .to_string(),
        )
    }
}

/// Removes the registered OS startup service configuration for Rigel Server.
pub fn uninstall_startup(scope: ScopeChoice) -> Result<StartupOutcome, String> {
    #[cfg(target_os = "linux")]
    {
        systemd::uninstall_systemd(scope)
    }
    #[cfg(target_os = "macos")]
    {
        launchd::uninstall_launchd(scope)
    }
    #[cfg(target_os = "windows")]
    {
        windows::uninstall_windows(scope)
    }
    #[cfg(target_os = "android")]
    {
        termux::uninstall_termux(scope)
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows",
        target_os = "android"
    )))]
    {
        let _ = scope;
        Err(
            "Automatic startup configuration is not supported on this operating system."
                .to_string(),
        )
    }
}

/// Executes a service lifecycle control action (`start`, `stop`, `restart`, `status`).
pub fn control_service(
    scope: ScopeChoice,
    action: ServiceAction,
) -> Result<StartupOutcome, String> {
    #[cfg(target_os = "linux")]
    {
        systemd::control_systemd(scope, action)
    }
    #[cfg(target_os = "macos")]
    {
        launchd::control_launchd(scope, action)
    }
    #[cfg(target_os = "windows")]
    {
        windows::control_windows(scope, action)
    }
    #[cfg(target_os = "android")]
    {
        termux::control_termux(scope, action)
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows",
        target_os = "android"
    )))]
    {
        let _ = (scope, action);
        Err("Service control is not supported on this operating system.".to_string())
    }
}

fn clean_display_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str()
            && let Some(stripped) = s.strip_prefix(r"\\?\")
        {
            return PathBuf::from(stripped);
        }
    }
    path
}

pub(super) fn validate_clean_path(label: &str, path: &Path) -> Result<String, String> {
    let text = path
        .to_str()
        .ok_or_else(|| format!("The {label} contains non-UTF-8 characters."))?;
    if text.chars().any(char::is_control) {
        return Err(format!(
            "The {label} contains unsupported control characters."
        ));
    }
    Ok(text.to_string())
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
    target_os = "android"
))]
pub(super) fn exec_command_output(
    program: &str,
    args: &[&str],
    extra_envs: &[(&str, &str)],
) -> Result<Output, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    for (key, value) in extra_envs {
        cmd.env(key, value);
    }
    cmd.output().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            format!("Required system tool '{program}' was not found on PATH.")
        } else {
            format!("Failed to execute '{program}': {err}")
        }
    })
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
    target_os = "android"
))]
pub(super) fn format_command_failure(program: &str, args: &[&str], output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() { stderr } else { stdout };
    if detail.is_empty() {
        format!(
            "'{} {}' exited with status {}.",
            program,
            args.join(" "),
            output.status
        )
    } else {
        format!("'{} {}' failed: {detail}", program, args.join(" "))
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
    target_os = "android"
))]
pub(super) fn run_command_with_env(
    program: &str,
    args: &[&str],
    extra_envs: &[(&str, &str)],
) -> Result<String, String> {
    let output = exec_command_output(program, args, extra_envs)?;
    if !output.status.success() {
        return Err(format_command_failure(program, args, &output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
    target_os = "android"
))]
pub(super) fn run_command(program: &str, args: &[&str]) -> Result<String, String> {
    run_command_with_env(program, args, &[])
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .is_some_and(|s| s.trim() == "0")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn resolve_unix_scope(choice: ScopeChoice) -> ServiceScope {
    match choice {
        ScopeChoice::User => ServiceScope::User,
        ScopeChoice::System => ServiceScope::System,
        ScopeChoice::Auto => {
            if is_root() {
                ServiceScope::System
            } else {
                ServiceScope::User
            }
        }
    }
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(super) fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_control_characters_in_paths() {
        assert!(validate_clean_path("dir", Path::new("/opt/rigel\nbad")).is_err());
        assert!(validate_clean_path("dir", Path::new("/opt/rigel")).is_ok());
    }

    #[test]
    fn maps_cli_scope_flags() {
        assert_eq!(ScopeChoice::from_flags(false, false), ScopeChoice::Auto);
        assert_eq!(ScopeChoice::from_flags(true, false), ScopeChoice::User);
        assert_eq!(ScopeChoice::from_flags(false, true), ScopeChoice::System);
    }
}
