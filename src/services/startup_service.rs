use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
    target_os = "android"
))]
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeChoice {
    Auto,
    User,
    System,
}

impl ScopeChoice {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceScope {
    User,
    System,
}

#[derive(Debug, Clone)]
pub struct StartupOutcome {
    pub summary: String,
    pub notes: Vec<String>,
}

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
        install_systemd(scope, &exe_str, &work_str, start, notes)
    }
    #[cfg(target_os = "macos")]
    {
        install_launchd(scope, &exe_str, &work_str, start, notes)
    }
    #[cfg(target_os = "windows")]
    {
        install_windows(scope, &exe_str, &work_str, &work_dir, start, notes)
    }
    #[cfg(target_os = "android")]
    {
        install_termux(scope, &exe_str, &work_str, &work_dir, start, notes)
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

pub fn uninstall_startup(scope: ScopeChoice) -> Result<StartupOutcome, String> {
    #[cfg(target_os = "linux")]
    {
        uninstall_systemd(scope)
    }
    #[cfg(target_os = "macos")]
    {
        uninstall_launchd(scope)
    }
    #[cfg(target_os = "windows")]
    {
        uninstall_windows(scope)
    }
    #[cfg(target_os = "android")]
    {
        uninstall_termux(scope)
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

fn validate_clean_path(label: &str, path: &Path) -> Result<String, String> {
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
fn run_command(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program).args(args).output().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            format!("Required system tool '{program}' was not found on PATH.")
        } else {
            format!("Failed to execute '{program}': {err}")
        }
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(if detail.is_empty() {
            format!(
                "'{} {}' exited with status {}.",
                program,
                args.join(" "),
                output.status
            )
        } else {
            format!("'{} {}' failed: {detail}", program, args.join(" "))
        });
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .is_some_and(|s| s.trim() == "0")
}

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
fn render_systemd_unit(scope: ServiceScope, exe_path: &str, work_dir: &str) -> String {
    let (after_line, wanted_by) = match scope {
        ServiceScope::System => (
            "After=network-online.target mysql.service mariadb.service",
            "multi-user.target",
        ),
        ServiceScope::User => ("After=network-online.target", "default.target"),
    };
    let wd = quote_systemd_arg(work_dir, false);
    let exec = quote_systemd_arg(exe_path, true);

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
         \n\
         [Install]\n\
         WantedBy={wanted_by}\n"
    )
}

#[cfg(target_os = "linux")]
fn systemd_unit_path(scope: ServiceScope) -> Result<PathBuf, String> {
    match scope {
        ServiceScope::System => Ok(PathBuf::from("/etc/systemd/system/rigel-server.service")),
        ServiceScope::User => {
            let base = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
                .ok_or_else(|| {
                    "Unable to determine user config directory (HOME / XDG_CONFIG_HOME not set)."
                        .to_string()
                })?;
            Ok(base.join("systemd/user/rigel-server.service"))
        }
    }
}

#[cfg(target_os = "linux")]
fn resolve_unix_scope(choice: ScopeChoice) -> ServiceScope {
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

#[cfg(target_os = "linux")]
fn install_systemd(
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

    match scope {
        ServiceScope::System => {
            run_command("systemctl", &["daemon-reload"])?;
            let enable_args: &[&str] = if start {
                &["enable", "--now", "rigel-server.service"]
            } else {
                &["enable", "rigel-server.service"]
            };
            run_command("systemctl", enable_args)?;
            if !start {
                notes.push("Start it anytime with: sudo systemctl start rigel-server".to_string());
            }
        }
        ServiceScope::User => {
            run_command("systemctl", &["--user", "daemon-reload"])?;
            let enable_args: &[&str] = if start {
                &["--user", "enable", "--now", "rigel-server.service"]
            } else {
                &["--user", "enable", "rigel-server.service"]
            };
            run_command("systemctl", enable_args)?;
            if !start {
                notes
                    .push("Start it anytime with: systemctl --user start rigel-server".to_string());
            }
            notes.push(
                "Tip: to keep a user service running after logout, run: sudo loginctl enable-linger $USER"
                    .to_string(),
            );
        }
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
fn uninstall_systemd(choice: ScopeChoice) -> Result<StartupOutcome, String> {
    let scope = resolve_unix_scope(choice);
    let unit_path = systemd_unit_path(scope)?;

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
                let hint = if other == ServiceScope::System {
                    "A system-wide service exists. Re-run with: sudo rigel-server unstartup --system"
                } else {
                    "A user-level service exists. Re-run with: rigel-server unstartup --user"
                };
                return Err(hint.to_string());
            }
        }
        return Err(format!(
            "No systemd startup unit found at {}.",
            unit_path.display()
        ));
    }

    if scope == ServiceScope::System && !is_root() {
        return Err(
            "Removing a system-wide systemd service requires root privileges. Re-run with sudo."
                .to_string(),
        );
    }

    match scope {
        ServiceScope::System => {
            let _ = run_command("systemctl", &["disable", "--now", "rigel-server.service"]);
            fs::remove_file(&unit_path)
                .map_err(|err| format!("Failed to remove '{}': {err}", unit_path.display()))?;
            run_command("systemctl", &["daemon-reload"])?;
        }
        ServiceScope::User => {
            let _ = run_command(
                "systemctl",
                &["--user", "disable", "--now", "rigel-server.service"],
            );
            fs::remove_file(&unit_path)
                .map_err(|err| format!("Failed to remove '{}': {err}", unit_path.display()))?;
            run_command("systemctl", &["--user", "daemon-reload"])?;
        }
    }

    Ok(StartupOutcome {
        summary: format!("Removed systemd startup unit {}.", unit_path.display()),
        notes: Vec::new(),
    })
}

fn xml_escape(raw: &str) -> String {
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

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn render_launchd_plist(exe_path: &str, work_dir: &str, log_path: &str) -> String {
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
        ServiceScope::System => Ok(PathBuf::from(
            "/Library/LaunchDaemons/chat.rigel.server.plist",
        )),
        ServiceScope::User => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| "Unable to determine HOME directory.".to_string())?;
            Ok(home.join("Library/LaunchAgents/chat.rigel.server.plist"))
        }
    }
}

