use crate::launcher::{ListItem, ListItemKind};
use anyhow::{Context, Result};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const KEY: &str = "synergy";
const API_PORT: u16 = 24803;
const SERVICE_EXE: &str = "synergy-service.exe";
const CORE_EXE: &str = "synergy-core.exe";
const ACTION_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(200);
/// Windows takes about 2 seconds to refuse a connection to a closed local port.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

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

fn service_path() -> Option<PathBuf> {
    std::env::var_os("ProgramFiles").map(|dir| PathBuf::from(dir).join("Synergy").join(SERVICE_EXE))
}

/// `synergy-service.exe` only ships with Synergy 3, not Synergy 1.
pub fn is_installed() -> bool {
    cfg!(windows) && service_path().is_some_and(|path| path.is_file())
}

pub fn status() -> Result<Status> {
    is_running(CORE_EXE)
        .map(Status::from_sharing)
        .context("Couldn't check whether Synergy is sharing")
}

pub fn apply(action: Action) -> Result<()> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, API_PORT));
    apply_with(action, addr, ACTION_TIMEOUT, ensure_service, status)
}

fn apply_with(
    action: Action,
    addr: SocketAddr,
    timeout: Duration,
    start: impl FnOnce() -> Result<()>,
    status: impl Fn() -> Result<Status>,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    if !is_answering(addr, deadline) {
        start()?;
        if !poll_until(deadline, || Ok(is_answering(addr, deadline)))? {
            anyhow::bail!(start_timeout_message(timeout));
        }
        // Until the service has taken over sharing it accepts a pause without stopping anything.
        if action == Action::Pause {
            poll_until(deadline - timeout / 3, || {
                Ok(service_is_sharing(addr, deadline))
            })?;
        }
    }
    send(action, addr, deadline, timeout)?;
    if !poll_until(deadline, || Ok(status()? == action.target()))? {
        anyhow::bail!(action.timeout_message(timeout));
    }
    Ok(())
}

fn poll_until(deadline: Instant, mut done: impl FnMut() -> Result<bool>) -> Result<bool> {
    loop {
        if done()? {
            return Ok(true);
        }
        let left = remaining(deadline);
        if left.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(POLL_INTERVAL.min(left));
    }
}

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn start_timeout_message(timeout: Duration) -> String {
    format!("Synergy didn't start within {} seconds", timeout.as_secs())
}

fn is_answering(addr: SocketAddr, deadline: Instant) -> bool {
    let timeout = CONNECT_TIMEOUT.min(remaining(deadline));
    !timeout.is_zero() && TcpStream::connect_timeout(&addr, timeout).is_ok()
}

fn agent(deadline: Instant) -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(remaining(deadline).max(Duration::from_millis(1))))
        .build()
        .into()
}

fn service_is_sharing(addr: SocketAddr, deadline: Instant) -> bool {
    agent(deadline)
        .get(format!("http://{addr}/v1/settings"))
        .call()
        .ok()
        .and_then(|mut response| response.body_mut().read_to_string().ok())
        .and_then(|body| serde_json::from_str::<serde_json::Value>(&body).ok())
        .is_some_and(|settings| settings["data"]["coreRunning"] == true)
}

fn send(action: Action, addr: SocketAddr, deadline: Instant, timeout: Duration) -> Result<()> {
    match agent(deadline)
        .post(format!("http://{addr}{}", action.path()))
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

/// A second service waits for the first to exit and then takes its place, so never start a spare.
fn ensure_service() -> Result<()> {
    if is_running(SERVICE_EXE).context("Couldn't check whether Synergy is running")? {
        return Ok(());
    }
    start_service().context("Couldn't start Synergy")
}

#[cfg(windows)]
fn start_service() -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let path = service_path().context("ProgramFiles is not set")?;
    let mut command = Command::new(&path);
    if let Some(dir) = path.parent() {
        command.current_dir(dir);
    }
    command
        .arg("-d")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    Ok(())
}

#[cfg(not(windows))]
fn start_service() -> Result<()> {
    anyhow::bail!("Synergy is only supported on Windows")
}

#[cfg(windows)]
fn is_running(exe: &str) -> Result<bool> {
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
            found = String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(exe);
            next = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
        Ok(found)
    }
}

