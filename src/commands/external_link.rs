//! Chooses the browser for links the webview window hands to the host.

use crate::config::ConfigManager;
use crate::utils::browser::{is_system_default, open_url_in_browser};
use crate::utils::log::append_error;
use crate::utils::url::origin_of;
use anyhow::Result;

const SYSTEM_DEFAULT: &str = "default";

/// The config is read on every design link so an edit applies to the next click.
pub fn open_external_link(url: &str) -> Result<()> {
    open_link(
        url,
        || Ok(ConfigManager::new()?.get_design_browser().to_string()),
        |browser| open_url_in_browser(url, browser, false),
        append_error,
    )
}

fn open_link(
    url: &str,
    read_design_browser: impl FnOnce() -> Result<String>,
    open: impl Fn(&str) -> Result<()>,
    log: impl Fn(&str),
) -> Result<()> {
    let browser = choose_browser(url, read_design_browser, &log);
    if !is_system_default(&browser) {
        match open(&browser) {
            Ok(()) => return Ok(()),
            Err(e) => log(&format!(
                "designBrowser '{browser}' failed, using the system default browser: {e:#}"
            )),
        }
    }
    open(SYSTEM_DEFAULT)
}

fn choose_browser(
    url: &str,
    read_design_browser: impl FnOnce() -> Result<String>,
    log: impl Fn(&str),
) -> String {
    if !is_design_link(url) {
        return SYSTEM_DEFAULT.to_string();
    }
    read_design_browser().unwrap_or_else(|e| {
        log(&format!(
            "Could not read designBrowser, using the system default browser: {e:#}"
        ));
        SYSTEM_DEFAULT.to_string()
    })
}

/// Matches the links `assist ask-design` accepts.
fn is_design_link(url: &str) -> bool {
    if origin_of(url).as_deref() != Some("https://claude.ai") {
        return false;
    }
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let segments: Vec<&str> = path
        .strip_suffix('/')
        .unwrap_or(path)
        .split('/')
        .skip(3)
        .collect();
    match segments[..] {
        ["artifact", id] | ["code", "artifact", id] => is_artifact_id(id),
        _ => false,
    }
}

fn is_artifact_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use std::cell::RefCell;

    const DESIGN: &str = "https://claude.ai/artifact/Njpky9WApLNUMiK1HzskDW";

    struct Outcome {
        result: Result<()>,
        opened: Vec<String>,
        logged: Vec<String>,
    }

    fn open_with(url: &str, configured: Result<String>, failing: &[&str]) -> Outcome {
        let opened = RefCell::new(Vec::new());
        let logged = RefCell::new(Vec::new());
        let result = open_link(
            url,
            || configured,
            |browser| {
                opened.borrow_mut().push(browser.to_string());
                if failing.contains(&browser) {
                    Err(anyhow!("no such browser"))
                } else {
                    Ok(())
                }
            },
            |message| logged.borrow_mut().push(message.to_string()),
        );
        Outcome {
            result,
            opened: opened.into_inner(),
            logged: logged.into_inner(),
        }
    }

    #[test]
    fn artifact_urls_are_design_links() {
        for base in [
            "https://claude.ai/artifact/a_B-1",
            "https://claude.ai/code/artifact/0198c2f4-7d1e",
        ] {
            for suffix in ["", "/", "?v=2", "#top", "/?v=2#top", "?next=/a/b"] {
                let url = format!("{base}{suffix}");
                assert!(is_design_link(&url), "{url}");
            }
        }
    }

    #[test]
    fn other_urls_are_not_design_links() {
        for url in [
            "https://claude.ai",
            "https://claude.ai/",
            "https://claude.ai/code",
            "https://claude.ai/chat/abc",
            "https://claude.ai/artifact",
            "https://claude.ai/artifact/",
            "https://claude.ai/artifact//",
            "https://claude.ai/artifact/type/abc",
            "https://claude.ai/artifacts/abc",
            "https://claude.ai/chat?next=/artifact/abc",
            "https://claude.ai/artifact/a%20b",
            "https://claude.ai.example.com/artifact/abc",
            "https://claude.ai@example.com/artifact/abc",
            "https://example.com/https://claude.ai/artifact/abc",
            "https://notclaude.ai/artifact/abc",
            "https://www.claude.ai/artifact/abc",
            "http://claude.ai/artifact/abc",
            "ftp://claude.ai/artifact/abc",
            "claude.ai/artifact/abc",
        ] {
            assert!(!is_design_link(url), "{url}");
        }
    }

    #[test]
    fn design_link_opens_in_design_browser() {
        let outcome = open_with(DESIGN, Ok("firefox -P work".to_string()), &[]);
        assert!(outcome.result.is_ok());
        assert_eq!(outcome.opened, ["firefox -P work"]);
        assert!(outcome.logged.is_empty());
    }

    #[test]
    fn other_link_opens_in_system_default_without_reading_config() {
        let outcome = open_with(
            "https://claude.ai/chat/abc",
            Err(anyhow!("must not be read")),
            &[],
        );
        assert_eq!(outcome.opened, ["default"]);
        assert!(outcome.logged.is_empty());
    }

    #[test]
    fn unreadable_config_opens_in_system_default_and_logs() {
        let outcome = open_with(DESIGN, Err(anyhow!("bad yaml")), &[]);
        assert!(outcome.result.is_ok());
        assert_eq!(outcome.opened, ["default"]);
        assert_eq!(outcome.logged.len(), 1);
        assert!(outcome.logged[0].contains("bad yaml"));
    }

    #[test]
    fn failed_design_browser_falls_back_to_system_default_and_logs() {
        let outcome = open_with(DESIGN, Ok("nope".to_string()), &["nope"]);
        assert!(outcome.result.is_ok());
        assert_eq!(outcome.opened, ["nope", "default"]);
        assert_eq!(outcome.logged.len(), 1);
        assert!(outcome.logged[0].contains("'nope'"));
        assert!(outcome.logged[0].contains("no such browser"));
    }

    #[test]
    fn failed_system_default_is_reported_without_a_retry() {
        let outcome = open_with(DESIGN, Ok("default".to_string()), &["default"]);
        assert!(outcome.result.is_err());
        assert_eq!(outcome.opened, ["default"]);
    }
}
