use anyhow::Result;
use colored::*;
use std::io;
use std::process::{Command, ExitStatus, Stdio};

pub fn open_command_with_args(
    command: &str,
    browser: Option<&str>,
    args: Option<&str>,
    debug: bool,
) -> Result<()> {
    if let Some(browser) = browser {
        open_url_in_browser(command, browser, debug)
    } else {
        run_terminal_command(command, args, debug)
    }
}

fn run_terminal_command(command: &str, args: Option<&str>, debug: bool) -> Result<()> {
    let mut full_command = command.to_string();
    if let Some(args_str) = args {
        if !args_str.is_empty() {
            full_command.push(' ');
            full_command.push_str(args_str);
        }
    }

    let args_str = args
        .filter(|s| !s.is_empty())
        .map(|a| format!(" {}", a))
        .unwrap_or_default();

    if cfg!(target_os = "windows") {
        if debug {
            println!("{}", format!("[debug] cmd /c {}", full_command).dimmed());
        }
        // Spawn via cmd so PATH and .cmd scripts are resolved; don't wait.
        Command::new("cmd")
            .args(["/c", &full_command])
            .spawn()
            .map_err(|e| anyhow::anyhow!("Error running command: {}", e))?;
    } else {
        if debug {
            println!("{}", format!("[debug] sh -c {}", full_command).dimmed());
        }
        let status = Command::new("sh")
            .args(["-c", &full_command])
            .status()
            .map_err(|e| anyhow::anyhow!("Error running command: {}", e))?;
        if !status.success() {
            anyhow::bail!("Command failed: {}{}", command, args_str);
        }
    }

    println!(
        "{}",
        format!("Running command: {}{}", command, args_str).green()
    );
    Ok(())
}

pub fn launch_shortcut(path: &str, debug: bool) -> Result<()> {
    let status = if cfg!(target_os = "windows") {
        let ps_cmd = format!("Start-Process '{}'", path);
        if debug {
            println!(
                "{}",
                format!("[debug] powershell -Command {}", ps_cmd).dimmed()
            );
        }
        Command::new("powershell")
            .args(["-Command", &ps_cmd])
            .status()
    } else if cfg!(target_os = "macos") {
        if debug {
            println!("{}", format!("[debug] open {}", path).dimmed());
        }
        Command::new("open").arg(path).status()
    } else {
        anyhow::bail!("Shortcut launching is not supported on this platform")
    };

    match status {
        Ok(s) if s.success() => {
            println!("{}", format!("Launching {}...", path).green());
            Ok(())
        }
        Ok(_) => anyhow::bail!("Failed to launch shortcut: {}", path),
        Err(e) => anyhow::bail!("Error launching shortcut: {}", e),
    }
}

/// Parse a browser string into the executable name and any extra arguments.
/// e.g., "firefox -P someProfile" -> ("firefox", ["P", "someProfile"])
fn parse_browser_with_args(browser: &str) -> (&str, Vec<&str>) {
    let parts: Vec<&str> = browser.split_whitespace().collect();
    if parts.len() > 1 {
        (parts[0], parts[1..].to_vec())
    } else {
        (browser, vec![])
    }
}

/// Extra args are ignored: the system opener has no way to pass them to the browser.
pub fn is_system_default(browser: &str) -> bool {
    parse_browser_with_args(browser)
        .0
        .eq_ignore_ascii_case("default")
}

/// The `prefix`-joined extra args as they appear in a debug command line, or an
/// empty string when there are none (so it can be spliced in unconditionally).
fn debug_extra_args(prefix: &str, extra_args: &[&str]) -> String {
    if extra_args.is_empty() {
        String::new()
    } else {
        format!("{}{}", prefix, extra_args.join(" "))
    }
}

/// Runs a system URL opener, capturing its stderr because the webview process has no console to show it.
fn run_opener(command: &mut Command) -> io::Result<(ExitStatus, String)> {
    let output = command.stderr(Stdio::piped()).spawn()?.wait_with_output()?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Ok((output.status, stderr))
}

/// The opener's own message on one line, or its exit status when it said nothing.
fn failure_reason(status: ExitStatus, stderr: &str) -> String {
    let message = stderr.split_whitespace().collect::<Vec<_>>().join(" ");
    if message.is_empty() {
        status.to_string()
    } else {
        message
    }
}