#[cfg(target_os = "macos")]
fn launchd_domain(scope: ServiceScope) -> Result<String, String> {
    match scope {
        ServiceScope::System => Ok("system".to_string()),
        ServiceScope::User => {
            let uid = run_command("id", &["-u"])?;
            Ok(format!("gui/{uid}"))
        }
    }
}

#[cfg(target_os = "macos")]
fn install_launchd(
    choice: ScopeChoice,
    exe_str: &str,
    work_str: &str,
    start: bool,
    mut notes: Vec<String>,
) -> Result<StartupOutcome, String> {
    let scope = match choice {
        ScopeChoice::User => ServiceScope::User,
        ScopeChoice::System => ServiceScope::System,
        ScopeChoice::Auto => {
            if is_root() {
                ServiceScope::System
            } else {
                ServiceScope::User
            }
        }
    };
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
        let target = format!("{domain}/chat.rigel.server");
        let _ = run_command("launchctl", &["bootout", &target]);
        run_command("launchctl", &["bootstrap", &domain, &plist_str])?;
    } else {
        notes.push(format!(
            "Start it anytime with: launchctl bootstrap {domain} {plist_str}"
        ));
    }

    Ok(StartupOutcome {
        summary: format!("Registered launchd plist at {}.", plist_path.display()),
        notes,
    })
}

