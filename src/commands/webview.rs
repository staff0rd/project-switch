//! Borderless WebView2 window for displaying a local web app.
//!
//! Runs as its own process (the hidden `webview <url>` subcommand) so its event
//! loop never collides with the egui launcher.
//!
//! The window has no OS decorations and no host-drawn chrome — the WebView2
//! child fills it edge to edge. A child window swallows every mouse message over
//! the pixels it covers, so the host can never receive `WM_NCHITTEST` there.
//! Instead, drag and resize gestures are detected in JavaScript inside the page
//! (an injected script) and forwarded over wry's IPC channel; the host then
//! drives the move/resize through tao's `drag_window` / `drag_resize_window`.

#[cfg(any(windows, target_os = "macos"))]
use anyhow::Context;
use anyhow::Result;
#[cfg(any(windows, target_os = "macos"))]
use std::path::PathBuf;

/// Title (and identifier) of the single reusable webview window. Used both when
/// creating the window and, later, when locating an existing one to foreground.
#[cfg(any(windows, target_os = "macos"))]
pub const WEBVIEW_WINDOW_TITLE: &str = "project-switch-webview";

/// Default window size in logical pixels, used when no monitor area constraint
/// shrinks it.
#[cfg(any(windows, target_os = "macos"))]
const DEFAULT_LOGICAL_SIZE: [f64; 2] = [1280.0, 832.0];

/// Injected into the page to turn the top strip into a drag handle and the
/// window edges into resize handles, since the WebView2 child swallows the
/// mouse messages the host would otherwise hit-test. Gestures are forwarded to
/// the host over IPC (`drag` / `resize:<Direction>`).
///
/// `DRAG_H` / `EDGE` are CSS pixels (matching `clientX`/`clientY`), so they need
/// no DPI scaling. The drag handle is skipped over interactive elements so the
/// app's own header controls still work.
#[cfg(windows)]
const GESTURE_SCRIPT: &str = r#"
;(function () {
  const DRAG_H = 48;
  const EDGE = 6;
  const interactive = (el) => {
    for (; el && el !== document.documentElement; el = el.parentElement) {
      const t = el.tagName;
      if (t === 'A' || t === 'BUTTON' || t === 'INPUT' || t === 'TEXTAREA' ||
          t === 'SELECT' || el.isContentEditable) return true;
    }
    return false;
  };
  const edgeDir = (e) => {
    const w = window.innerWidth, h = window.innerHeight;
    const l = e.clientX <= EDGE, r = e.clientX >= w - EDGE;
    const t = e.clientY <= EDGE, b = e.clientY >= h - EDGE;
    if (t && l) return 'NorthWest';
    if (t && r) return 'NorthEast';
    if (b && l) return 'SouthWest';
    if (b && r) return 'SouthEast';
    if (l) return 'West';
    if (r) return 'East';
    if (t) return 'North';
    if (b) return 'South';
    return null;
  };
  const cursors = {
    North: 'ns-resize', South: 'ns-resize', East: 'ew-resize', West: 'ew-resize',
    NorthEast: 'nesw-resize', SouthWest: 'nesw-resize',
    NorthWest: 'nwse-resize', SouthEast: 'nwse-resize',
  };
  window.addEventListener('mousemove', (e) => {
    const d = edgeDir(e);
    document.documentElement.style.cursor = d ? cursors[d] : '';
  }, true);
  window.addEventListener('mousedown', (e) => {
    if (e.button !== 0) return;
    const d = edgeDir(e);
    if (d) { e.preventDefault(); window.ipc.postMessage('resize:' + d); return; }
    if (e.clientY <= DRAG_H && !interactive(e.target)) window.ipc.postMessage('drag');
  }, true);
})();
"#;

/// Reloads the current page on Cmd+R (macOS) / Ctrl+R (Windows), so the webview
/// window mirrors the browser shortcut and the error page doubles as a retry —
/// `location.reload()` re-requests the failed URL when the page is WKWebView's /
/// WebView2's own error page. Wrapped in a try so a page that has redefined
/// globals can't surface a script error.
#[cfg(any(windows, target_os = "macos"))]
const RELOAD_SCRIPT: &str = r#"
;(function () {
  try {
    window.addEventListener('keydown', (e) => {
      if ((e.metaKey || e.ctrlKey) && !e.shiftKey && (e.key === 'r' || e.key === 'R')) {
        e.preventDefault();
        location.reload();
      }
    }, true);
  } catch (e) {}
})();
"#;

/// Injected when handing a link to the default browser fails. Shows a small,
/// self-dismissing toast in the bottom-right of the current page (it removes any
/// prior toast first, so repeated failures don't stack) and leaves the page
/// untouched otherwise. Wrapped in a try so a hostile page that has redefined
/// document globals can't surface a script error.
#[cfg(windows)]
const TOAST_SCRIPT: &str = r#"
;(function () {
  try {
    var ID = '__ps_browser_toast__';
    var prev = document.getElementById(ID);
    if (prev) prev.remove();
    var t = document.createElement('div');
    t.id = ID;
    t.textContent = 'Couldn’t open the link in your browser.';
    t.style.cssText = 'position:fixed;bottom:16px;right:16px;z-index:2147483647;' +
      'max-width:320px;padding:12px 16px;border-radius:8px;cursor:pointer;' +
      'background:#323232;color:#fff;font:14px system-ui,sans-serif;' +
      'box-shadow:0 4px 12px rgba(0,0,0,.3);';
    t.title = 'Click to dismiss';
    t.addEventListener('click', function () { t.remove(); });
    document.body.appendChild(t);
    setTimeout(function () { t.remove(); }, 6000);
  } catch (e) {}
})();
"#;

