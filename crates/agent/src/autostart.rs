//! Start-at-logon registration: a per-user Task Scheduler task, with the
//! HKCU Run key as the fallback when Task Scheduler refuses.

use std::path::Path;
use std::process::Command;

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "MicroFreak Blind Access";

fn user() -> String {
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    let name = std::env::var("USERNAME").unwrap_or_default();
    if domain.is_empty() { name } else { format!("{domain}\\{name}") }
}

fn task_name() -> String {
    let name: String =
        std::env::var("USERNAME").unwrap_or_default().chars().filter(|c| c.is_alphanumeric() || *c == '_').collect();
    format!("MicroFreak Blind Access agent ({name})")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn task_xml(exe: &Path) -> String {
    let user = xml_escape(&user());
    let exe = xml_escape(&exe.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts the MicroFreak Blind Access agent when you sign in.</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>"{exe}"</Command></Exec></Actions>
</Task>
"#
    )
}

/// Registers the agent at logon. Returns which method worked.
pub fn install() -> Result<&'static str, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let xml = task_xml(&exe);
    let path = std::env::temp_dir().join("mfba-task.xml");
    let mut bytes = vec![0xff, 0xfe];
    for unit in xml.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let status = Command::new("schtasks")
        .args(["/Create", "/TN", &task_name(), "/XML"])
        .arg(&path)
        .arg("/F")
        .output();
    let _ = std::fs::remove_file(&path);
    if let Ok(out) = &status
        && out.status.success()
    {
        remove_run_key();
        return Ok("scheduled task");
    }
    let value = format!("\"{}\"", exe.display());
    let out = Command::new("reg")
        .args(["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &value, "/f"])
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() { Ok("Run key") } else { Err(String::from_utf8_lossy(&out.stderr).into_owned()) }
}

fn remove_run_key() {
    let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]).output();
}

pub fn remove() {
    let _ = Command::new("schtasks").args(["/Delete", "/TN", &task_name(), "/F"]).output();
    remove_run_key();
}
