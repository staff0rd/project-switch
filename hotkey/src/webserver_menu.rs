use crate::webserver::{self, Webserver};
use crate::{config, platform};
use muda::{CheckMenuItem, MenuId, MenuItem, Submenu};
use std::process::Child;
use std::time::{Duration, Instant};

const STARTUP_WATCH: Duration = Duration::from_secs(30);
const STARTUP_POLL: Duration = Duration::from_secs(1);
const STARTUP_BACKOFF: Duration = Duration::from_secs(5);
const STARTUP_BACKOFF_MAX: Duration = Duration::from_secs(60);
const MAX_STARTUP_RETRIES: u32 = 6;

struct StartupWatch {
    retries: u32,
    spawned_at: Instant,
    due: Instant,
    respawn: bool,
}

fn startup_backoff(retries: u32) -> Duration {
    (STARTUP_BACKOFF * 2u32.pow(retries.saturating_sub(1))).min(STARTUP_BACKOFF_MAX)
}

/// One tray-managed web server with its submenu and the process it spawned.
pub struct WebserverSlot {
    server: Webserver,
    child: Option<Child>,
    submenu: Submenu,
    enabled_item: CheckMenuItem,
    restart_id: MenuId,
    open_id: MenuId,
    logs_id: MenuId,
    startup: Option<StartupWatch>,
}

impl WebserverSlot {
    pub fn new(server: Webserver) -> Self {
        let submenu = Submenu::new(server.menu_label(), true);
        let enabled_item = CheckMenuItem::new("Enabled", true, server.enabled, None);
        let restart_item = MenuItem::new("Restart", true, None);
        let open_item = MenuItem::new("Open in browser", true, None);
        let logs_item = MenuItem::new("View logs", true, None);
        submenu
            .append(&enabled_item)
            .expect("Failed to add webserver item");
        submenu
            .append(&restart_item)
            .expect("Failed to add webserver item");
        submenu
            .append(&open_item)
            .expect("Failed to add webserver item");
        submenu
            .append(&logs_item)
            .expect("Failed to add webserver item");
        Self {
            server,
            child: None,
            submenu,
            enabled_item,
            restart_id: restart_item.id().clone(),
            open_id: open_item.id().clone(),
            logs_id: logs_item.id().clone(),
            startup: None,
        }
    }

    pub fn submenu(&self) -> &Submenu {
        &self.submenu
    }

    /// Replace any instance left over from a previous tray run.
    pub fn start_if_enabled(&mut self) {
        if self.server.enabled {
            webserver::stop_webserver(None, &self.server);
            self.spawn();
            let now = Instant::now();
            self.startup = Some(StartupWatch {
                retries: 0,
                spawned_at: now,
                due: now + STARTUP_POLL,
                respawn: false,
            });
        }
    }

    pub fn poll_startup(&mut self, now: Instant) -> Option<Instant> {
        let mut watch = self.startup.take()?;
        if now < watch.due {
            let due = watch.due;
            self.startup = Some(watch);
            return Some(due);
        }
        if watch.respawn {
            watch.respawn = false;
            watch.spawned_at = now;
            self.spawn();
        }
        let failed = match self.child.as_mut() {
            None => true,
            Some(child) => match child.try_wait() {
                Ok(Some(status)) if status.success() => return None,
                Ok(Some(_)) => true,
                Ok(None) | Err(_) => false,
            },
        };
        if failed {
            self.child = None;
            if watch.retries == MAX_STARTUP_RETRIES {
                platform::warn(&format!(
                    "Webserver {} kept failing at start-up; giving up after {MAX_STARTUP_RETRIES} retries",
                    self.server.name
                ));
                return None;
            }
            watch.retries += 1;
            watch.respawn = true;
            watch.due = now + startup_backoff(watch.retries);
            platform::warn(&format!(
                "Webserver {} exited at start-up; retry {} of {MAX_STARTUP_RETRIES}",
                self.server.name, watch.retries
            ));
        } else if now.duration_since(watch.spawned_at) >= STARTUP_WATCH {
            return None;
        } else {
            watch.due = now + STARTUP_POLL;
        }
        let due = watch.due;
        self.startup = Some(watch);
        Some(due)
    }

    fn spawn(&mut self) -> bool {
        match webserver::spawn_webserver(&self.server) {
            Ok(child) => {
                self.child = Some(child);
                true
            }
            Err(e) => {
                platform::warn(&format!(
                    "Failed to start webserver {}: {e}",
                    self.server.name
                ));
                false
            }
        }
    }

    pub fn stop(&mut self) {
        self.startup = None;
        webserver::stop_webserver(self.child.take(), &self.server);
    }

    /// Handle a menu event aimed at this server; returns whether it was one.
    pub fn handle(&mut self, id: &MenuId) -> bool {
        if id == self.enabled_item.id() {
            self.startup = None;
            let enabled = config::toggle_webserver_enabled(&self.server.source);
            self.enabled_item.set_checked(enabled);
            if enabled {
                self.spawn();
            } else {
                self.stop();
            }
        } else if id == &self.restart_id {
            self.stop();
            if self.spawn() {
                self.enabled_item.set_checked(true);
            }
        } else if id == &self.open_id {
            webserver::open_webserver_url(self.server.port);
        } else if id == &self.logs_id {
            webserver::launch_log_tail(&self.server);
        } else {
            return false;
        }
        true
    }
}
