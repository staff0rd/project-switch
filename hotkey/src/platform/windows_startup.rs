use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use super::windows::{local_dir, warn, CREATE_NO_WINDOW};

const TASK_NAME: &str = "project-switch-hotkey";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

fn run_quiet(program: &str, args: &[&str]) -> Result<(), String> {
    let output = Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program} {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn hotkey_exe() -> Option<PathBuf> {
    local_dir().map(|d| d.join("project-switch-hotkey.exe"))
}

fn task_registered() -> bool {
    run_quiet("schtasks", &["/Query", "/TN", TASK_NAME]).is_ok()
}

fn run_entry_registered() -> bool {
    run_quiet("reg", &["query", RUN_KEY, "/v", TASK_NAME]).is_ok()
}

pub fn start_at_login_registered() -> bool {
    task_registered() || run_entry_registered()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn current_user() -> String {
    let user = env::var("USERNAME").unwrap_or_default();
    match env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() => format!("{domain}\\{user}"),
        _ => user,
    }
}

fn task_xml(exe: &Path) -> String {
    let user = xml_escape(&current_user());
    let dir = xml_escape(&exe.parent().unwrap_or(exe).to_string_lossy());
    let exe = xml_escape(&exe.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts the project-switch ALT+SPACE hotkey at log on.</Description></RegistrationInfo>
  <Triggers>
    <LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec><Command>{exe}</Command><WorkingDirectory>{dir}</WorkingDirectory></Exec>
  </Actions>
</Task>
"#
    )
}

fn utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

fn register_task(exe: &Path) -> Result<(), String> {
    let xml_path = env::temp_dir().join("project-switch-hotkey-task.xml");
    fs::write(&xml_path, utf16le_with_bom(&task_xml(exe)))
        .map_err(|e| format!("Failed to write task XML: {e}"))?;
    let xml_arg = xml_path.to_string_lossy().into_owned();
    let result = run_quiet(
        "schtasks",
        &["/Create", "/TN", TASK_NAME, "/XML", &xml_arg, "/F"],
    );
    let _ = fs::remove_file(&xml_path);
    result
}

fn register_run_entry(exe: &Path) -> Result<(), String> {
    let quoted = format!("\"{}\"", exe.to_string_lossy());
    run_quiet(
        "reg",
        &["add", RUN_KEY, "/v", TASK_NAME, "/t", "REG_SZ", "/d", &quoted, "/f"],
    )
}

fn delete_run_entry() -> Result<(), String> {
    run_quiet("reg", &["delete", RUN_KEY, "/v", TASK_NAME, "/f"])
}

fn remove_legacy_startup_shortcuts() {
    let Some(startup) = env::var_os("APPDATA")
        .map(|d| PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs\Startup"))
    else {
        return;
    };
    let Ok(entries) = fs::read_dir(&startup) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.ends_with(".lnk") && name.contains("project-switch") {
            let path = entry.path();
            if let Err(e) = fs::remove_file(&path) {
                warn(&format!("Failed to remove {}: {e}", path.display()));
            }
        }
    }
}

pub fn register_start_at_login() {
    let Some(exe) = hotkey_exe() else {
        warn("Cannot register start at login: LOCALAPPDATA is not set");
        return;
    };
    match register_task(&exe) {
        Ok(()) => {
            if run_entry_registered() {
                let _ = delete_run_entry();
            }
        }
        Err(task_err) => {
            warn(&format!("Scheduled task refused, using Run key: {task_err}"));
            if let Err(e) = register_run_entry(&exe) {
                warn(&format!("Failed to register Run key entry: {e}"));
                return;
            }
        }
    }
    remove_legacy_startup_shortcuts();
}

pub fn unregister_start_at_login() {
    if task_registered() {
        if let Err(e) = run_quiet("schtasks", &["/Delete", "/TN", TASK_NAME, "/F"]) {
            warn(&format!("Failed to delete scheduled task: {e}"));
        }
    }
    if run_entry_registered() {
        if let Err(e) = delete_run_entry() {
            warn(&format!("Failed to delete Run key entry: {e}"));
        }
    }
}
