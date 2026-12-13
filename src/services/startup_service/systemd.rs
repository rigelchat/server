#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
use std::fs;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
use std::path::{Component, Path, PathBuf};

#[cfg(not(target_os = "linux"))]
use super::ServiceScope;
use super::validate_clean_path;
#[cfg(target_os = "linux")]
use super::{
    ScopeChoice, ServiceAction, ServiceScope, StartupOutcome, exec_command_output,
    format_command_failure, is_root, resolve_unix_scope, run_command,
};

#[cfg(target_os = "linux")]
const SYSTEMD_UNIT_NAME: &str = "rigel-server.service";
#[cfg(target_os = "linux")]
const SYSTEMD_MEDIA_DROPIN_NAME: &str = "media-dir.conf";

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Default, PartialEq, Eq)]
struct SystemdServiceConfig {
    working_directory: Option<String>,
    protect_system: Option<String>,
    protect_home: Option<String>,
    read_write_paths: Vec<String>,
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
fn unescape_systemd_percent(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%' && chars.peek() == Some(&'%') {
            chars.next();
            out.push('%');
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_systemd_single_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let body = trimmed.strip_prefix('-').unwrap_or(trimmed).trim_start();
    let unescaped = if body.starts_with('"') && body.ends_with('"') && body.len() >= 2 {
        return parse_systemd_arg_list(body).into_iter().next();
    } else {
        unescape_systemd_percent(body)
    };
    (!unescaped.is_empty()).then_some(unescaped)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_systemd_arg_list(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut chars = raw.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_whitespace() {
            chars.next();
            continue;
        }
        let mut token = String::new();
        let mut in_quotes = false;
        while let Some(&c) = chars.peek() {
            if !in_quotes && c.is_ascii_whitespace() {
                break;
            }
            chars.next();
            match c {
                '"' => in_quotes = !in_quotes,
                '\\' if in_quotes => {
                    if let Some(next) = chars.next() {
                        token.push(next);
                    }
                }
                '%' if chars.peek() == Some(&'%') => {
                    chars.next();
                    token.push('%');
                }
                _ => token.push(c),
            }
        }
        if !token.is_empty() {
            args.push(token);
        }
    }
    args
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn join_systemd_logical_lines(content: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut continuing = false;

    for raw_line in content.lines() {
        let without_cr = raw_line.trim_end_matches('\r');
        let trimmed = without_cr.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }

        let backslash_tail = without_cr.chars().rev().take_while(|&c| c == '\\').count();
        let has_continuation = backslash_tail % 2 == 1;
        let piece = if has_continuation {
            &without_cr[..without_cr.len() - 1]
        } else {
            without_cr
        };

        if continuing {
            current.push(' ');
            current.push_str(piece.trim_start());
        } else {
            current.push_str(piece.trim());
        }

        if has_continuation {
            continuing = true;
        } else {
            lines.push(std::mem::take(&mut current));
            continuing = false;
        }
    }

    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_systemd_service_config(contents: &[&str]) -> SystemdServiceConfig {
    let mut cfg = SystemdServiceConfig::default();

    for content in contents {
        let mut in_service_section = false;
        for line in join_systemd_logical_lines(content) {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                in_service_section = trimmed == "[Service]";
                continue;
            }
            if !in_service_section {
                continue;
            }
            let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
                continue;
            };
            let key = raw_key.trim();
            let val = raw_val.trim();
            match key {
                "WorkingDirectory" => {
                    cfg.working_directory = parse_systemd_single_path(val);
                }
                "ProtectSystem" => {
                    cfg.protect_system = (!val.is_empty()).then(|| val.to_ascii_lowercase());
                }
                "ProtectHome" => {
                    cfg.protect_home = (!val.is_empty()).then(|| val.to_ascii_lowercase());
                }
                "ReadWritePaths" => {
                    if val.is_empty() {
                        cfg.read_write_paths.clear();
                    } else {
                        for tok in parse_systemd_arg_list(val) {
                            let path = tok.strip_prefix('-').unwrap_or(&tok);
                            let path = path.strip_prefix('+').unwrap_or(path);
                            if !path.is_empty() {
                                cfg.read_write_paths.push(path.to_string());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    cfg
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn resolve_path_with_symlinks(path: &Path) -> PathBuf {
    let mut current = normalize_lexical(path);
    for _ in 0..16 {
        let mut suffix = Vec::new();
        let mut probe = Some(current.as_path());
        let mut redirected: Option<PathBuf> = None;

        while let Some(p) = probe {
            match fs::symlink_metadata(p) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    if let Ok(target) = fs::read_link(p) {
                        let mut next = if target.is_absolute() {
                            target
                        } else {
                            p.parent().unwrap_or_else(|| Path::new("")).join(target)
                        };
                        for seg in suffix.into_iter().rev() {
                            next.push(seg);
                        }
                        redirected = Some(normalize_lexical(&next));
                    }
                    break;
                }
                Ok(_) => {
                    if let Ok(canon) = fs::canonicalize(p) {
                        let mut resolved = canon;
                        for seg in suffix.into_iter().rev() {
                            resolved.push(seg);
                        }
                        return resolved;
                    }
                    break;
                }
                Err(_) => {
                    if let Some(name) = p.file_name() {
                        suffix.push(name.to_os_string());
                    }
                    probe = p.parent();
                }
            }
        }

        match redirected {
            Some(next) => current = next,
            None => return current,
        }
    }
    current
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn read_media_dir_from_dotenv(work_dir: &Path) -> Option<String> {
    let env_path = work_dir.join(".env");
    let iter = dotenvy::from_path_iter(&env_path).ok()?;
    for item in iter {
        match item {
            Ok((key, val)) => {
                if key == "MEDIA_DIR" {
                    let trimmed = val.trim();
                    return (!trimmed.is_empty()).then(|| trimmed.to_string());
                }
            }
            Err(_) => break,
        }
    }
    None
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn resolve_extra_media_rw_path(
    work_dir: &Path,
    covered_roots: &[PathBuf],
) -> Result<Option<PathBuf>, String> {
    let raw_media =
        read_media_dir_from_dotenv(work_dir).unwrap_or_else(|| "static/media".to_string());
    let _ = validate_clean_path("MEDIA_DIR", Path::new(&raw_media))?;

    let candidate = Path::new(&raw_media);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        work_dir.join(candidate)
    };
    let resolved = resolve_path_with_symlinks(&joined);
    let _ = validate_clean_path("MEDIA_DIR", &resolved)?;

    if covered_roots.iter().any(|root| resolved.starts_with(root)) {
        Ok(None)
    } else {
        Ok(Some(resolved))
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn unit_restricts_path(cfg: &SystemdServiceConfig, target: &Path) -> bool {
    let protect_sys = cfg.protect_system.as_deref().unwrap_or("no");
    let protect_home = cfg.protect_home.as_deref().unwrap_or("no");

    let sys_restricted = match protect_sys {
        "strict" => true,
        "full" => {
            target.starts_with("/usr")
                || target.starts_with("/boot")
                || target.starts_with("/efi")
                || target.starts_with("/etc")
        }
        "yes" | "true" | "1" => {
            target.starts_with("/usr") || target.starts_with("/boot") || target.starts_with("/efi")
        }
        _ => false,
    };
    let home_restricted = !matches!(protect_home, "no" | "false" | "0" | "off")
        && (target.starts_with("/home")
            || target.starts_with("/root")
            || target.starts_with("/run/user"));

    sys_restricted || home_restricted
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn render_media_dropin(media_path: &str) -> String {
    let rw_path = quote_systemd_arg(media_path, false);
    format!(
        "# Managed automatically by rigel-server for MEDIA_DIR configured in .env\n\
         [Service]\n\
         ReadWritePaths={rw_path}\n"
    )
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn render_systemd_unit(
    scope: ServiceScope,
    exe_path: &str,
    work_dir: &str,
    extra_rw_paths: &[&str],
) -> String {
    let (after_line, wanted_by) = match scope {
        ServiceScope::System => (
            "After=network-online.target mysql.service mariadb.service",
            "multi-user.target",
        ),
        ServiceScope::User => ("After=network-online.target", "default.target"),
    };
    let wd = work_dir.replace('%', "%%");
    let mut rw_list = Vec::with_capacity(1 + extra_rw_paths.len());
    rw_list.push(quote_systemd_arg(work_dir, false));
    for extra in extra_rw_paths {
        if *extra != work_dir {
            let quoted = quote_systemd_arg(extra, false);
            if !rw_list.contains(&quoted) {
                rw_list.push(quoted);
            }
        }
    }
    let rw_paths = rw_list.join(" ");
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
fn systemd_media_dropin_paths(unit_path: &Path) -> Option<(PathBuf, PathBuf)> {
    let dir = unit_path.parent()?.join(format!("{SYSTEMD_UNIT_NAME}.d"));
    let file = dir.join(SYSTEMD_MEDIA_DROPIN_NAME);
    Some((dir, file))
}

#[cfg(target_os = "linux")]
fn ensure_media_dir_exists(path: &Path) -> Result<(), String> {
    if !path.exists() {
        fs::create_dir_all(path).map_err(|err| {
            format!(
                "Failed to create configured MEDIA_DIR '{}': {err}",
                path.display()
            )
        })?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn remove_media_dropin_if_exists(unit_path: &Path) -> Result<bool, String> {
    let Some((dropin_dir, dropin_path)) = systemd_media_dropin_paths(unit_path) else {
        return Ok(false);
    };
    if !dropin_path.exists() {
        return Ok(false);
    }
    fs::remove_file(&dropin_path)
        .map_err(|err| format!("Failed to remove '{}': {err}", dropin_path.display()))?;
    let _ = fs::remove_dir(&dropin_dir);
    Ok(true)
}

#[cfg(target_os = "linux")]
fn collect_unit_and_other_dropins(unit_path: &Path) -> Result<Vec<String>, String> {
    let unit_content = fs::read_to_string(unit_path)
        .map_err(|err| format!("Failed to read '{}': {err}", unit_path.display()))?;
    let mut contents = vec![unit_content];

    if let Some((dropin_dir, _)) = systemd_media_dropin_paths(unit_path)
        && dropin_dir.is_dir()
        && let Ok(entries) = fs::read_dir(&dropin_dir)
    {
        let mut dropin_files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension().and_then(|e| e.to_str()) == Some("conf")
                    && p.file_name().and_then(|n| n.to_str()) != Some(SYSTEMD_MEDIA_DROPIN_NAME)
            })
            .collect();
        dropin_files.sort();
        for path in dropin_files {
            if let Ok(text) = fs::read_to_string(&path) {
                contents.push(text);
            }
        }
    }

    Ok(contents)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn compute_desired_media_dropin(contents: &[&str]) -> Result<Option<(PathBuf, String)>, String> {
    let cfg = parse_systemd_service_config(contents);
    let Some(wd) = cfg.working_directory.as_deref() else {
        return Ok(None);
    };
    let work_dir = Path::new(wd);
    let covered_roots: Vec<PathBuf> = cfg
        .read_write_paths
        .iter()
        .map(|p| resolve_path_with_symlinks(Path::new(p)))
        .collect();

    let Some(media_path) = resolve_extra_media_rw_path(work_dir, &covered_roots)? else {
        return Ok(None);
    };
    if !unit_restricts_path(&cfg, &media_path) {
        return Ok(None);
    }

    let media_str = validate_clean_path("MEDIA_DIR", &media_path)?;
    let dropin = render_media_dropin(&media_str);
    Ok(Some((media_path, dropin)))
}

#[cfg(target_os = "linux")]
fn sync_systemd_media_override(unit_path: &Path) -> Result<Option<String>, String> {
    let contents = collect_unit_and_other_dropins(unit_path)?;
    let refs: Vec<&str> = contents.iter().map(String::as_str).collect();
    let needed_media = compute_desired_media_dropin(&refs)?;

    if let Some((media_path, desired)) = needed_media {
        ensure_media_dir_exists(&media_path)?;
        let Some((dropin_dir, dropin_path)) = systemd_media_dropin_paths(unit_path) else {
            return Ok(None);
        };
        let already_matches = fs::read_to_string(&dropin_path).is_ok_and(|cur| cur == desired);
        if already_matches {
            return Ok(None);
        }

        fs::create_dir_all(&dropin_dir).map_err(|err| {
            format!(
                "Failed to create systemd drop-in directory '{}': {err}",
                dropin_dir.display()
            )
        })?;
        fs::write(&dropin_path, desired)
            .map_err(|err| format!("Failed to write '{}': {err}", dropin_path.display()))?;
        run_systemctl(ServiceScope::System, &["daemon-reload"])?;

        Ok(Some(format!(
            "Configured systemd ReadWritePaths drop-in ({}) for MEDIA_DIR: {}",
            dropin_path.display(),
            media_path.display()
        )))
    } else if remove_media_dropin_if_exists(unit_path)? {
        run_systemctl(ServiceScope::System, &["daemon-reload"])?;
        Ok(Some(
            "Removed obsolete systemd MEDIA_DIR ReadWritePaths drop-in.".to_string(),
        ))
    } else {
        Ok(None)
    }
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

    let mut extra_rw_owned = Vec::new();
    if scope == ServiceScope::System {
        let work_path = Path::new(work_str);
        let work_root = resolve_path_with_symlinks(work_path);
        if let Some(media_path) = resolve_extra_media_rw_path(work_path, &[work_root])? {
            ensure_media_dir_exists(&media_path)?;
            let media_str = validate_clean_path("MEDIA_DIR", &media_path)?;
            notes.push(format!(
                "Configured systemd ReadWritePaths for MEDIA_DIR: {}",
                media_path.display()
            ));
            extra_rw_owned.push(media_str);
        }
    }
    let extra_rw_refs: Vec<&str> = extra_rw_owned.iter().map(String::as_str).collect();
    let unit_content = render_systemd_unit(scope, exe_str, work_str, &extra_rw_refs);
    fs::write(&unit_path, unit_content)
        .map_err(|err| format!("Failed to write '{}': {err}", unit_path.display()))?;

    if scope == ServiceScope::System {
        let _ = remove_media_dropin_if_exists(&unit_path)?;
    }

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
    if scope == ServiceScope::System {
        let _ = remove_media_dropin_if_exists(&unit_path);
    }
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
        ServiceAction::Start | ServiceAction::Restart => {
            let (verb_cmd, verb_past) = if action == ServiceAction::Start {
                ("start", "Started")
            } else {
                ("restart", "Restarted")
            };
            let mut notes = Vec::new();
            if scope == ServiceScope::System
                && let Some(note) = sync_systemd_media_override(&unit_path)?
            {
                notes.push(note);
            }
            run_systemctl(scope, &[verb_cmd, SYSTEMD_UNIT_NAME])?;
            Ok(StartupOutcome {
                summary: format!("{verb_past} systemd service '{SYSTEMD_UNIT_NAME}'."),
                notes,
            })
        }
        ServiceAction::Stop => {
            run_systemctl(scope, &["stop", SYSTEMD_UNIT_NAME])?;
            Ok(StartupOutcome {
                summary: format!("Stopped systemd service '{SYSTEMD_UNIT_NAME}'."),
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
            &[],
        );
        assert!(sys_unit.contains("WantedBy=multi-user.target"));
        assert!(sys_unit.contains("mysql.service"));
        assert!(sys_unit.contains("WorkingDirectory=/opt/rigel/100%%data\n"));
        assert!(sys_unit.contains(r#"ExecStart="/opt/rigel/my server/rigel-server""#));
        assert!(sys_unit.contains("NoNewPrivileges=yes"));
        assert!(sys_unit.contains("PrivateTmp=yes"));
        assert!(sys_unit.contains("ProtectSystem=strict"));
        assert!(sys_unit.contains(r#"ReadWritePaths="/opt/rigel/100%%data""#));

        let sys_with_media = render_systemd_unit(
            ServiceScope::System,
            "/opt/rigel/rigel-server",
            "/opt/rigel",
            &["/opt/rigel", "/var/lib/rigel-media", "/var/lib/rigel-media"],
        );
        assert!(sys_with_media.contains(r#"ReadWritePaths="/opt/rigel" "/var/lib/rigel-media""#));

        let user_unit = render_systemd_unit(
            ServiceScope::User,
            "/home/alice/.local/bin/rigel-server",
            "/home/alice/rigel",
            &["/var/lib/rigel-media"],
        );
        assert!(user_unit.contains("WantedBy=default.target"));
        assert!(user_unit.contains("NoNewPrivileges=yes"));
        assert!(!user_unit.contains("mysql.service"));
        assert!(!user_unit.contains("ReadWritePaths="));
    }

    #[test]
    fn parses_systemd_unit_working_dir_sandboxing_and_rw_paths() {
        let base_unit = r#"
[Unit]
Description=Rigel Server

[Service]
Type=simple
WorkingDirectory=/opt/rigel/my 100%%data
ExecStart="/opt/rigel/my 100%%data/rigel-server"
ProtectSystem=strict
ProtectHome=read-only
ReadWritePaths="/opt/rigel/my 100%%data" \
  -/var/lib/rigel-extra
# comment inside [Service]
ReadWritePaths="/srv/cache"
"#;
        let parsed = parse_systemd_service_config(&[base_unit]);
        assert_eq!(
            parsed.working_directory.as_deref(),
            Some("/opt/rigel/my 100%data")
        );
        assert_eq!(parsed.protect_system.as_deref(), Some("strict"));
        assert_eq!(parsed.protect_home.as_deref(), Some("read-only"));
        assert_eq!(
            parsed.read_write_paths,
            vec![
                "/opt/rigel/my 100%data",
                "/var/lib/rigel-extra",
                "/srv/cache"
            ]
        );

        let reset_dropin = "[Service]\nReadWritePaths=\nReadWritePaths=\"/only/this\"\n";
        let merged = parse_systemd_service_config(&[base_unit, reset_dropin]);
        assert_eq!(merged.read_write_paths, vec!["/only/this"]);

        let quoted_wd = parse_systemd_service_config(&[
            "[Service]\nWorkingDirectory=\"/opt/rigel/100%%data\"\nProtectSystem=full\nProtectHome=no\n",
        ]);
        assert_eq!(
            quoted_wd.working_directory.as_deref(),
            Some("/opt/rigel/100%data")
        );
        assert!(!unit_restricts_path(
            &quoted_wd,
            Path::new("/var/lib/rigel-media")
        ));
        assert!(unit_restricts_path(
            &quoted_wd,
            Path::new("/etc/rigel-media")
        ));
        assert!(unit_restricts_path(
            &parsed,
            Path::new("/var/lib/rigel-media")
        ));
    }

    #[test]
    #[cfg_attr(not(unix), ignore = "requires Unix path semantics")]
    fn resolves_media_dir_from_dotenv_and_symlinks() {
        let base = std::env::temp_dir().join(format!(
            "rigel-systemd-media-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let work_dir = base.join("work");
        let external_dir = base.join("external-media");
        fs::create_dir_all(&work_dir).unwrap();
        let canon_work = resolve_path_with_symlinks(&work_dir);
        let canon_external = resolve_path_with_symlinks(&external_dir);

        // No .env -> defaults to static/media inside work_dir -> covered.
        assert_eq!(
            resolve_extra_media_rw_path(&canon_work, std::slice::from_ref(&canon_work)).unwrap(),
            None
        );

        // .env points to external path that does not exist yet -> returns resolved external path.
        fs::write(
            canon_work.join(".env"),
            format!("MEDIA_DIR=\"{}\"\n", external_dir.display()),
        )
        .unwrap();
        assert_eq!(
            resolve_extra_media_rw_path(&canon_work, std::slice::from_ref(&canon_work)).unwrap(),
            Some(canon_external.clone())
        );
        // Once covered, returns None.
        assert_eq!(
            resolve_extra_media_rw_path(&canon_work, &[canon_work.clone(), canon_external.clone()])
                .unwrap(),
            None
        );

        // Relative path escaping work_dir -> resolved outside work_dir.
        fs::write(canon_work.join(".env"), "MEDIA_DIR=\"../rel-media\"\n").unwrap();
        assert_eq!(
            resolve_extra_media_rw_path(&canon_work, std::slice::from_ref(&canon_work)).unwrap(),
            Some(resolve_path_with_symlinks(&base.join("rel-media")))
        );

        // Blank MEDIA_DIR falls back to static/media; if static/media is a symlink outside, detect it.
        #[cfg(unix)]
        {
            fs::write(canon_work.join(".env"), "MEDIA_DIR=\"   \"\n").unwrap();
            let static_dir = canon_work.join("static");
            fs::create_dir_all(&static_dir).unwrap();
            let symlink_target = base.join("symlinked-media");
            std::os::unix::fs::symlink(&symlink_target, static_dir.join("media")).unwrap();
            assert_eq!(
                resolve_extra_media_rw_path(&canon_work, std::slice::from_ref(&canon_work))
                    .unwrap(),
                Some(resolve_path_with_symlinks(&symlink_target))
            );
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    #[cfg_attr(not(unix), ignore = "requires Unix path semantics")]
    fn computes_media_dropin_for_existing_strict_units() {
        let base = std::env::temp_dir().join(format!(
            "rigel-systemd-dropin-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let work_dir = base.join("rigel");
        let media_dir = base.join("external-media");
        fs::create_dir_all(&work_dir).unwrap();
        let canon_work = resolve_path_with_symlinks(&work_dir);
        let canon_media = resolve_path_with_symlinks(&media_dir);
        let work_str = canon_work.to_string_lossy();
        let media_str = canon_media.to_string_lossy();

        fs::write(
            canon_work.join(".env"),
            format!("MEDIA_DIR=\"{media_str}\"\n"),
        )
        .unwrap();

        let old_unit = render_systemd_unit(
            ServiceScope::System,
            &format!("{work_str}/rigel-server"),
            &work_str,
            &[],
        );
        let (path, dropin) = compute_desired_media_dropin(&[&old_unit])
            .unwrap()
            .expect("old strict unit missing MEDIA_DIR should require drop-in");
        assert_eq!(path, canon_media);
        assert!(dropin.contains(&format!("ReadWritePaths=\"{media_str}\"")));

        let new_unit = render_systemd_unit(
            ServiceScope::System,
            &format!("{work_str}/rigel-server"),
            &work_str,
            &[media_str.as_ref()],
        );
        assert_eq!(compute_desired_media_dropin(&[&new_unit]).unwrap(), None);

        let custom_dropin = format!("[Service]\nReadWritePaths=\"{media_str}\"\n");
        assert_eq!(
            compute_desired_media_dropin(&[&old_unit, &custom_dropin]).unwrap(),
            None
        );

        let _ = fs::remove_dir_all(&base);
    }
}