/// Injected into the macOS webview so external links in the page reach the host.
/// WKWebView does not route `target=_blank` anchor clicks or `window.open` calls
/// (as the assist terminal uses for URLs) through wry's navigation/new-window
/// handlers, so nothing opened. This captures both and forwards external http(s)
/// URLs to the host over IPC (`open:<url>`); same-origin links navigate normally.
#[cfg(target_os = "macos")]
const LINK_SCRIPT: &str = r#"
;(function () {
  const isExternal = (url) => {
    try {
      const u = new URL(url, location.href);
      return (u.protocol === 'http:' || u.protocol === 'https:') &&
        u.origin !== location.origin;
    } catch (e) { return false; }
  };
  const forward = (url) => { try { window.ipc.postMessage('open:' + url); } catch (e) {} };
  window.addEventListener('click', (e) => {
    for (let el = e.target; el && el !== document.documentElement; el = el.parentElement) {
      if (el.tagName === 'A' && el.href && isExternal(el.href)) {
        e.preventDefault();
        e.stopPropagation();
        forward(el.href);
        return;
      }
    }
  }, true);
  const origOpen = window.open;
  window.open = function (url) {
    if (typeof url === 'string' && isExternal(url)) { forward(url); return null; }
    return origOpen.apply(window, arguments);
  };
})();
"#;

/// IPC messages from the page, mapped to window operations on the main thread.
#[cfg(windows)]
enum UserEvent {
    Drag,
    Resize(tao::window::ResizeDirection),
    OpenExternal(String),
    ShowToast,
    Navigate(String),
}

#[cfg(windows)]
fn parse_resize(dir: &str) -> Option<tao::window::ResizeDirection> {
    use tao::window::ResizeDirection::*;
    Some(match dir {
        "North" => North,
        "South" => South,
        "East" => East,
        "West" => West,
        "NorthEast" => NorthEast,
        "NorthWest" => NorthWest,
        "SouthEast" => SouthEast,
        "SouthWest" => SouthWest,
        _ => return None,
    })
}

/// Last known window placement, persisted across runs so the window reopens
/// where it was closed. Stored as the physical-pixel outer rect (position and
/// outer size) so it can be reapplied verbatim with `SetWindowPos`.
#[cfg(any(windows, target_os = "macos", test))]
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
struct SavedGeometry {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

#[cfg(any(windows, target_os = "macos"))]
fn geometry_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".project-switch-webview.yml"))
}

#[cfg(any(windows, target_os = "macos"))]
fn load_geometry() -> Option<SavedGeometry> {
    let contents = std::fs::read_to_string(geometry_path()?).ok()?;
    serde_yaml::from_str(&contents).ok()
}

#[cfg(any(windows, target_os = "macos"))]
fn outer_geometry(window: &tao::window::Window) -> Option<SavedGeometry> {
    let pos = window.outer_position().ok()?;
    let size = window.outer_size();
    Some(SavedGeometry {
        x: pos.x,
        y: pos.y,
        width: size.width,
        height: size.height,
    })
}

#[cfg(any(windows, target_os = "macos", test))]
const TEMPORARY_TOLERANCE_PX: u32 = 8;

#[cfg(any(windows, test))]
struct TemporaryPlace {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[cfg(any(windows, test))]
fn is_temporary_place(geo: &SavedGeometry, temporary: &TemporaryPlace) -> bool {
    let near = |actual: i64, expected: i32| {
        actual.abs_diff(expected.into()) <= TEMPORARY_TOLERANCE_PX.into()
    };
    near(geo.x.into(), temporary.x)
        && near(geo.y.into(), temporary.y)
        && near(geo.width.into(), temporary.width)
        && near(geo.height.into(), temporary.height)
}

#[cfg(any(target_os = "macos", test))]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TemporaryWindow {
    window_number: isize,
    width: f64,
    height: f64,
}

/// Ignores position: assist resizes, moves, then resizes again, so the window
/// is briefly at the temporary size but not yet at the temporary position.
#[cfg(any(target_os = "macos", test))]
fn is_temporary_size(
    contents: &str,
    window_number: isize,
    geo: &SavedGeometry,
    scale_factor: f64,
) -> bool {
    let Ok(temporary) = serde_json::from_str::<TemporaryWindow>(contents) else {
        return false;
    };
    let near = |actual: u32, points: f64| {
        (f64::from(actual) - points * scale_factor).abs() <= TEMPORARY_TOLERANCE_PX.into()
    };
    temporary.window_number == window_number
        && near(geo.width, temporary.width)
        && near(geo.height, temporary.height)
}

#[cfg(windows)]
mod assist_temporary_props {
    use super::TemporaryPlace;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GetPropW, RemovePropW};

    const X: PCWSTR = w!("assist-temporary-x");
    const Y: PCWSTR = w!("assist-temporary-y");
    const WIDTH: PCWSTR = w!("assist-temporary-width");
    const HEIGHT: PCWSTR = w!("assist-temporary-height");

    fn read_signed(hwnd: HWND, name: PCWSTR) -> i32 {
        unsafe { GetPropW(hwnd, name) }.0 as isize as i32
    }

    pub fn read(hwnd: HWND) -> TemporaryPlace {
        TemporaryPlace {
            x: read_signed(hwnd, X),
            y: read_signed(hwnd, Y),
            width: read_signed(hwnd, WIDTH),
            height: read_signed(hwnd, HEIGHT),
        }
    }

    pub fn remove(hwnd: HWND) {
        for name in [X, Y, WIDTH, HEIGHT] {
            let _ = unsafe { RemovePropW(hwnd, name) };
        }
    }
}

