use crate::launcher::{ListItem, ListItemKind};
use anyhow::{Context, Result};
use std::path::Path;
use std::time::{Duration, Instant};

pub const KEY: &str = "synergy";
const API_URL: &str = "http://127.0.0.1:24803";
const ACTION_TIMEOUT: Duration = Duration::from_secs(15);
const CONFIRM_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    Sharing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Pause,
    Resume,
}

impl Status {
    fn from_sharing(sharing: bool) -> Self {
        if sharing {
            Self::Sharing
        } else {
            Self::Paused
        }
    }

    pub fn action(self) -> Action {
        match self {
            Self::Sharing => Action::Pause,
            Self::Paused => Action::Resume,
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::Sharing => "sharing, Enter to pause",
            Self::Paused => "paused, Enter to resume",
        }
    }
}

impl Action {
    fn path(self) -> &'static str {
        match self {
            Self::Pause => "/v1/controls/pauseCore",
            Self::Resume => "/v1/controls/resumeCore",
        }
    }

    fn target(self) -> Status {
        match self {
            Self::Pause => Status::Paused,
            Self::Resume => Status::Sharing,
        }
    }

    fn timeout_message(self, timeout: Duration) -> String {
        let verb = match self {
            Self::Pause => "pause",
            Self::Resume => "start",
        };
        format!("Synergy didn't {verb} within {} seconds", timeout.as_secs())
    }
}

pub fn list_item(status: Option<Status>) -> ListItem {
    ListItem {
        key: KEY.to_string(),
        display_detail: status.map_or("checking", Status::detail).to_string(),
        kind: ListItemKind::Synergy(status),
        pinned: false,
        hotkey: None,
    }
}

pub fn is_listed(items: &[ListItem]) -> bool {
    items
        .iter()
        .any(|item| matches!(item.kind, ListItemKind::Synergy(_)))
}

pub fn set_status(items: &mut [ListItem], status: Status) {
    for item in items {
        if matches!(item.kind, ListItemKind::Synergy(_)) {
            *item = list_item(Some(status));
        }
    }
}

/// `synergy-service.exe` only ships with Synergy 3, not Synergy 1.
pub fn is_installed() -> bool {
    cfg!(windows)
        && std::env::var_os("ProgramFiles").is_some_and(|dir| {
            Path::new(&dir)
                .join("Synergy")
                .join("synergy-service.exe")
                .is_file()
        })
}

pub fn status() -> Result<Status> {
    is_sharing()
        .map(Status::from_sharing)
        .context("Couldn't check whether Synergy is sharing")
}

pub fn apply(action: Action) -> Result<()> {
    apply_with(action, API_URL, ACTION_TIMEOUT, status)
}

fn apply_with(
    action: Action,
    api_url: &str,
    timeout: Duration,
    status: impl Fn() -> Result<Status>,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    send(action, api_url, timeout)?;
    while status()? != action.target() {
        if Instant::now() >= deadline {
            anyhow::bail!(action.timeout_message(timeout));
        }
        std::thread::sleep(CONFIRM_INTERVAL.min(timeout));
    }
    Ok(())
}

fn send(action: Action, api_url: &str, timeout: Duration) -> Result<()> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(timeout))
        .build()
        .into();
    match agent
        .post(format!("{api_url}{}", action.path()))
        .send_empty()
    {
        Ok(_) => Ok(()),
        Err(ureq::Error::Timeout(_)) => anyhow::bail!(action.timeout_message(timeout)),
        Err(ureq::Error::StatusCode(code)) => {
            anyhow::bail!("Synergy refused the request (HTTP {code})")
        }
        Err(e) => Err(e).context("Couldn't reach Synergy"),
    }
}

#[cfg(windows)]
fn is_sharing() -> Result<bool> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut found = false;
        let mut next = Process32FirstW(snapshot, &mut entry);
        while next.is_ok() && !found {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            found = String::from_utf16_lossy(&entry.szExeFile[..len])
                .eq_ignore_ascii_case("synergy-core.exe");
            next = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
        Ok(found)
    }
}