pub fn open_url_in_browser(url: &str, browser: &str, debug: bool) -> Result<()> {
    let cmd_result = if cfg!(target_os = "windows") {
        // Encode spaces so PowerShell doesn't split the URL when passing to Start-Process
        let url = &url.replace(' ', "%20");
        if is_system_default(browser) {
            let ps_cmd = format!("Set-Location C:\\; Start-Process '{}'", url);
            if debug {
                println!(
                    "{}",
                    format!("[debug] powershell -NoProfile -Command {}", ps_cmd).dimmed()
                );
            }
            run_opener(Command::new("powershell").args(["-NoProfile", "-Command", &ps_cmd]))
        } else {
            let (browser_cmd, extra_args) = parse_browser_with_args(browser);
            let ps_command = if extra_args.is_empty() {
                format!(
                    "Set-Location C:\\; Start-Process '{}' @('{}')",
                    browser_cmd, url
                )
            } else {
                format!(
                    "Set-Location C:\\; Start-Process '{}' @({}, '{}')",
                    browser_cmd,
                    extra_args
                        .iter()
                        .map(|a| format!("'{}'", a))
                        .collect::<Vec<_>>()
                        .join(", "),
                    url
                )
            };
            if debug {
                println!(
                    "{}",
                    format!("[debug] powershell -NoProfile -Command {}", ps_command).dimmed()
                );
            }
            run_opener(Command::new("powershell").args(["-NoProfile", "-Command", &ps_command]))
        }
    } else if cfg!(target_os = "macos") {
        if is_system_default(browser) {
            if debug {
                println!("{}", format!("[debug] open {}", url).dimmed());
            }
            run_opener(Command::new("open").arg(url))
        } else {
            let (browser_cmd, extra_args) = parse_browser_with_args(browser);
            if debug {
                let extra = debug_extra_args(" --args ", &extra_args);
                println!(
                    "{}",
                    format!(
                        "[debug] open{} -a {}{} {}",
                        if extra_args.is_empty() { "" } else { " -n" },
                        browser_cmd,
                        extra,
                        url
                    )
                    .dimmed()
                );
            }
            let mut cmd = Command::new("open");
            if !extra_args.is_empty() {
                cmd.arg("-n");
            }
            cmd.args(["-a", browser_cmd]);
            if !extra_args.is_empty() {
                cmd.arg("--args");
                for arg in extra_args {
                    cmd.arg(arg);
                }
            }
            run_opener(cmd.arg(url))
        }
    } else {
        // Linux/Unix: stderr isn't captured, as the browser can inherit the pipe and block us until it exits
        if is_system_default(browser) {
            if debug {
                println!("{}", format!("[debug] xdg-open {}", url).dimmed());
            }
            Command::new("xdg-open")
                .arg(url)
                .status()
                .map(|status| (status, String::new()))
        } else {
            let (browser_cmd, extra_args) = parse_browser_with_args(browser);
            if debug {
                let extra = debug_extra_args(" ", &extra_args);
                println!(
                    "{}",
                    format!("[debug] {}{} {}", browser_cmd, extra, url).dimmed()
                );
            }
            let mut cmd = Command::new(browser_cmd);
            for arg in extra_args {
                cmd.arg(arg);
            }
            cmd.arg(url).status().map(|status| (status, String::new()))
        }
    };

    match cmd_result {
        Ok((status, _)) if status.success() => {
            println!("{}", format!("Opening {} in {}...", url, browser).green());
        }
        Ok((status, stderr)) => {
            anyhow::bail!("Failed to open URL: {}", failure_reason(status, &stderr));
        }
        Err(e) => {
            anyhow::bail!("Error opening URL: {}", e);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_reason_is_the_openers_message_on_one_line() {
        assert_eq!(
            failure_reason(ExitStatus::default(), "Unable to find\r\n  'nope'\n"),
            "Unable to find 'nope'"
        );
    }

    #[test]
    fn silent_failure_reports_the_exit_status() {
        let status = ExitStatus::default();
        assert_eq!(failure_reason(status, " \n"), status.to_string());
    }

    #[cfg(unix)]
    #[test]
    fn opener_stderr_is_captured() {
        let (status, stderr) =
            run_opener(Command::new("sh").args(["-c", "echo why >&2; exit 3"])).unwrap();
        assert_eq!(status.code(), Some(3));
        assert_eq!(failure_reason(status, &stderr), "why");
    }

    #[test]
    fn default_is_system_default_in_any_case() {
        assert!(is_system_default("default"));
        assert!(is_system_default("Default"));
    }

    #[test]
    fn default_with_args_is_system_default() {
        assert!(is_system_default("default --new-window"));
        assert!(is_system_default("default -P work"));
    }

    #[test]
    fn named_browser_is_not_system_default() {
        assert!(!is_system_default("firefox"));
        assert!(!is_system_default("firefox -P default"));
        assert!(!is_system_default("default-browser"));
    }
}