#[cfg(windows)]
fn native_handle(window: &tao::window::Window) -> windows::Win32::Foundation::HWND {
    use tao::platform::windows::WindowExtWindows;

    windows::Win32::Foundation::HWND(window.hwnd() as *mut core::ffi::c_void)
}

#[cfg(windows)]
fn is_maximized_now(window: &tao::window::Window) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::IsZoomed;

    unsafe { IsZoomed(native_handle(window)) }.as_bool()
}

#[cfg(target_os = "macos")]
fn is_maximized_now(window: &tao::window::Window) -> bool {
    window.is_maximized()
}

#[cfg(windows)]
fn at_temporary_place_else_clear(window: &tao::window::Window, geo: &SavedGeometry) -> bool {
    let hwnd = native_handle(window);
    let at_temporary_place = is_temporary_place(geo, &assist_temporary_props::read(hwnd));
    if !at_temporary_place {
        assist_temporary_props::remove(hwnd);
    }
    at_temporary_place
}

#[cfg(target_os = "macos")]
fn at_temporary_size(window: &tao::window::Window, geo: &SavedGeometry) -> bool {
    use objc2_app_kit::NSWindow;
    use tao::platform::macos::WindowExtMacOS;

    let Some(path) = dirs::home_dir().map(|h| h.join(".assist/assist-window-temporary.json"))
    else {
        return false;
    };
    let Ok(contents) = std::fs::read_to_string(path) else {
        return false;
    };
    let ns_window = unsafe { &*window.ns_window().cast::<NSWindow>() };
    is_temporary_size(
        &contents,
        ns_window.windowNumber(),
        geo,
        window.scale_factor(),
    )
}

#[cfg(any(windows, target_os = "macos"))]
fn save_geometry(window: &tao::window::Window) {
    let Some(geo) = outer_geometry(window) else {
        return;
    };
    #[cfg(windows)]
    if window.is_minimized() || at_temporary_place_else_clear(window, &geo) {
        return;
    }
    #[cfg(target_os = "macos")]
    if at_temporary_size(window, &geo) {
        return;
    }
    if is_maximized_now(window) {
        return;
    }
    let Some(path) = geometry_path() else { return };
    if let Ok(yaml) = serde_yaml::to_string(&geo) {
        let _ = std::fs::write(path, yaml);
    }
}

/// Force the window to an exact physical-pixel rect. Used instead of tao's
/// builder position/size, which mis-place the window across monitors with
/// differing DPI (it builds on the primary monitor, then a DPI change shifts
/// it). `SetWindowPos` takes physical screen coordinates directly.
#[cfg(windows)]
fn apply_geometry(hwnd: windows::Win32::Foundation::HWND, g: SavedGeometry) {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            g.x,
            g.y,
            g.width as i32,
            g.height as i32,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// True when the saved window centre falls inside some connected monitor, so a
/// since-disconnected display doesn't reopen the window off-screen.
#[cfg(any(windows, target_os = "macos"))]
fn geometry_visible<T>(g: &SavedGeometry, event_loop: &tao::event_loop::EventLoop<T>) -> bool {
    let cx = g.x + g.width as i32 / 2;
    let cy = g.y + g.height as i32 / 2;
    event_loop.available_monitors().any(|m| {
        let p = m.position();
        let s = m.size();
        cx >= p.x && cx < p.x + s.width as i32 && cy >= p.y && cy < p.y + s.height as i32
    })
}

/// A computed window size paired with an optional top-left position.
#[cfg(any(windows, target_os = "macos"))]
type WindowPlacement = (
    tao::dpi::PhysicalSize<u32>,
    Option<tao::dpi::PhysicalPosition<i32>>,
);

/// Seed the window placement from the saved rect (when its monitor is still
/// present) or the computed default, returning it alongside the validated saved
/// geometry — Windows reapplies the latter precisely once the HWND exists; other
/// platforms ignore it.
#[cfg(any(windows, target_os = "macos"))]
fn seed_geometry<T>(
    event_loop: &tao::event_loop::EventLoop<T>,
    monitor: Option<u32>,
) -> (WindowPlacement, Option<SavedGeometry>) {
    use tao::dpi::{PhysicalPosition, PhysicalSize};

    // A remembered placement wins over the computed default — it's the spot the
    // user last left the window — unless its monitor is gone.
    let saved = load_geometry().filter(|g| geometry_visible(g, event_loop));
    let placement = match saved {
        Some(g) => (
            PhysicalSize::new(g.width, g.height),
            Some(PhysicalPosition::new(g.x, g.y)),
        ),
        None => window_geometry(event_loop, monitor),
    };
    (placement, saved)
}

#[cfg(any(windows, target_os = "macos", test))]
fn external_predicate(url: &str) -> impl Fn(&str) -> bool + Clone {
    let initial_url = url.to_string();
    let initial_origin = crate::utils::url::origin_of(url);
    move |target: &str| match crate::utils::url::origin_of(target) {
        Some(origin) => initial_origin.as_deref() != Some(origin.as_str()),
        None => target != initial_url && !is_webview_internal(target),
    }
}

#[cfg(any(windows, target_os = "macos", test))]
fn is_webview_internal(url: &str) -> bool {
    const INTERNAL_PAGES: [&str; 2] = ["about:blank", "about:srcdoc"];
    const INTERNAL_SCHEMES: [&str; 2] = ["data:", "blob:"];
    let lower = url.to_ascii_lowercase();
    INTERNAL_PAGES.contains(&lower.as_str())
        || INTERNAL_SCHEMES
            .iter()
            .any(|scheme| lower.starts_with(scheme))
}

/// Holds the loopback port the running webview listens on for forwarded URLs.
#[cfg(any(windows, target_os = "macos"))]
fn navigate_port_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".project-switch-webview.port"))
}

