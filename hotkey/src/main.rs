#![cfg_attr(windows, windows_subsystem = "windows")]

mod config;
mod icon;
// Shared verbatim with the main crate, which is a separate crate with no library
// target to depend on (the same trick as the bundled logo).
#[cfg(windows)]
#[path = "../../src/utils/log.rs"]
mod log;
mod platform;
mod sync;
mod webserver;
mod webserver_menu;

use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuItem, Submenu};
use std::time::{Duration, Instant};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tray_icon::{TrayIcon, TrayIconBuilder};
use webserver_menu::WebserverSlot;

const TRAY_RETRY: Duration = Duration::from_secs(1);

enum UserEvent {
    Hotkey(global_hotkey::GlobalHotKeyEvent),
    Menu(muda::MenuEvent),
}

fn build_tray_icon(menu: &Menu) -> Option<TrayIcon> {
    if !platform::taskbar_ready() {
        return None;
    }
    let tooltip = if cfg!(target_os = "macos") {
        "Project Switch (\u{2318}+Space)"
    } else {
        "Project Switch (ALT+SPACE)"
    };
    TrayIconBuilder::new()
        .with_tooltip(tooltip)
        .with_icon(icon::create_tray_icon())
        .with_menu(Box::new(menu.clone()))
        .build()
        .map_err(|e| platform::warn(&format!("Failed to create tray icon: {e}")))
        .ok()
}

fn schedule_wake(
    control_flow: &mut ControlFlow,
    tray_icon: &Option<TrayIcon>,
    tray_retry_at: Option<Instant>,
    webserver_due: Option<Instant>,
) {
    let tray_due = tray_retry_at.filter(|_| tray_icon.is_none());
    if let Some(due) = tray_due.into_iter().chain(webserver_due).min() {
        *control_flow = ControlFlow::WaitUntil(due);
    }
}