#[cfg(not(windows))]
fn is_sharing() -> Result<bool> {
    anyhow::bail!("Synergy is only supported on Windows")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    const SHORT: Duration = Duration::from_millis(300);

    fn fake_synergy(status_line: &'static str) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let read = stream.read(&mut buf).unwrap();
                assert!(read > 0, "request ended before its headers did");
                request.extend_from_slice(&buf[..read]);
            }
            write!(
                stream,
                "HTTP/1.1 {status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let request = String::from_utf8(request).unwrap();
            request.lines().next().unwrap().to_string()
        });
        (url, server)
    }

    #[test]
    fn row_shows_status_and_what_enter_does() {
        assert_eq!(
            list_item(Some(Status::Sharing)).row_text(),
            "synergy  -  sharing, Enter to pause"
        );
        assert_eq!(
            list_item(Some(Status::Paused)).row_text(),
            "synergy  -  paused, Enter to resume"
        );
        assert_eq!(list_item(None).row_text(), "synergy  -  checking");
    }

    #[test]
    fn action_is_the_one_the_row_offers() {
        assert_eq!(Status::Sharing.action(), Action::Pause);
        assert_eq!(Status::Paused.action(), Action::Resume);
    }

    #[test]
    fn set_status_only_changes_the_synergy_item() {
        let other = ListItem {
            key: "Synergy".to_string(),
            display_detail: "Synergy.lnk".to_string(),
            kind: ListItemKind::Shortcut {
                path: "Synergy.lnk".to_string(),
            },
            pinned: false,
            hotkey: None,
        };
        let mut items = vec![list_item(None), other.clone()];
        set_status(&mut items, Status::Paused);
        assert_eq!(items, [list_item(Some(Status::Paused)), other]);
    }

    #[test]
    fn pause_is_sent_even_when_already_paused() {
        let (url, server) = fake_synergy("200 OK");
        apply_with(Action::Pause, &url, SHORT, || Ok(Status::Paused)).unwrap();
        assert_eq!(
            server.join().unwrap(),
            "POST /v1/controls/pauseCore HTTP/1.1"
        );
    }

    #[test]
    fn resume_waits_until_synergy_is_sharing() {
        let (url, server) = fake_synergy("200 OK");
        let checks = Cell::new(0);
        apply_with(Action::Resume, &url, Duration::from_secs(5), || {
            checks.set(checks.get() + 1);
            Ok(Status::from_sharing(checks.get() == 3))
        })
        .unwrap();
        assert_eq!(checks.get(), 3);
        assert_eq!(
            server.join().unwrap(),
            "POST /v1/controls/resumeCore HTTP/1.1"
        );
    }

    #[test]
    fn accepted_request_that_changes_nothing_fails() {
        let (url, server) = fake_synergy("200 OK");
        let error = apply_with(Action::Resume, &url, SHORT, || Ok(Status::Paused)).unwrap_err();
        server.join().unwrap();
        assert_eq!(error.to_string(), "Synergy didn't start within 0 seconds");
        assert_eq!(
            Action::Pause.timeout_message(ACTION_TIMEOUT),
            "Synergy didn't pause within 15 seconds"
        );
    }

    #[test]
    fn refused_request_is_an_error() {
        let (url, server) = fake_synergy("500 Internal Server Error");
        let error = apply_with(Action::Pause, &url, SHORT, || Ok(Status::Paused)).unwrap_err();
        server.join().unwrap();
        assert_eq!(error.to_string(), "Synergy refused the request (HTTP 500)");
    }

    #[test]
    fn unreachable_synergy_is_an_error() {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let url = format!("http://127.0.0.1:{port}");
        let error = apply_with(Action::Pause, &url, SHORT, || Ok(Status::Paused)).unwrap_err();
        assert_eq!(error.to_string(), "Couldn't reach Synergy");
    }
}