/// Accept URLs forwarded by later launcher invocations (one per connection,
/// newline-terminated) and hand each to `on_url`. Best-effort: without the
/// listener, `navigate` entries fall back to only foregrounding the window.
#[cfg(any(windows, target_os = "macos"))]
fn listen_for_navigation(on_url: impl Fn(String) + Send + 'static) {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
        return;
    };
    let (Ok(addr), Some(path)) = (listener.local_addr(), navigate_port_path()) else {
        return;
    };
    if std::fs::write(path, addr.port().to_string()).is_err() {
        return;
    }
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            if BufReader::new(stream).read_line(&mut line).is_ok() {
                let url = line.trim();
                if !url.is_empty() {
                    on_url(url.to_string());
                }
            }
        }
    });
}

/// Send `url` to the already-running webview process.
#[cfg(any(windows, target_os = "macos"))]
fn forward_navigation(url: &str) {
    use std::io::Write;
    use std::net::{SocketAddr, TcpStream};
    use std::time::Duration;

    let Some(port) = navigate_port_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| s.trim().parse::<u16>().ok())
    else {
        return;
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
        let _ = writeln!(stream, "{url}");
    }
}

/// Same-origin URLs are pushed client-side so the SPA router reacts without a
/// reload; anything else is a full `load_url`.
#[cfg(any(windows, target_os = "macos"))]
fn apply_navigation(webview: &wry::WebView, url: &str) {
    use crate::utils::url::origin_of;

    let target = origin_of(url);
    let current = webview.url().ok().and_then(|u| origin_of(&u));
    if target.is_some() && target == current {
        // Rust's Debug string escapes are valid JS string-literal escapes.
        let _ = webview.evaluate_script(&format!(
            "history.pushState(null, '', {url:?}); dispatchEvent(new PopStateEvent('popstate'));"
        ));
    } else {
        let _ = webview.load_url(url);
    }
}

/// Build the `project-switch webview <url> [--monitor N]` command that spawns a
/// fresh webview process. Callers apply any platform-specific flags before
/// spawning.
#[cfg(any(windows, target_os = "macos"))]
fn webview_command(
    url: &str,
    monitor: Option<u32>,
    title: Option<&str>,
    maximized: bool,
) -> Result<std::process::Command> {
    let exe = std::env::current_exe().context("Unable to determine current executable path")?;
    let mut command = std::process::Command::new(exe);
    command.args(["webview", url]);
    if let Some(n) = monitor {
        command.args(["--monitor", &n.to_string()]);
    }
    if let Some(t) = title {
        command.args(["--title", t]);
    }
    if maximized {
        command.arg("--maximized");
    }
    Ok(command)
}

// `_title` is ignored on Windows: the window title stays the constant so
// window-reuse lookup (FindWindowW) keeps working.
#[cfg(windows)]
pub fn execute(
    url: &str,
    monitor: Option<u32>,
    _title: Option<&str>,
    maximized: bool,
) -> Result<()> {
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::WindowBuilder;
    use wry::WebViewBuilder;

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();

    // Seed the builder with the saved rect (or computed default) so the window
    // is created on roughly the right monitor; the exact placement is forced
    // below with SetWindowPos once the HWND exists.
    let ((size, position), saved) = seed_geometry(&event_loop, monitor);
    let mut builder = WindowBuilder::new()
        .with_title(WEBVIEW_WINDOW_TITLE)
        .with_decorations(false)
        .with_resizable(true)
        .with_inner_size(size)
        .with_window_icon(webview_window_icon());
    if let Some(pos) = position {
        builder = builder.with_position(pos);
    }
    let window = builder.build(&event_loop)?;

    let hwnd = native_handle(&window);
    enable_resize_frame(hwnd);
    if let Some(g) = saved {
        apply_geometry(hwnd, g);
    }
    if maximized {
        window.set_maximized(true);
    }

    let proxy = event_loop.create_proxy();

    let is_external = external_predicate(url);

    // The webview navigates asynchronously; an unreachable URL (e.g. the local
    // server isn't up yet) just lands WebView2 on its own error page rather than
    // failing the build, so the window stays alive and reloads cleanly later.
    //
    // `new_as_child` (not `new`) keeps us in control of the child bounds so we
    // can keep it filling the host on resize.
    let nav_proxy = proxy.clone();
    let nav_is_external = is_external.clone();
    let popup_proxy = proxy.clone();
    let popup_is_external = is_external;

    let webview = WebViewBuilder::new_as_child(&window)
        .with_url(url)
        .with_bounds(fill_bounds(window.inner_size()))
        .with_initialization_script(&format!("{GESTURE_SCRIPT}\n{RELOAD_SCRIPT}"))
        .with_ipc_handler(move |req| {
            let body = req.body().as_str();
            let event = if body == "drag" {
                Some(UserEvent::Drag)
            } else if let Some(dir) = body.strip_prefix("resize:") {
                parse_resize(dir).map(UserEvent::Resize)
            } else {
                None
            };
            if let Some(event) = event {
                let _ = proxy.send_event(event);
            }
        })
        // Cross-origin link clicks: cancel the in-webview navigation (return
        // false) and hand the URL to the default browser instead.
        .with_navigation_handler(move |url| {
            if nav_is_external(&url) {
                let _ = nav_proxy.send_event(UserEvent::OpenExternal(url));
                false
            } else {
                true
            }
        })
        // target=_blank / window.open: suppress the popup (return false) for
        // cross-origin URLs and open them in the default browser instead.
        .with_new_window_req_handler(move |url| {
            if popup_is_external(&url) {
                let _ = popup_proxy.send_event(UserEvent::OpenExternal(url));
                false
            } else {
                true
            }
        })
        .build()
        .context("Failed to create WebView2 window")?;

    enable_status_bar(&webview);
    let _ = webview.focus();

    let toast_proxy = event_loop.create_proxy();
    let navigate_proxy = event_loop.create_proxy();
    listen_for_navigation(move |url| {
        let _ = navigate_proxy.send_event(UserEvent::Navigate(url));
    });

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(UserEvent::Drag) => {
                let _ = window.drag_window();
            }
            Event::UserEvent(UserEvent::Resize(dir)) => {
                let _ = window.drag_resize_window(dir);
            }
            // Launch off-thread so a slow browser cold-start never blocks the
            // event loop's message pump (which shows "Not Responding").
            Event::UserEvent(UserEvent::OpenExternal(url)) => {
                let err_proxy = toast_proxy.clone();
                std::thread::spawn(move || {
                    if crate::utils::browser::open_url_in_browser(&url, "default", false).is_err() {
                        let _ = err_proxy.send_event(UserEvent::ShowToast);
                    }
                });
            }
            Event::UserEvent(UserEvent::ShowToast) => {
                let _ = webview.evaluate_script(TOAST_SCRIPT);
            }
            Event::UserEvent(UserEvent::Navigate(url)) => {
                apply_navigation(&webview, &url);
                window.set_focus();
                let _ = webview.focus();
            }
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => {
                    save_geometry(&window);
                    *control_flow = ControlFlow::Exit;
                }
                // Persist on every move/resize so the latest placement is always
                // on disk — the ALT+SPACE hotkey can kill this process outright,
                // which never delivers CloseRequested.
                WindowEvent::Moved(_) => save_geometry(&window),
                WindowEvent::Resized(new_size) => {
                    let _ = webview.set_bounds(fill_bounds(new_size));
                    save_geometry(&window);
                }
                // Foregrounding the host (e.g. the hotkey summoning this window)
                // leaves focus on the host HWND, so page hotkeys are dead until
                // the child webview is handed focus explicitly.
                WindowEvent::Focused(true) => {
                    let _ = webview.focus();
                }
                _ => {}
            },
            _ => {}
        }
    });
}