fn main() {
    if platform::trampoline_if_needed() {
        return;
    }

    platform::kill_existing_hotkey_instances();

    let exe_dir = std::env::current_exe()
        .expect("Failed to get executable path")
        .parent()
        .expect("Executable has no parent directory")
        .to_path_buf();
    let project_switch = exe_dir.join(platform::binary_name());

    config::create_if_missing();
    sync::start_sync_thread();

    // Build event loop
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();

    // Register hotkey: CMD+Space on macOS, ALT+Space on Windows
    let manager = GlobalHotKeyManager::new().expect("Failed to create hotkey manager");
    let modifier = if cfg!(target_os = "macos") {
        Modifiers::SUPER
    } else {
        Modifiers::ALT
    };
    let hotkey = HotKey::new(Some(modifier), Code::Space);
    if let Err(e) = manager.register(hotkey) {
        eprintln!("Failed to register hotkey: {e}");
        std::process::exit(1);
    }

    // Forward hotkey events to the event loop
    let proxy = event_loop.create_proxy();
    GlobalHotKeyEvent::set_event_handler(Some(move |event| {
        let _ = proxy.send_event(UserEvent::Hotkey(event));
    }));

    // Forward menu events to the event loop
    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |event| {
        let _ = proxy.send_event(UserEvent::Menu(event));
    }));

    // Build monitor submenu from available monitors
    let monitor_count = event_loop.available_monitors().count().max(1);
    let saved_monitor = config::read_monitor_index();
    let monitor_submenu = Submenu::new("Monitor", true);
    let mut monitor_items: Vec<CheckMenuItem> = Vec::new();
    for i in 1..=monitor_count {
        let label = format!("Monitor {i}");
        let checked = i as u32 == saved_monitor;
        let item = CheckMenuItem::new(&label, true, checked, None);
        monitor_submenu
            .append(&item)
            .expect("Failed to add monitor item");
        monitor_items.push(item);
    }

    // Build context menu
    let menu = Menu::new();
    let open_item = MenuItem::new("Open", true, None);
    let open_id = open_item.id().clone();
    let shortcuts_enabled = config::read_shortcuts_enabled();
    let shortcuts_item = CheckMenuItem::new("Shortcuts", true, shortcuts_enabled, None);
    let shortcuts_id = shortcuts_item.id().clone();
    #[cfg(windows)]
    let start_at_login_item = CheckMenuItem::new(
        "Start at login",
        true,
        platform::start_at_login_registered(),
        None,
    );
    let mut webservers: Vec<WebserverSlot> = config::read_webservers()
        .into_iter()
        .map(WebserverSlot::new)
        .collect();
    let exit_item = MenuItem::new("Exit", true, None);
    let exit_id = exit_item.id().clone();
    menu.append(&open_item).expect("Failed to add menu item");
    menu.append(&shortcuts_item).expect("Failed to add menu item");
    #[cfg(windows)]
    menu.append(&start_at_login_item)
        .expect("Failed to add menu item");
    for slot in &webservers {
        menu.append(slot.submenu())
            .expect("Failed to add menu item");
    }
    menu.append(&monitor_submenu)
        .expect("Failed to add menu item");
    menu.append(&exit_item).expect("Failed to add menu item");

    for slot in &mut webservers {
        slot.start_if_enabled();
    }

    let mut tray_icon = None;
    let mut tray_retry_at: Option<Instant> = None;
    let mut current_monitor = saved_monitor;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        let now = Instant::now();
        if tray_icon.is_none() && tray_retry_at.is_some_and(|at| now >= at) {
            tray_icon = build_tray_icon(&menu);
            tray_retry_at = Some(now + TRAY_RETRY);
        }
        let webserver_due = webservers
            .iter_mut()
            .filter_map(|slot| slot.poll_startup(now))
            .min();
        schedule_wake(control_flow, &tray_icon, tray_retry_at, webserver_due);

        match event {
            Event::NewEvents(StartCause::Init) => {
                // Hide from Dock now that tao has initialized NSApplication
                #[cfg(target_os = "macos")]
                platform::hide_from_dock();

                // Create tray icon once the event loop is running (required on macOS)
                tray_icon = build_tray_icon(&menu);
                tray_retry_at = Some(now + TRAY_RETRY);
                schedule_wake(control_flow, &tray_icon, tray_retry_at, webserver_due);

                // Wake up the CFRunLoop so the icon appears immediately on macOS
                #[cfg(target_os = "macos")]
                {
                    use objc2_core_foundation::CFRunLoop;
                    let rl = CFRunLoop::main().unwrap();
                    rl.wake_up();
                }
            }

            Event::UserEvent(UserEvent::Hotkey(event)) => {
                if event.id() == hotkey.id() && event.state == HotKeyState::Pressed {
                    platform::launch_project_switch(&project_switch, current_monitor);
                }
            }

            Event::UserEvent(UserEvent::Menu(event)) => {
                if webservers.iter_mut().any(|slot| slot.handle(event.id())) {
                    return;
                }
                #[cfg(windows)]
                if event.id() == start_at_login_item.id() {
                    if platform::start_at_login_registered() {
                        platform::unregister_start_at_login();
                    } else {
                        platform::register_start_at_login();
                    }
                    start_at_login_item.set_checked(platform::start_at_login_registered());
                    return;
                }
                if event.id() == &open_id {
                    platform::launch_project_switch(&project_switch, current_monitor);
                } else if event.id() == &shortcuts_id {
                    let new_value = config::toggle_shortcuts_enabled();
                    shortcuts_item.set_checked(new_value);
                } else if event.id() == &exit_id {
                    for slot in &mut webservers {
                        slot.stop();
                    }
                    tray_icon.take();
                    tray_retry_at = None;
                    *control_flow = ControlFlow::Exit;
                } else {
                    for (i, item) in monitor_items.iter().enumerate() {
                        if event.id() == item.id() {
                            let index = (i + 1) as u32;
                            config::write_monitor_index(index);
                            current_monitor = index;
                            for (j, other) in monitor_items.iter().enumerate() {
                                other.set_checked(j == i);
                            }
                            platform::launch_project_switch(
                                &project_switch,
                                index,
                            );
                            break;
                        }
                    }
                }
            }

            _ => {}
        }
    });
}
