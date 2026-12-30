pub mod calendar;
pub mod current;
#[cfg(any(windows, target_os = "macos", test))]
mod external_link;
pub mod grocery;
pub mod list;
pub mod open;
pub mod switch;
pub mod webview;