/// Restore Edge's hover link preview (the bottom-left status strip). WebView2
/// defaults `IsStatusBarEnabled` to true, but wry hardcodes it to false while
/// creating the webview and its builder exposes no toggle, so the only way back
/// is the controller's settings after the build. Best-effort: losing the preview
/// is not worth failing the window over.
#[cfg(windows)]
fn enable_status_bar(webview: &wry::WebView) {
    use wry::WebViewExtWindows;

    unsafe {
        if let Ok(settings) = webview
            .controller()
            .CoreWebView2()
            .and_then(|w| w.Settings())
        {
            let _ = settings.SetIsStatusBarEnabled(true);
        }
    }
}

/// App-logo window icon; tao won't adopt the exe's embedded icon on its own.
#[cfg(windows)]
fn webview_window_icon() -> Option<tao::window::Icon> {
    let (rgba, width, height) = crate::icon::create_icon_rgba();
    tao::window::Icon::from_rgba(rgba, width, height).ok()
}

/// Bounds that make the WebView2 child fill the host's entire client area.
#[cfg(windows)]
fn fill_bounds(size: tao::dpi::PhysicalSize<u32>) -> wry::Rect {
    use wry::dpi::{PhysicalPosition, PhysicalSize, Position, Size};

    wry::Rect {
        position: Position::Physical(PhysicalPosition::new(0, 0)),
        size: Size::Physical(PhysicalSize::new(size.width, size.height)),
    }
}

/// Compute a centered window size and position for the target monitor (1-based,
/// ordered left-to-right to match the launcher). Falls back to the primary
/// monitor, and finally to a bare size with OS-chosen placement.
#[cfg(any(windows, target_os = "macos"))]
fn window_geometry<T>(
    event_loop: &tao::event_loop::EventLoop<T>,
    monitor: Option<u32>,
) -> WindowPlacement {
    use tao::dpi::{PhysicalPosition, PhysicalSize};

    let handle = match monitor {
        Some(n) => {
            let mut monitors: Vec<_> = event_loop.available_monitors().collect();
            monitors.sort_by_key(|m| m.position().x);
            monitors
                .into_iter()
                .nth(n.saturating_sub(1) as usize)
                .or_else(|| event_loop.primary_monitor())
        }
        None => event_loop.primary_monitor(),
    };

    match handle {
        Some(m) => {
            let scale = m.scale_factor();
            let pos = m.position();
            let area = m.size();
            let w = ((DEFAULT_LOGICAL_SIZE[0] * scale) as u32).min(area.width);
            let h = ((DEFAULT_LOGICAL_SIZE[1] * scale) as u32).min(area.height);
            let x = pos.x + (area.width.saturating_sub(w) / 2) as i32;
            let y = pos.y + (area.height.saturating_sub(h) / 2) as i32;
            (PhysicalSize::new(w, h), Some(PhysicalPosition::new(x, y)))
        }
        None => (
            PhysicalSize::new(
                DEFAULT_LOGICAL_SIZE[0] as u32,
                DEFAULT_LOGICAL_SIZE[1] as u32,
            ),
            None,
        ),
    }
}

/// Restore the resize-capable window styles that `decorations(false)` drops, so
/// tao's `drag_resize_window` can drive a native edge resize. No caption is
/// added, so the window stays chromeless.
#[cfg(windows)]
fn enable_resize_frame(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_MAXIMIZEBOX, WS_THICKFRAME,
    };

    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        SetWindowLongPtrW(
            hwnd,
            GWL_STYLE,
            style | WS_THICKFRAME.0 as isize | WS_MAXIMIZEBOX.0 as isize,
        );
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
}