#[cfg(target_os = "macos")]
fn uninstall_launchd(choice: ScopeChoice) -> Result<StartupOutcome, String> {
    let scope = match choice {
        ScopeChoice::User => ServiceScope::User,
        ScopeChoice::System => ServiceScope::System,
        ScopeChoice::Auto => {
            if is_root() {
                ServiceScope::System
            } else {
                ServiceScope::User
            }
        }
    };
    let plist_path = launchd_plist_path(scope)?;
    if !plist_path.exists() {
        return Err(format!(
            "No launchd plist found at {}.",
            plist_path.display()
        ));
    }
    if scope == ServiceScope::System && !is_root() {
        return Err(
            "Removing a system-wide LaunchDaemon requires root privileges. Re-run with sudo."
                .to_string(),
        );
    }

    if let Ok(domain) = launchd_domain(scope) {
        let target = format!("{domain}/chat.rigel.server");
        let _ = run_command("launchctl", &["bootout", &target]);
    }
    fs::remove_file(&plist_path)
        .map_err(|err| format!("Failed to remove '{}': {err}", plist_path.display()))?;

    Ok(StartupOutcome {
        summary: format!("Removed launchd plist {}.", plist_path.display()),
        notes: Vec::new(),
    })
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn render_windows_task_xml(scope: ServiceScope, exe_path: &str, work_dir: &str) -> String {
    let exe = xml_escape(exe_path);
    let wd = xml_escape(work_dir);

    let (trigger, principal) = match scope {
        ServiceScope::User => (
            "    <LogonTrigger>\n      <Enabled>true</Enabled>\n    </LogonTrigger>",
            "    <Principal id=\"Author\">\n      <LogonType>InteractiveToken</LogonType>\n      <RunLevel>LeastPrivilege</RunLevel>\n    </Principal>",
        ),
        ServiceScope::System => (
            "    <BootTrigger>\n      <Enabled>true</Enabled>\n    </BootTrigger>",
            "    <Principal id=\"Author\">\n      <UserId>S-1-5-18</UserId>\n      <RunLevel>HighestAvailable</RunLevel>\n    </Principal>",
        ),
    };

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
         <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
           <Triggers>\n\
         {trigger}\n\
           </Triggers>\n\
           <Principals>\n\
         {principal}\n\
           </Principals>\n\
           <Settings>\n\
             <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\n\
             <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\n\
             <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\n\
             <AllowHardTerminate>true</AllowHardTerminate>\n\
             <StartWhenAvailable>true</StartWhenAvailable>\n\
             <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\n\
             <RestartOnFailure>\n\
               <Interval>PT1M</Interval>\n\
               <Count>3</Count>\n\
             </RestartOnFailure>\n\
             <Enabled>true</Enabled>\n\
           </Settings>\n\
           <Actions Context=\"Author\">\n\
             <Exec>\n\
               <Command>{exe}</Command>\n\
               <WorkingDirectory>{wd}</WorkingDirectory>\n\
             </Exec>\n\
           </Actions>\n\
         </Task>\n"
    )
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn encode_utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.extend_from_slice(&[0xFF, 0xFE]);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

#[cfg(target_os = "windows")]
const WINDOWS_TASK_NAME: &str = "RigelServer";

#[cfg(target_os = "windows")]
fn install_windows(
    choice: ScopeChoice,
    exe_str: &str,
    work_str: &str,
    work_dir: &Path,
    start: bool,
    mut notes: Vec<String>,
) -> Result<StartupOutcome, String> {
    let scope = match choice {
        ScopeChoice::System => ServiceScope::System,
        ScopeChoice::User | ScopeChoice::Auto => ServiceScope::User,
    };
    let xml = render_windows_task_xml(scope, exe_str, work_str);
    let tmp_path = std::env::temp_dir().join(format!(
        "rigel-server-task-{}.xml",
        uuid::Uuid::new_v4().simple()
    ));
    let _ = work_dir;

    fs::write(&tmp_path, encode_utf16le_with_bom(&xml))
        .map_err(|err| format!("Failed to write temporary task XML: {err}"))?;

    let tmp_str = tmp_path.to_string_lossy().into_owned();
    let create_res = run_command(
        "schtasks",
        &["/Create", "/TN", WINDOWS_TASK_NAME, "/XML", &tmp_str, "/F"],
    );
    let _ = fs::remove_file(&tmp_path);
    create_res?;

    if start {
        run_command("schtasks", &["/Run", "/TN", WINDOWS_TASK_NAME])?;
    } else {
        notes.push(format!(
            "Start it anytime with: schtasks /Run /TN {WINDOWS_TASK_NAME}"
        ));
    }

    Ok(StartupOutcome {
        summary: format!(
            "Registered Windows scheduled task '{WINDOWS_TASK_NAME}' ({}).",
            if scope == ServiceScope::System {
                "boot / SYSTEM"
            } else {
                "user logon"
            }
        ),
        notes,
    })
}

#[cfg(target_os = "windows")]
fn uninstall_windows(_choice: ScopeChoice) -> Result<StartupOutcome, String> {
    run_command("schtasks", &["/Query", "/TN", WINDOWS_TASK_NAME]).map_err(|_| {
        format!("Windows scheduled task '{WINDOWS_TASK_NAME}' is not currently installed.")
    })?;

    let _ = run_command("schtasks", &["/End", "/TN", WINDOWS_TASK_NAME]);
    run_command("schtasks", &["/Delete", "/TN", WINDOWS_TASK_NAME, "/F"])?;

    Ok(StartupOutcome {
        summary: format!("Removed Windows scheduled task '{WINDOWS_TASK_NAME}'."),
        notes: Vec::new(),
    })
}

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
fn render_termux_boot_script(
    sh_path: &str,
    exe_path: &str,
    work_dir: &str,
    log_path: &str,
) -> String {
    let wd = shell_single_quote(work_dir);
    let exe = shell_single_quote(exe_path);
    let log = shell_single_quote(log_path);

    format!(
        "#!{sh_path}\n\
         if command -v termux-wake-lock >/dev/null 2>&1; then\n\
             termux-wake-lock\n\
         fi\n\
         cd {wd} || exit 1\n\
         nohup {exe} >> {log} 2>&1 </dev/null &\n"
    )
}

#[cfg(target_os = "android")]
fn termux_sh_path() -> String {
    let prefix = std::env::var("PREFIX")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .unwrap_or_else(|| "/data/data/com.termux/files/usr".to_string());
    format!("{prefix}/bin/sh")
}

#[cfg(target_os = "android")]
fn termux_boot_script_path() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "Unable to determine HOME directory on Termux.".to_string())?;
    Ok(home.join(".termux/boot/rigel-server.sh"))
}

