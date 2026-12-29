mod browser_choice;
mod calendar;
mod commands;
mod config;
mod history;
mod hotkey;
mod icon;
mod launcher;
mod paprika;
mod quantity;
mod synergy;
mod ui;
mod utils;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "project-switch")]
#[command(about = "CLI tool to manage and switch between projects")]
#[command(version = "1.0.0")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Switch between clients
    Switch,
    /// Show the current client
    Current,
    #[command(hide = true)]
    /// (Deprecated) Open a URL associated with the current client - use 'list' instead
    Open {
        /// Command key
        key: String,
    },
    #[command(hide = true)]
    /// Open a URL in the reusable webview window
    Webview {
        /// URL to display
        url: String,
        /// Monitor number to center the window on (1-based)
        #[arg(long)]
        monitor: Option<u32>,
        /// Window title (macOS); defaults to the constant when absent
        #[arg(long)]
        title: Option<String>,
        #[arg(long, hide = true)]
        maximized: bool,
    },
    /// List all openable items from the current client (interactive)
    List {
        /// Print the full command and args before executing
        #[arg(long)]
        debug: bool,
        /// Launch the windowed GUI launcher instead of the terminal UI
        #[arg(long)]
        gui: bool,
        /// Monitor number to display the GUI window on (1-based)
        #[arg(long)]
        monitor: Option<u32>,
    },
    #[command(about = "Manage the Paprika grocery list")]
    Grocery {
        #[command(subcommand)]
        command: paprika::GroceryCommand,
    },
    #[command(about = "Manage the Google Calendar accounts shown in the launcher sidebar")]
    Calendar {
        #[command(subcommand)]
        command: calendar::CalendarCommand,
    },
}

fn main() {
    let cli = Cli::parse();
    let gui_mode = matches!(&cli.command, Some(Commands::List { gui: true, .. }));

    let result = match cli.command {
        // No subcommand: start the daemon (hotkey + tray + GUI)
        None => hotkey::daemon::run(),
        Some(Commands::Switch) => commands::switch::execute(),
        Some(Commands::Current) => commands::current::execute(),
        #[allow(deprecated)]
        Some(Commands::Open { key }) => commands::open::execute(&key),
        Some(Commands::Webview {
            url,
            monitor,
            title,
            maximized,
        }) => commands::webview::execute(&url, monitor, title.as_deref(), maximized),
        Some(Commands::List {
            debug,
            gui,
            monitor,
        }) => {
            if gui {
                commands::list::execute_gui(monitor)
            } else {
                commands::list::execute(debug)
            }
        }
        Some(Commands::Grocery { command }) => commands::grocery::execute(&command),
        Some(Commands::Calendar { command }) => commands::calendar::execute(&command),
    };

    if let Err(e) = result {
        let msg = format!("{e:#}");
        utils::log::append_error(&msg);

        if gui_mode {
            show_error_dialog(&msg);
        } else {
            eprintln!("\nError: {msg}");
            eprint!("\nPress Enter to exit...");
            let _ = std::io::stdin().read_line(&mut String::new());
        }
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn show_error_dialog(msg: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_ICONERROR, MB_YESNO};

    let title = HSTRING::from("project-switch");
    let text = HSTRING::from(format!("Error: {msg}\n\nOpen config file in editor?"));
    unsafe {
        let result = MessageBoxW(None, &text, &title, MB_ICONERROR | MB_YESNO);
        if result == IDYES {
            if let Some(path) = dirs::home_dir().map(|h| h.join(".project-switch.yml")) {
                let _ = std::process::Command::new("cmd")
                    .args(["/c", "code"])
                    .arg(path)
                    .spawn();
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn show_error_dialog(msg: &str) {
    use std::process::Command;

    let mut copied = false;
    loop {
        let output = Command::new("osascript")
            .arg("-e")
            .arg(error_dialog_script(msg, copied))
            .output();

        let button = match output {
            Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
            Err(e) => {
                eprintln!("\nError: {msg}");
                utils::log::append_error(&format!("Failed to show error dialog: {e}"));
                return;
            }
        };

        // Dialog text is static and unselectable, so copying is the only way out with the message.
        if button.contains("Copy Error") {
            copy_to_clipboard(msg);
            copied = true;
            continue;
        }

        if button.contains("Open Config") {
            open_config_in_editor();
        }
        return;
    }
}

#[cfg(target_os = "macos")]
fn error_dialog_script(msg: &str, copied: bool) -> String {
    let note = if copied {
        "\n\nCopied to clipboard."
    } else {
        ""
    };
    let text = applescript_escape(&format!("Error: {msg}{note}"));
    format!(
        "display dialog \"{text}\" with title \"project-switch\" \
         buttons {{\"Copy Error\", \"Cancel\", \"Open Config\"}} default button \"Open Config\" \
         cancel button \"Cancel\" with icon stop"
    )
}

#[cfg(target_os = "macos")]
fn copy_to_clipboard(msg: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let Ok(mut child) = Command::new("pbcopy").stdin(Stdio::piped()).spawn() else {
        return;
    };
    if let Some(stdin) = child.stdin.as_mut() {
        let _ = stdin.write_all(msg.as_bytes());
    }
    let _ = child.wait();
}

#[cfg(target_os = "macos")]
fn open_config_in_editor() {
    use std::process::Command;

    if let Some(path) = dirs::home_dir().map(|h| h.join(".project-switch.yml")) {
        // `code` is usually off PATH when launched from the tray.
        if Command::new("code").arg(&path).spawn().is_err() {
            let _ = Command::new("open").arg("-t").arg(&path).spawn();
        }
    }
}

#[cfg(target_os = "macos")]
fn applescript_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "")
        .replace('\n', "\\n")
}

#[cfg(not(any(windows, target_os = "macos")))]
fn show_error_dialog(msg: &str) {
    eprintln!("\nError: {msg}");
}