/// Bring the single webview window to the front if it already exists (also
/// forwarding `url` to it when `navigate` is set), otherwise spawn a fresh
/// `project-switch webview <url>` process. Guarantees only one webview window
/// ever exists.
#[cfg(windows)]
pub fn summon_or_open(
    url: &str,
    monitor: Option<u32>,
    title: Option<&str>,
    navigate: bool,
    maximized: bool,
) -> Result<()> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    let window_title = HSTRING::from(WEBVIEW_WINDOW_TITLE);
    let hwnd = unsafe { FindWindowW(PCWSTR::null(), &window_title) };

    if let Ok(hwnd) = hwnd {
        if !hwnd.is_invalid() {
            unsafe {
                let restore = if IsIconic(hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                };
                let _ = ShowWindow(hwnd, restore);
                let _ = SetForegroundWindow(hwnd);
            }
            if navigate {
                forward_navigation(url);
            }
            return Ok(());
        }
    }

    spawn_window(url, monitor, title, maximized)
}

#[cfg(windows)]
fn spawn_window(
    url: &str,
    monitor: Option<u32>,
    title: Option<&str>,
    maximized: bool,
) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let child = webview_command(url, monitor, title, maximized)?
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("Failed to spawn webview process")?;

    // Grant the child permission to foreground its window (see hotkey daemon).
    unsafe {
        let _ = AllowSetForegroundWindow(child.id());
    }

    Ok(())
}

/// macOS webview window. Unlike the chromeless Windows window (which needs
/// injected drag/resize gestures because the WebView2 child swallows mouse
/// messages), this keeps native decorations, so dragging, resizing and closing
/// come from the OS for free.
///
/// The hover link preview the Windows window gets back from WebView2's status bar
/// has no counterpart here — WKWebView has neither a status bar nor a setting for
/// one, so it would take a custom in-page overlay. Out of scope.
#[cfg(target_os = "macos")]
pub fn execute(
    url: &str,
    monitor: Option<u32>,
    title: Option<&str>,
    maximized: bool,
) -> Result<()> {
    use tao::event::{Event, StartCause, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::WindowBuilder;
    use wry::WebViewBuilder;

    let event_loop = EventLoopBuilder::<String>::with_user_event().build();

    let ((size, position), _saved) = seed_geometry(&event_loop, monitor);
    let mut builder = WindowBuilder::new()
        .with_title(title.unwrap_or(WEBVIEW_WINDOW_TITLE))
        .with_inner_size(size);
    if let Some(pos) = position {
        builder = builder.with_position(pos);
    }
    let window = builder.build(&event_loop)?;
    if maximized {
        window.set_maximized(true);
    }

    let is_external = external_predicate(url);
    let nav_is_external = is_external.clone();
    let popup_is_external = is_external;

    let webview = WebViewBuilder::new(&window)
        .with_url(url)
        .with_initialization_script(&format!("{LINK_SCRIPT}\n{RELOAD_SCRIPT}"))
        // Links the page surfaces via target=_blank / window.open (e.g. URLs in
        // the assist terminal) bypass WKWebView's handlers; LINK_SCRIPT forwards
        // them here so they open in the default browser.
        .with_ipc_handler(|req| {
            if let Some(url) = req.body().as_str().strip_prefix("open:") {
                let _ = crate::utils::browser::open_url_in_browser(url, "default", false);
            }
        })
        // Cross-origin link clicks: cancel the in-webview navigation (return
        // false) and hand the URL to the default browser instead.
        .with_navigation_handler(move |url| {
            if nav_is_external(&url) {
                let _ = crate::utils::browser::open_url_in_browser(&url, "default", false);
                false
            } else {
                true
            }
        })
        // target=_blank / window.open: suppress the popup (return false) for
        // cross-origin URLs and open them in the default browser instead.
        .with_new_window_req_handler(move |url| {
            if popup_is_external(&url) {
                let _ = crate::utils::browser::open_url_in_browser(&url, "default", false);
                false
            } else {
                true
            }
        })
        .build()
        .context("Failed to create webview window")?;

    let navigate_proxy = event_loop.create_proxy();
    listen_for_navigation(move |url| {
        let _ = navigate_proxy.send_event(url);
    });

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(url) => {
                apply_navigation(&webview, &url);
                window.set_focus();
            }
            // Set the dock icon and main menu once NSApplication has finished
            // launching — tao only promotes the bare binary to a regular app
            // (giving it a dock tile and menu bar) during event-loop startup, so
            // doing this earlier is lost.
            Event::NewEvents(StartCause::Init) => {
                set_dock_icon();
                set_main_menu();
            }
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => {
                    save_geometry(&window);
                    *control_flow = ControlFlow::Exit;
                }
                // Persist on every move/resize so the latest placement is always
                // on disk — the hotkey can kill this process outright, which
                // never delivers CloseRequested.
                WindowEvent::Moved(_) | WindowEvent::Resized(_) => save_geometry(&window),
                _ => {}
            },
            _ => {}
        }
    });
}

/// Set the dock icon to the squircle-masked logo, so the bare binary's webview
/// window no longer shows the default terminal/exec icon. Best-effort: any
/// failure leaves the default icon in place rather than blocking the window.
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::AnyThread;
    use objc2_app_kit::{NSApplication, NSBitmapImageRep, NSImage};
    use objc2_foundation::{MainThreadMarker, NSSize, NSString};

    let (rgba, width, height) = crate::icon::create_dock_icon_rgba();

    unsafe {
        let color_space = NSString::from_str("NSDeviceRGBColorSpace");
        // Passing null planes makes NSBitmapImageRep allocate its own buffer, so
        // `rgba` needn't outlive this call; we then copy our pixels into it.
        let Some(rep) = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            width as isize,
            height as isize,
            8,
            4,
            true,
            false,
            &color_space,
            (width * 4) as isize,
            32,
        ) else {
            return;
        };

        let dst = rep.bitmapData();
        if dst.is_null() {
            return;
        }
        std::ptr::copy_nonoverlapping(rgba.as_ptr(), dst, rgba.len());

        let image =
            NSImage::initWithSize(NSImage::alloc(), NSSize::new(width as f64, height as f64));
        image.addRepresentation(&rep);

        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image));
    }
}