#[cfg(target_os = "android")]
fn install_termux(
    choice: ScopeChoice,
    exe_str: &str,
    work_str: &str,
    work_dir: &Path,
    start: bool,
    mut notes: Vec<String>,
) -> Result<StartupOutcome, String> {
    if choice == ScopeChoice::System {
        return Err(
            "System-wide boot services are not supported on Android/Termux. Run without --system (or pass --user)."
                .to_string(),
        );
    }

    let script_path = termux_boot_script_path()?;
    if let Some(parent) = script_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create '{}': {err}", parent.display()))?;
    }

    let sh_path = termux_sh_path();
    let log_path = work_dir.join("rigel-server.log");
    let log_str = validate_clean_path("log path", &log_path)?;
    let script = render_termux_boot_script(&sh_path, exe_str, work_str, &log_str);

    fs::write(&script_path, script)
        .map_err(|err| format!("Failed to write '{}': {err}", script_path.display()))?;

    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).map_err(|err| {
            format!(
                "Failed to set executable permissions on '{}': {err}",
                script_path.display()
            )
        })?;
    }

    let script_str = script_path.to_string_lossy().into_owned();
    if start {
        run_command(&sh_path, &[&script_str])?;
    } else {
        notes.push(format!("Start it now with: sh {script_str}"));
    }
    notes.push(format!("Logs will be written to: {log_str}"));
    notes.push(
        "Requires the Termux:Boot app (open it once and disable Android battery optimization for Termux & Termux:Boot)."
            .to_string(),
    );

    Ok(StartupOutcome {
        summary: format!(
            "Registered Termux:Boot startup script at {}.",
            script_path.display()
        ),
        notes,
    })
}