#[cfg(not(windows))]
fn is_running(_exe: &str) -> Result<bool> {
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
    const LONG: Duration = Duration::from_secs(5);
    const PAUSE: &str = "POST /v1/controls/pauseCore HTTP/1.1";
    const RESUME: &str = "POST /v1/controls/resumeCore HTTP/1.1";
    const SETTINGS: &str = "GET /v1/settings HTTP/1.1";

    type Response = (&'static str, &'static str);
    const OK: Response = ("200 OK", "");
    const CORE_STOPPED: Response = ("200 OK", r#"{"data":{"coreRunning":false}}"#);
    const CORE_RUNNING: Response = ("200 OK", r#"{"data":{"coreRunning":true}}"#);

    fn read_request(stream: &mut TcpStream) -> Option<String> {
        let mut request = Vec::new();
        let mut buf = [0; 1024];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let read = stream.read(&mut buf).unwrap();
            if read == 0 {
                assert!(request.is_empty(), "request ended before its headers did");
                return None;
            }
            request.extend_from_slice(&buf[..read]);
        }
        let request = String::from_utf8(request).unwrap();
        request.lines().next().map(str::to_string)
    }

    /// Connections closed without a request are the client checking that the port answers.
    fn serve(listener: TcpListener, responses: Vec<Response>) -> JoinHandle<Vec<String>> {
        std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status_line, body) in responses {
                let (mut stream, request) = loop {
                    let (mut stream, _) = listener.accept().unwrap();
                    if let Some(request) = read_request(&mut stream) {
                        break (stream, request);
                    }
                };
                write!(
                    stream,
                    "HTTP/1.1 {status_line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                requests.push(request);
            }
            requests
        })
    }

    fn running_synergy(responses: Vec<Response>) -> (SocketAddr, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        (addr, serve(listener, responses))
    }

    fn closed_addr() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    }

    fn never_start() -> Result<()> {
        panic!("started Synergy while it was already answering")
    }

    /// Starts a stopped fake Synergy that only begins listening after a delay.
    fn apply_to_stopped_synergy(
        action: Action,
        timeout: Duration,
        responses: Vec<Response>,
        status: impl Fn() -> Result<Status>,
    ) -> (Result<()>, Vec<String>) {
        let addr = closed_addr();
        let server = Cell::new(None);
        let start = || {
            server.set(Some(std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                serve(TcpListener::bind(addr).unwrap(), responses)
                    .join()
                    .unwrap()
            })));
            Ok(())
        };
        let result = apply_with(action, addr, timeout, start, status);
        let requests = server.take().expect("never started").join().unwrap();
        (result, requests)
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
        let (addr, server) = running_synergy(vec![OK]);
        apply_with(Action::Pause, addr, SHORT, never_start, || {
            Ok(Status::Paused)
        })
        .unwrap();
        assert_eq!(server.join().unwrap(), [PAUSE]);
    }

    #[test]
    fn resume_waits_until_synergy_is_sharing() {
        let (addr, server) = running_synergy(vec![OK]);
        let checks = Cell::new(0);
        apply_with(Action::Resume, addr, LONG, never_start, || {
            checks.set(checks.get() + 1);
            Ok(Status::from_sharing(checks.get() == 3))
        })
        .unwrap();
        assert_eq!(checks.get(), 3);
        assert_eq!(server.join().unwrap(), [RESUME]);
    }

    #[test]
    fn declined_resume_fails() {
        let (addr, server) = running_synergy(vec![OK]);
        let error = apply_with(Action::Resume, addr, SHORT, never_start, || {
            Ok(Status::Paused)
        })
        .unwrap_err();
        assert_eq!(server.join().unwrap(), [RESUME]);
        assert_eq!(error.to_string(), "Synergy didn't start within 0 seconds");
        assert_eq!(
            Action::Pause.timeout_message(ACTION_TIMEOUT),
            "Synergy didn't pause within 15 seconds"
        );
    }

    #[test]
    fn refused_request_is_an_error() {
        let (addr, server) = running_synergy(vec![("500 Internal Server Error", "")]);
        let error = apply_with(Action::Pause, addr, SHORT, never_start, || {
            Ok(Status::Paused)
        })
        .unwrap_err();
        server.join().unwrap();
        assert_eq!(error.to_string(), "Synergy refused the request (HTTP 500)");
    }

    #[test]
    fn resume_starts_synergy_and_waits_for_it_to_answer() {
        let (result, requests) =
            apply_to_stopped_synergy(Action::Resume, LONG, vec![OK], || Ok(Status::Sharing));
        result.unwrap();
        assert_eq!(requests, [RESUME]);
    }

    #[test]
    fn declined_resume_fails_after_starting_synergy() {
        let (result, requests) =
            apply_to_stopped_synergy(Action::Resume, Duration::from_secs(1), vec![OK], || {
                Ok(Status::Paused)
            });
        assert_eq!(requests, [RESUME]);
        assert_eq!(
            result.unwrap_err().to_string(),
            "Synergy didn't start within 1 seconds"
        );
    }

    #[test]
    fn pause_waits_for_a_started_synergy_to_take_over_sharing() {
        let (result, requests) = apply_to_stopped_synergy(
            Action::Pause,
            LONG,
            vec![CORE_STOPPED, CORE_RUNNING, OK],
            || Ok(Status::Paused),
        );
        result.unwrap();
        assert_eq!(requests, [SETTINGS, SETTINGS, PAUSE]);
    }

    #[test]
    fn synergy_that_never_answers_fails_within_the_timeout() {
        let began = Instant::now();
        let error = apply_with(
            Action::Pause,
            closed_addr(),
            SHORT,
            || Ok(()),
            || panic!("checked the status without sending a request"),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "Synergy didn't start within 0 seconds");
        assert!(began.elapsed() < SHORT * 3);
    }

    #[test]
    fn synergy_that_cannot_be_started_is_an_error() {
        let error = apply_with(
            Action::Pause,
            closed_addr(),
            SHORT,
            || anyhow::bail!("Couldn't start Synergy"),
            || panic!("checked the status without sending a request"),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "Couldn't start Synergy");
    }
}
