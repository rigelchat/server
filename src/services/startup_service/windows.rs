#[cfg(target_os = "windows")]
use std::fs;
#[cfg(target_os = "windows")]
use std::thread;
#[cfg(target_os = "windows")]
use std::time::Duration;

#[cfg(target_os = "windows")]
use super::{ScopeChoice, ServiceAction, StartupOutcome, run_command};
use super::{ServiceScope, xml_escape};

#[cfg(target_os = "windows")]
const WINDOWS_TASK_NAME: &str = "RigelServer";

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(super) fn render_windows_task_xml(
    scope: ServiceScope,
    exe_path: &str,
    work_dir: &str,
) -> String {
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
pub(super) fn encode_utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.extend_from_slice(&[0xFF, 0xFE]);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

#[cfg(target_os = "windows")]
pub(super) fn install_windows(
    choice: ScopeChoice,
    exe_str: &str,
    work_str: &str,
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
            "Start it anytime with: rigel-server service start (or: schtasks /Run /TN {WINDOWS_TASK_NAME})"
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
pub(super) fn uninstall_windows(_choice: ScopeChoice) -> Result<StartupOutcome, String> {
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

#[cfg(target_os = "windows")]
pub(super) fn control_windows(
    _choice: ScopeChoice,
    action: ServiceAction,
) -> Result<StartupOutcome, String> {
    let query_output = run_command(
        "schtasks",
        &["/Query", "/TN", WINDOWS_TASK_NAME, "/FO", "LIST", "/V"],
    )
    .map_err(|_| {
        format!(
            "Windows scheduled task '{WINDOWS_TASK_NAME}' is not installed. Register it first with: rigel-server service install"
        )
    })?;

    match action {
        ServiceAction::Start => {
            run_command("schtasks", &["/Run", "/TN", WINDOWS_TASK_NAME])?;
            Ok(StartupOutcome {
                summary: format!("Started Windows scheduled task '{WINDOWS_TASK_NAME}'."),
                notes: Vec::new(),
            })
        }
        ServiceAction::Stop => {
            run_command("schtasks", &["/End", "/TN", WINDOWS_TASK_NAME])?;
            Ok(StartupOutcome {
                summary: format!("Stopped Windows scheduled task '{WINDOWS_TASK_NAME}'."),
                notes: Vec::new(),
            })
        }
        ServiceAction::Restart => {
            let _ = run_command("schtasks", &["/End", "/TN", WINDOWS_TASK_NAME]);
            for _ in 0..20 {
                let Ok(out) = run_command(
                    "schtasks",
                    &["/Query", "/TN", WINDOWS_TASK_NAME, "/FO", "LIST"],
                ) else {
                    break;
                };
                let still_running = out
                    .lines()
                    .any(|line| line.contains("Status:") && line.contains("Running"));
                if !still_running {
                    break;
                }
                thread::sleep(Duration::from_millis(250));
            }
            run_command("schtasks", &["/Run", "/TN", WINDOWS_TASK_NAME])?;
            Ok(StartupOutcome {
                summary: format!("Restarted Windows scheduled task '{WINDOWS_TASK_NAME}'."),
                notes: Vec::new(),
            })
        }
        ServiceAction::Status => Ok(StartupOutcome {
            summary: query_output,
            notes: Vec::new(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_windows_xml_with_proper_escaping_and_bom() {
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
}