#[cfg(target_os = "android")]
fn uninstall_termux(choice: ScopeChoice) -> Result<StartupOutcome, String> {
    if choice == ScopeChoice::System {
        return Err(
            "System-wide boot services are not supported on Android/Termux. Run without --system."
                .to_string(),
        );
    }

    let script_path = termux_boot_script_path()?;
    if !script_path.exists() {
        return Err(format!(
            "No Termux:Boot startup script found at {}.",
            script_path.display()
        ));
    }

    fs::remove_file(&script_path)
        .map_err(|err| format!("Failed to remove '{}': {err}", script_path.display()))?;

    Ok(StartupOutcome {
        summary: format!(
            "Removed Termux:Boot startup script {}.",
            script_path.display()
        ),
        notes: vec![
            "If rigel-server is still running in the background, stop it with: pkill -x rigel-server"
                .to_string(),
        ],
    })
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
        assert!(sys_unit.contains(r#"WorkingDirectory="/opt/rigel/100%%data""#));
        assert!(sys_unit.contains(r#"ExecStart="/opt/rigel/my server/rigel-server""#));

        let user_unit = render_systemd_unit(
            ServiceScope::User,
            "/home/alice/.local/bin/rigel-server",
            "/home/alice/rigel",
        );
        assert!(user_unit.contains("WantedBy=default.target"));
        assert!(!user_unit.contains("mysql.service"));
    }

    #[test]
    fn renders_launchd_and_windows_xml_with_proper_escaping() {
        let plist = render_launchd_plist(
            "/opt/R&D/rigel-server",
            "/opt/R&D/data",
            "/opt/R&D/data/rigel-server.log",
        );
        assert!(plist.contains("<string>/opt/R&amp;D/rigel-server</string>"));
        assert!(plist.contains("<key>SuccessfulExit</key>"));

        let win_user = render_windows_task_xml(
            ServiceScope::User,
            r"C:\Program Files\Rigel & Co\rigel-server.exe",
            r"C:\Program Files\Rigel & Co",
        );
        assert!(win_user.contains("<LogonTrigger>"));
        assert!(win_user.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(win_user.contains("Rigel &amp; Co"));

        let win_sys = render_windows_task_xml(
            ServiceScope::System,
            r"C:\rigel\rigel-server.exe",
            r"C:\rigel",
        );
        assert!(win_sys.contains("<BootTrigger>"));
        assert!(win_sys.contains("S-1-5-18"));

        let bom = encode_utf16le_with_bom("A");
        assert_eq!(bom, vec![0xFF, 0xFE, b'A', 0x00]);
    }

    #[test]
    fn renders_termux_boot_script_with_safe_shell_quoting() {
        let script = render_termux_boot_script(
            "/data/data/com.termux/files/usr/bin/sh",
            "/data/data/com.termux/files/home/o'brien/rigel-server",
            "/data/data/com.termux/files/home/o'brien",
            "/data/data/com.termux/files/home/o'brien/rigel-server.log",
        );
        assert!(script.starts_with("#!/data/data/com.termux/files/usr/bin/sh\n"));
        assert!(script.contains("termux-wake-lock"));
        assert!(script.contains("'\\''"));
        assert!(script.contains("nohup "));
    }

    #[test]
    fn rejects_control_characters_in_paths() {
        assert!(validate_clean_path("dir", Path::new("/opt/rigel\nbad")).is_err());
        assert!(validate_clean_path("dir", Path::new("/opt/rigel")).is_ok());
    }
}