/// Install a minimal main menu on the bare webview binary. A regular (foreground)
/// macOS app with no main menu leaves the left side of the system menu bar — the
/// Apple menu and the app menu — unresponsive to clicks; only an app menu and an
/// Edit menu are needed to restore that, and the Edit menu also wires up the
/// standard Cmd+X/C/V/A shortcuts inside the webview.
#[cfg(target_os = "macos")]
fn set_main_menu() {
    use objc2::sel;
    use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
    use objc2_foundation::{MainThreadMarker, NSString};

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    unsafe {
        let main_menu = NSMenu::new(mtm);

        let app_item = NSMenuItem::new(mtm);
        let app_menu = NSMenu::new(mtm);
        let quit = NSMenuItem::new(mtm);
        quit.setTitle(&NSString::from_str("Quit project-switch"));
        quit.setAction(Some(sel!(terminate:)));
        quit.setKeyEquivalent(&NSString::from_str("q"));
        app_menu.addItem(&quit);
        app_item.setSubmenu(Some(&app_menu));
        main_menu.addItem(&app_item);

        let edit_item = NSMenuItem::new(mtm);
        let edit_menu = NSMenu::new(mtm);
        edit_menu.setTitle(&NSString::from_str("Edit"));
        for (title, action, key) in [
            ("Cut", sel!(cut:), "x"),
            ("Copy", sel!(copy:), "c"),
            ("Paste", sel!(paste:), "v"),
            ("Select All", sel!(selectAll:), "a"),
        ] {
            let item = NSMenuItem::new(mtm);
            item.setTitle(&NSString::from_str(title));
            item.setAction(Some(action));
            item.setKeyEquivalent(&NSString::from_str(key));
            edit_menu.addItem(&item);
        }
        edit_item.setSubmenu(Some(&edit_menu));
        main_menu.addItem(&edit_item);

        NSApplication::sharedApplication(mtm).setMainMenu(Some(&main_menu));
    }
}

/// Bring the single webview window to the front if its process already exists
/// (also forwarding `url` to it when `navigate` is set), otherwise spawn a fresh
/// `project-switch webview <url>` process. Guarantees only one webview window
/// ever exists.
#[cfg(target_os = "macos")]
pub fn summon_or_open(
    url: &str,
    monitor: Option<u32>,
    title: Option<&str>,
    navigate: bool,
    maximized: bool,
) -> Result<()> {
    if activate_existing_webview() {
        if navigate {
            forward_navigation(url);
        }
        return Ok(());
    }
    spawn_window(url, monitor, title, maximized)
}

#[cfg(target_os = "macos")]
const WEBVIEW_PROCESS_PATTERN: &str = "^([^ ]*/)?project-switch webview( |$)";

/// Find a running `project-switch webview` process and bring it to the front.
/// Returns true when one was found and activated.
#[cfg(target_os = "macos")]
fn activate_existing_webview() -> bool {
    use std::process::Command;

    let our_pid = std::process::id().to_string();
    let Ok(output) = Command::new("pgrep")
        .args(["-f", WEBVIEW_PROCESS_PATTERN])
        .output()
    else {
        return false;
    };

    // A live webview process means a window already exists: report it found so
    // the caller never spawns a duplicate, and raise it best-effort.
    let pids = String::from_utf8_lossy(&output.stdout);
    let mut found = false;
    for pid in pids.lines() {
        let pid = pid.trim();
        if pid.is_empty() || pid == our_pid {
            continue;
        }
        if let Ok(pid) = pid.parse::<i32>() {
            found = true;
            activate_pid(pid);
        }
    }
    found
}

/// Activate the GUI process with the given pid, foregrounding all its windows.
#[cfg(target_os = "macos")]
fn activate_pid(pid: i32) {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};

    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
    }
}

#[cfg(target_os = "macos")]
fn spawn_window(
    url: &str,
    monitor: Option<u32>,
    title: Option<&str>,
    maximized: bool,
) -> Result<()> {
    webview_command(url, monitor, title, maximized)?
        .spawn()
        .context("Failed to spawn webview process")?;
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn execute(
    _url: &str,
    _monitor: Option<u32>,
    _title: Option<&str>,
    _maximized: bool,
) -> Result<()> {
    anyhow::bail!("The 'webview' subcommand is not supported on this platform")
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn summon_or_open(
    _url: &str,
    _monitor: Option<u32>,
    _title: Option<&str>,
    _navigate: bool,
    _maximized: bool,
) -> Result<()> {
    anyhow::bail!("The webview window is not supported on this platform")
}

#[cfg(test)]
mod tests {
    use super::{
        external_predicate, is_temporary_place, is_temporary_size, SavedGeometry, TemporaryPlace,
    };

    const APP: &str = "http://localhost:3000/sessions";

    #[test]
    fn about_url_is_external() {
        let is_external = external_predicate(APP);
        assert!(is_external("about:debugging#/runtime/this-firefox"));
    }

    #[test]
    fn blocked_about_url_is_external() {
        let is_external = external_predicate(APP);
        assert!(is_external("about:blank#blocked"));
    }

    #[test]
    fn same_origin_http_url_is_internal() {
        let is_external = external_predicate(APP);
        assert!(!is_external("http://localhost:3000/sessions/42"));
    }

    #[test]
    fn cross_origin_https_url_is_external() {
        let is_external = external_predicate(APP);
        assert!(is_external("https://example.com/docs"));
    }

    #[test]
    fn webview_internal_schemes_are_internal() {
        let is_external = external_predicate(APP);
        assert!(!is_external("about:blank"));
        assert!(!is_external("data:text/html,hi"));
    }

    const TEMPORARY: TemporaryPlace = TemporaryPlace {
        x: 100,
        y: 200,
        width: 960,
        height: 1040,
    };

    fn matches_when_off_by(dx: i32, dy: i32, dw: i32, dh: i32) -> bool {
        let geo = SavedGeometry {
            x: TEMPORARY.x + dx,
            y: TEMPORARY.y + dy,
            width: (TEMPORARY.width + dw) as u32,
            height: (TEMPORARY.height + dh) as u32,
        };
        is_temporary_place(&geo, &TEMPORARY)
    }

    #[test]
    fn exact_rect_is_temporary() {
        assert!(matches_when_off_by(0, 0, 0, 0));
    }

    #[test]
    fn rect_8px_off_is_temporary() {
        assert!(matches_when_off_by(8, 8, 8, 8));
        assert!(matches_when_off_by(-8, -8, -8, -8));
    }

    #[test]
    fn rect_9px_off_in_x_is_not_temporary() {
        assert!(!matches_when_off_by(9, 0, 0, 0));
        assert!(!matches_when_off_by(-9, 0, 0, 0));
    }

    #[test]
    fn rect_9px_off_in_y_is_not_temporary() {
        assert!(!matches_when_off_by(0, 9, 0, 0));
        assert!(!matches_when_off_by(0, -9, 0, 0));
    }

    #[test]
    fn rect_9px_off_in_width_is_not_temporary() {
        assert!(!matches_when_off_by(0, 0, 9, 0));
        assert!(!matches_when_off_by(0, 0, -9, 0));
    }

    #[test]
    fn rect_9px_off_in_height_is_not_temporary() {
        assert!(!matches_when_off_by(0, 0, 0, 9));
        assert!(!matches_when_off_by(0, 0, 0, -9));
    }

    #[test]
    fn negative_coordinates_are_compared_signed() {
        let temporary = TemporaryPlace {
            x: -1920,
            y: -300,
            ..TEMPORARY
        };
        let geo = SavedGeometry {
            x: -1925,
            y: -295,
            width: 960,
            height: 1040,
        };
        assert!(is_temporary_place(&geo, &temporary));
        assert!(!is_temporary_place(
            &SavedGeometry { x: 1920, ..geo },
            &temporary
        ));
    }

    #[test]
    fn missing_properties_never_match_a_real_window() {
        let missing = TemporaryPlace {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        let geo = SavedGeometry {
            x: 0,
            y: 0,
            width: 960,
            height: 1040,
        };
        assert!(!is_temporary_place(&geo, &missing));
    }

    const TEMPORARY_FILE: &str = r#"{"windowNumber":33669,"x":0,"y":33,"width":756,"height":859}"#;
    const WINDOW_NUMBER: isize = 33669;

    fn sized(width: u32, height: u32) -> SavedGeometry {
        SavedGeometry {
            x: 0,
            y: 33,
            width,
            height,
        }
    }

    fn is_file_size(width: u32, height: u32, scale_factor: f64) -> bool {
        let geo = sized(width, height);
        is_temporary_size(TEMPORARY_FILE, WINDOW_NUMBER, &geo, scale_factor)
    }

    #[test]
    fn exact_size_is_temporary() {
        assert!(is_file_size(756, 859, 1.0));
    }

    #[test]
    fn temporary_size_matches_at_another_position() {
        let geo = SavedGeometry {
            x: -1200,
            y: 500,
            ..sized(756, 859)
        };
        assert!(is_temporary_size(TEMPORARY_FILE, WINDOW_NUMBER, &geo, 1.0));
    }

    #[test]
    fn size_8px_off_is_temporary() {
        assert!(is_file_size(764, 867, 1.0));
        assert!(is_file_size(748, 851, 1.0));
    }

    #[test]
    fn size_9px_off_in_width_is_not_temporary() {
        assert!(!is_file_size(765, 859, 1.0));
        assert!(!is_file_size(747, 859, 1.0));
    }

    #[test]
    fn size_9px_off_in_height_is_not_temporary() {
        assert!(!is_file_size(756, 868, 1.0));
        assert!(!is_file_size(756, 850, 1.0));
    }

    #[test]
    fn scale_factor_applies_to_the_size_but_not_the_tolerance() {
        assert!(is_file_size(1512, 1718, 2.0));
        assert!(is_file_size(1520, 1710, 2.0));
        assert!(!is_file_size(1521, 1718, 2.0));
        assert!(!is_file_size(1512, 1709, 2.0));
        assert!(!is_file_size(756, 859, 2.0));
    }

    #[test]
    fn another_window_number_is_not_temporary() {
        let geo = sized(756, 859);
        assert!(!is_temporary_size(TEMPORARY_FILE, 33670, &geo, 1.0));
    }

    #[test]
    fn unusable_contents_are_not_temporary() {
        let geo = sized(756, 859);
        for contents in [
            "{}",
            "",
            "not json",
            r#"{"windowNumber":33669,"width":756"#,
            r#"{"windowNumber":33669,"width":"756","height":859}"#,
        ] {
            assert!(!is_temporary_size(contents, WINDOW_NUMBER, &geo, 1.0));
        }
    }
}
