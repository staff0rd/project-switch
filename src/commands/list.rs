use crate::config::{BrowserOption, CommandBrowser, ConfigManager, ProjectCommand};
use crate::launcher::key_combo::KeyCombo;
use crate::launcher::{
    encode_url_args, eval_calc_input, filter_items, get_path_entries, is_file_path, merge_args,
    order_recent_keys, resolve_item, strip_ansi_codes, CalcResult, ListItem, ListItemKind,
};
use crate::synergy;
use crate::utils::browser;
use crate::utils::shortcuts;
use crate::utils::url::is_url;
use anyhow::Result;
use colored::*;
use inquire::Autocomplete;
use std::collections::{HashMap, HashSet};

const PATH_PREFIX: &str = "[path] ";

fn get_file_suggestions(input: &str) -> Vec<String> {
    let entries = get_path_entries(input);
    entries
        .into_iter()
        .map(|entry| {
            if entry.is_dir {
                format!("{}{}", PATH_PREFIX.cyan(), entry.full_path.bold().cyan())
            } else {
                format!("{}{}", PATH_PREFIX.cyan(), entry.full_path)
            }
        })
        .collect()
}

const APP_PREFIX: &str = "[app] ";
const GROCERY_KEY: &str = "grocery";

fn format_suggestion(item: &ListItem) -> String {
    match &item.kind {
        ListItemKind::Command
        | ListItemKind::Switch
        | ListItemKind::Grocery
        | ListItemKind::Synergy(_) => {
            let truncated = if item.display_detail.len() > 60 {
                format!("{}...", &item.display_detail[..57])
            } else {
                item.display_detail.clone()
            };
            format!("{} → {}", item.key.green().bold(), truncated.bright_blue())
        }
        ListItemKind::Shortcut { .. } => {
            format!("{}{}", APP_PREFIX.cyan(), item.key.yellow())
        }
    }
}

#[derive(Clone)]
struct ListAutocomplete {
    items: Vec<ListItem>,
    recent_keys: Vec<String>,
}

impl ListAutocomplete {
    fn matching_suggestions(&self, keyword: &str) -> Vec<String> {
        if keyword.is_empty() && !self.recent_keys.is_empty() {
            let ordered = order_recent_keys(&self.recent_keys, &self.items);
            let recent: Vec<String> = ordered
                .iter()
                .filter_map(|key| {
                    // Known list item
                    if let Some(item) = self.items.iter().find(|item| item.key == *key) {
                        return Some(format_suggestion(item));
                    }
                    // Calculator expression
                    if let Some(expr) = key.strip_prefix('=') {
                        if let CalcResult::Ok(value) = eval_calc_input(expr.trim()) {
                            return Some(format!("{}", format!("{} -> {}", key, value).green()));
                        }
                        return None;
                    }
                    // File path
                    if is_file_path(key) {
                        return Some(format!("{}{}", PATH_PREFIX.cyan(), key));
                    }
                    None
                })
                .collect();
            if !recent.is_empty() {
                return recent;
            }
        }
        filter_items(&self.items, keyword)
            .into_iter()
            .map(format_suggestion)
            .collect()
    }
}

impl Autocomplete for ListAutocomplete {
    fn get_suggestions(&mut self, input: &str) -> Result<Vec<String>, inquire::CustomUserError> {
        // Calculator mode: show result as a suggestion
        if let Some(expr) = input.strip_prefix('=') {
            if expr.trim().is_empty() {
                return Ok(vec![format!(
                    "{}",
                    "Type a math expression (e.g. =5+1)".dimmed()
                )]);
            }
            return Ok(match eval_calc_input(expr) {
                CalcResult::Ok(display) => {
                    vec![format!("{}", format!("= {}", display).bold().green())]
                }
                CalcResult::Incomplete(partial) => {
                    vec![format!("{}", format!("= {}...", partial).dimmed())]
                }
                CalcResult::Invalid => vec![format!("{}", "Invalid expression".red())],
            });
        }

        if is_file_path(input) {
            return Ok(get_file_suggestions(input));
        }

        let keyword = input.split_whitespace().next().unwrap_or(input);
        let has_space = input.contains(' ');

        let suggestions: Vec<String> = if has_space {
            // Check for exact match on the keyword part
            let exact_match = self
                .items
                .iter()
                .find(|item| item.key.to_lowercase() == keyword.to_lowercase());

            if let Some(matched) = exact_match {
                vec![format_suggestion(matched)]
            } else {
                self.matching_suggestions(keyword)
            }
        } else {
            self.matching_suggestions(keyword)
        };

        Ok(suggestions)
    }

    fn get_completion(
        &mut self,
        input: &str,
        highlighted_suggestion: Option<String>,
    ) -> Result<inquire::autocompletion::Replacement, inquire::CustomUserError> {
        if let Some(suggestion) = highlighted_suggestion {
            let clean = strip_ansi_codes(&suggestion);
            // Expression recent format: "=expr -> result"
            if clean.starts_with('=') {
                if let Some(arrow_pos) = clean.find(" -> ") {
                    return Ok(Some(clean[..arrow_pos].to_string()));
                }
            }
            // File path format: "[path] full\path\" or "[path] full\path\file"
            if let Some(full_path) = clean.strip_prefix(PATH_PREFIX) {
                if is_file_path(full_path) {
                    return Ok(Some(full_path.to_string()));
                }
            }
            // Command format: "key → url"
            if let Some(arrow_pos) = clean.find(" → ") {
                return Ok(Some(clean[..arrow_pos].trim().to_string()));
            }
            // Shortcut format: "[app] Name"
            if let Some(rest) = clean.strip_prefix(APP_PREFIX) {
                return Ok(Some(rest.to_string()));
            }
        }
        Ok(Some(input.to_string()))
    }
}

/// Label for the active selection — includes the nested project when set.
pub fn selection_display_name(config_manager: &ConfigManager) -> String {
    match config_manager.resolve_current() {
        Some((client, _, Some((project, _)))) => format!("{} / {}", client, project),
        Some((client, _, None)) => client.clone(),
        None => "global".to_string(),
    }
}

/// Load only command items from config (fast — no filesystem scanning).
/// Effective command set precedence when a project is active:
/// project > client > global.
fn load_command_items(config_manager: &ConfigManager) -> (Vec<ProjectCommand>, Vec<ListItem>) {
    let resolved = config_manager.resolve_current();

    let mut all_commands = Vec::new();
    if let Some((_, _, Some((_, project)))) = &resolved {
        if let Some(project_commands) = &project.commands {
            all_commands.extend(project_commands.iter().cloned());
        }
    }
    if let Some((_, client, _)) = &resolved {
        if let Some(client_commands) = &client.commands {
            all_commands.extend(client_commands.iter().cloned());
        }
    }
    if let Some(global_commands) = config_manager.get_global_commands() {
        all_commands.extend(global_commands.iter().cloned());
    }
    let mut seen_keys = HashSet::new();
    all_commands.retain(|cmd| seen_keys.insert(cmd.key.clone()));
    let hotkeys = bind_hotkeys_first_wins(&all_commands);
    all_commands.sort_by(|a, b| a.key.cmp(&b.key));

    let builtin_switch = ListItem {
        key: "switch".to_string(),
        display_detail: selection_display_name(config_manager),
        kind: ListItemKind::Switch,
        pinned: false,
        hotkey: None,
    };

    let builtin_grocery = config_manager.get_paprika_config().map(|_| ListItem {
        key: GROCERY_KEY.to_string(),
        display_detail: "Paprika grocery list".to_string(),
        kind: ListItemKind::Grocery,
        pinned: false,
        hotkey: None,
    });

    let all_items: Vec<ListItem> = std::iter::once(builtin_switch)
        .chain(builtin_grocery)
        .chain(builtin_synergy(synergy::is_installed(), &all_commands))
        .chain(all_commands.iter().map(|cmd| {
            ListItem {
                key: cmd.key.clone(),
                display_detail: cmd
                    .url
                    .clone()
                    .or_else(|| cmd.command.clone())
                    .unwrap_or_default(),
                kind: ListItemKind::Command,
                pinned: cmd.pinned,
                hotkey: hotkeys.get(&cmd.key).copied(),
            }
        }))
        .collect();

    (all_commands, all_items)
}

fn builtin_synergy(installed: bool, commands: &[ProjectCommand]) -> Option<ListItem> {
    let overridden = commands
        .iter()
        .any(|cmd| cmd.key.eq_ignore_ascii_case(synergy::KEY));
    (installed && !overridden).then(|| synergy::list_item(None))
}

fn bind_hotkeys_first_wins(commands_by_precedence: &[ProjectCommand]) -> HashMap<String, KeyCombo> {
    let mut bound = HashSet::new();
    commands_by_precedence
        .iter()
        .filter_map(|cmd| Some((cmd.key.clone(), cmd.key_combo()?)))
        .filter(|(_, combo)| bound.insert(*combo))
        .collect()
}

/// Collect shortcut items from the filesystem.
fn collect_shortcut_items(extra_paths: &[String], exclude: &[String]) -> Vec<ListItem> {
    shortcuts::collect_shortcuts(extra_paths, exclude)
        .into_iter()
        .map(|entry| ListItem {
            key: entry.name,
            display_detail: entry.path.display().to_string(),
            kind: ListItemKind::Shortcut {
                path: entry.path.display().to_string(),
            },
            pinned: false,
            hotkey: None,
        })
        .collect()
}

pub enum BrowserPick {
    Prompt,
    First,
    Chosen(String),
}

fn choose_browser(
    command_key: &str,
    browser: &CommandBrowser,
    pick: &BrowserPick,
) -> Result<String> {
    let options = match (pick, browser.choices()) {
        (BrowserPick::Chosen(value), _) => return Ok(value.clone()),
        (BrowserPick::Prompt, Some(options)) => {
            crate::browser_choice::ordered(command_key, options)
        }
        _ => return Ok(browser.first_value().to_string()),
    };
    let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
    let label = inquire::Select::new("Open with:", labels).prompt()?;
    crate::browser_choice::record(command_key, label).ok();
    Ok(options
        .iter()
        .find(|o| o.label == label)
        .map_or_else(|| browser.first_value(), |o| o.value.as_str())
        .to_string())
}

pub fn browser_choices(key: &str) -> Result<Option<Vec<BrowserOption>>> {
    let config_manager = ConfigManager::new()?;
    let (commands, _) = load_command_items(&config_manager);
    Ok(commands
        .into_iter()
        .find(|cmd| cmd.key.eq_ignore_ascii_case(key))
        .filter(|cmd| cmd.command.is_none() && !cmd.webview)
        .and_then(|cmd| {
            let options = cmd.browser.as_ref()?.choices()?;
            Some(crate::browser_choice::ordered(&cmd.key, options))
        }))
}

pub fn load_items(config_manager: &ConfigManager) -> (Vec<ProjectCommand>, Vec<ListItem>) {
    let (all_commands, mut all_items) = load_command_items(config_manager);

    let shortcuts_config = config_manager.get_shortcuts_config();
    if shortcuts_config.enabled {
        let extra_paths = shortcuts_config.extra_paths.unwrap_or_default();
        let exclude = shortcuts_config.exclude.unwrap_or_default();
        all_items.extend(collect_shortcut_items(&extra_paths, &exclude));
    }

    (all_commands, all_items)
}

/// Execute an action from the GUI launcher. Called when user presses Enter.
/// Takes the raw input text from the GUI and dispatches the appropriate action.
pub fn execute_action(input: &str, browser_pick: BrowserPick) -> Result<()> {
    let config_manager = ConfigManager::new()?;
    let (commands, items) = load_items(&config_manager);
    execute_loaded(config_manager, &commands, &items, input, browser_pick)
}

fn execute_loaded(
    mut config_manager: ConfigManager,
    commands: &[ProjectCommand],
    items: &[ListItem],
    input: &str,
    browser_pick: BrowserPick,
) -> Result<()> {
    let resolved = config_manager.resolve_current();
    let scope_browser: Option<String> = resolved.as_ref().and_then(|(_, client, project)| {
        project
            .as_ref()
            .and_then(|(_, p)| p.browser.clone())
            .or_else(|| client.browser.clone())
    });

    // File path mode
    if is_file_path(input) {
        let path = std::path::Path::new(input);
        if path.exists() {
            crate::history::record(input).ok();
            browser::launch_shortcut(input, false)?;
            return Ok(());
        } else {
            anyhow::bail!("Path does not exist: '{}'", input);
        }
    }

    let keyword = input.split_whitespace().next().unwrap_or(input);

    match resolve_item(items, input) {
        Some((item, args)) => {
            crate::history::record(&item.key).ok();
            match &item.kind {
                ListItemKind::Shortcut { path } => {
                    browser::launch_shortcut(path, false)?;
                }
                // Run the prompt in-process rather than spawning a nested
                // process just to re-enter this binary.
                ListItemKind::Switch => {
                    crate::commands::switch::execute()?;
                }
                ListItemKind::Grocery => {
                    crate::commands::grocery::execute_from_launcher(
                        &mut config_manager,
                        args.as_deref(),
                    )?;
                }
                ListItemKind::Synergy(shown) => {
                    if let Some(shown) = shown {
                        synergy::apply(shown.action())?;
                    }
                }
                ListItemKind::Command => {
                    let selected_command = commands
                        .iter()
                        .find(|cmd| cmd.key.to_lowercase() == item.key.to_lowercase())
                        .ok_or_else(|| anyhow::anyhow!("Command '{}' not found", item.key))?;

                    if selected_command.webview {
                        let url = selected_command.url.as_ref().ok_or_else(|| {
                            anyhow::anyhow!(
                                "Command '{}' has 'webview: true' but no 'url' configured",
                                selected_command.key
                            )
                        })?;
                        return crate::commands::webview::summon_or_open(
                            url,
                            config_manager.get_monitor(),
                            Some(&selected_command.key),
                            selected_command.navigate,
                            selected_command.maximized,
                        );
                    }

                    if let Some(ref cmd_str) = selected_command.command {
                        let final_args =
                            merge_args(selected_command.args.as_deref(), args.as_deref());
                        browser::open_command_with_args(
                            cmd_str,
                            None,
                            final_args.as_deref(),
                            false,
                        )?;
                    } else {
                        let url = selected_command.url.as_ref().ok_or_else(|| {
                            anyhow::anyhow!(
                                "Command '{}' has neither 'url' nor 'command' configured",
                                selected_command.key
                            )
                        })?;

                        let command_browser = selected_command
                            .browser
                            .as_ref()
                            .map(|b| choose_browser(&selected_command.key, b, &browser_pick))
                            .transpose()?;
                        let resolved_browser = command_browser
                            .as_deref()
                            .or(scope_browser.as_deref())
                            .or_else(|| Some(config_manager.get_default_browser()));

                        let effective_browser;
                        let browser_arg = match resolved_browser {
                            Some(b) => {
                                let b = match selected_command.args.as_deref() {
                                    Some(a) => {
                                        effective_browser = format!("{} {}", b, a);
                                        effective_browser.as_str()
                                    }
                                    None => b,
                                };
                                Some(b)
                            }
                            None => None,
                        };

                        let final_url;
                        let effective_url = if browser_arg.is_some() {
                            if let Some(ref user_args) = args {
                                final_url = encode_url_args(url, user_args);
                                &final_url
                            } else {
                                url
                            }
                        } else {
                            url
                        };

                        let final_args = if browser_arg.is_some() {
                            None
                        } else {
                            merge_args(selected_command.args.as_deref(), args.as_deref())
                        };

                        browser::open_command_with_args(
                            effective_url,
                            browser_arg,
                            final_args.as_deref(),
                            false,
                        )?;
                    }
                }
            }
        }
        None => {
            if is_url(keyword) {
                let url = if keyword.starts_with("http://") || keyword.starts_with("https://") {
                    keyword.to_string()
                } else {
                    format!("https://{}", keyword)
                };
                let browser_name = scope_browser
                    .as_deref()
                    .unwrap_or_else(|| config_manager.get_default_browser());
                return browser::open_url_in_browser(&url, browser_name, false);
            }
            anyhow::bail!("No command found matching '{}'", keyword);
        }
    }

    Ok(())
}

pub fn execute_gui(monitor: Option<u32>) -> Result<()> {
    let config_manager = ConfigManager::new()?;
    let display_name = selection_display_name(&config_manager);

    // Load commands only (fast) — shortcuts are deferred to a background thread
    let (_, command_items) = load_command_items(&config_manager);

    // Spawn async shortcut collection so the window can open immediately
    let shortcuts_config = config_manager.get_shortcuts_config();
    let shortcut_rx = if shortcuts_config.enabled {
        let (tx, rx) = std::sync::mpsc::channel();
        let extra_paths = shortcuts_config.extra_paths.unwrap_or_default();
        let exclude = shortcuts_config.exclude.unwrap_or_default();
        std::thread::spawn(move || {
            let _ = tx.send(collect_shortcut_items(&extra_paths, &exclude));
        });
        Some(rx)
    } else {
        None
    };

    let recent_keys = crate::history::load();
    let mut state = crate::ui::WindowState::new(command_items, recent_keys);
    state.restore_calendar(crate::calendar::cache::load());
    state.show();
    state.check_synergy(synergy::status);

    eframe::run_native(
        "project-switch",
        crate::ui::launcher_options(true, monitor),
        Box::new(move |cc| {
            crate::ui::apply_launcher_style(&cc.egui_ctx);
            if let Some(n) = monitor {
                crate::ui::place_on_monitor(cc, n);
            }
            Ok(Box::new(crate::ui::LauncherApp::new(
                state,
                display_name,
                shortcut_rx,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("GUI error: {}", e))
}

pub fn execute(_debug: bool) -> Result<()> {
    let config_manager = ConfigManager::new()?;

    let display_name_owned = selection_display_name(&config_manager);
    let display_name = display_name_owned.as_str();

    let (commands, mut all_items) = load_items(&config_manager);
    if synergy::is_listed(&all_items) {
        if let Ok(status) = synergy::status() {
            synergy::set_status(&mut all_items, status);
        }
    }

    if all_items.is_empty() {
        println!(
            "{}",
            format!(
                "No openable items found in client '{}' or global commands",
                display_name
            )
            .yellow()
        );
        println!("{}", "Edit ~/.project-switch.yml to add commands.".blue());
        return Ok(());
    }

    let recent_keys = crate::history::load();
    let autocomplete = ListAutocomplete {
        items: all_items.clone(),
        recent_keys,
    };

    let user_input = inquire::Text::new(&format!(
        "Enter command (with optional arguments) for '{}':",
        display_name
    ))
    .with_autocomplete(autocomplete)
    .prompt()?;

    // Calculator mode: input starting with '=' evaluates a math expression
    if let Some(expr) = user_input.strip_prefix('=') {
        match eval_calc_input(expr) {
            CalcResult::Ok(display) => {
                crate::history::record(&user_input).ok();
                println!("{}", format!("= {}", display).bold().green());
                return Ok(());
            }
            CalcResult::Incomplete(partial) => {
                println!("{}", format!("= {}...", partial).dimmed());
                return Ok(());
            }
            CalcResult::Invalid => {
                println!("{}", "invalid expression".dimmed());
                return Ok(());
            }
        }
    }

    // Clean the input (strip ANSI codes from inquire's colored output)
    let cleaned_input = {
        let stripped = strip_ansi_codes(&user_input);
        if let Some(arrow_pos) = stripped.find(" → ") {
            stripped[..arrow_pos].trim().to_string()
        } else if let Some(rest) = stripped.strip_prefix(APP_PREFIX) {
            rest.to_string()
        } else if let Some(rest) = stripped.strip_prefix(PATH_PREFIX) {
            rest.to_string()
        } else {
            stripped
        }
    };

    execute_loaded(
        config_manager,
        &commands,
        &all_items,
        &cleaned_input,
        BrowserPick::Prompt,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::make_manager;

    fn builtin_switch(config_manager: &ConfigManager) -> ListItem {
        let (_, items) = load_items(config_manager);
        items
            .into_iter()
            .find(|item| item.key == "switch")
            .expect("built-in switch item missing")
    }

    #[test]
    fn builtin_switch_present_without_config_entry() {
        let cm = make_manager(
            "\
shortcuts:
  enabled: false
global:
- key: git
  url: https://x
",
        );
        let item = builtin_switch(&cm);
        assert_eq!(item.kind, ListItemKind::Switch);
        assert!(!item.pinned);
    }

    #[test]
    fn builtin_switch_detail_shows_client_and_project() {
        let cm = make_manager(
            "\
shortcuts:
  enabled: false
currentClient: apm
currentProject: web
clients:
- name: apm
  projects:
  - name: web
",
        );
        assert_eq!(builtin_switch(&cm).display_detail, "apm / web");
    }

    #[test]
    fn builtin_switch_detail_shows_client_only() {
        let cm = make_manager(
            "\
shortcuts:
  enabled: false
currentClient: apm
clients:
- name: apm
",
        );
        assert_eq!(builtin_switch(&cm).display_detail, "apm");
    }

    #[test]
    fn config_switch_invocation_is_ordinary_command() {
        let cm = make_manager(
            "\
shortcuts:
  enabled: false
global:
- key: reswitch
  command: project-switch.exe switch
",
        );
        let (_, items) = load_items(&cm);
        let item = items.iter().find(|item| item.key == "reswitch").unwrap();
        assert_eq!(item.kind, ListItemKind::Command);
    }

    fn has_grocery(yaml: &str) -> bool {
        let (_, items) = load_items(&make_manager(yaml));
        items
            .iter()
            .any(|item| item.key == GROCERY_KEY && item.kind == ListItemKind::Grocery)
    }

    #[test]
    fn grocery_item_present_only_when_paprika_configured() {
        assert!(!has_grocery("shortcuts:\n  enabled: false\n"));
        assert!(has_grocery("shortcuts:\n  enabled: false\npaprika:\n"));
        assert!(has_grocery(
            "shortcuts:\n  enabled: false\npaprika:\n  image: my/paprika\n"
        ));
    }

    #[test]
    fn synergy_item_needs_synergy_and_yields_to_a_config_command() {
        let (commands, _) = load_items(&make_manager(
            "shortcuts:\n  enabled: false\nglobal:\n- key: synergy\n  command: synergy.exe\n",
        ));
        assert_eq!(builtin_synergy(true, &[]), Some(synergy::list_item(None)));
        assert_eq!(builtin_synergy(false, &[]), None);
        assert_eq!(builtin_synergy(true, &commands), None);
    }

    #[test]
    fn terminal_suggestion_shows_synergy_status() {
        let item = synergy::list_item(Some(synergy::Status::Sharing));
        assert_eq!(
            strip_ansi_codes(&format_suggestion(&item)),
            "synergy → sharing, Enter to pause"
        );
    }

    #[test]
    fn config_calendar_command_is_not_shadowed() {
        let (_, items) = load_items(&make_manager(
            "shortcuts:\n  enabled: false\nglobal:\n- key: calendar\n  url: https://calendar.google.com\n",
        ));
        let (item, _) = resolve_item(&items, "calendar").unwrap();
        assert_eq!(item.kind, ListItemKind::Command);
        assert_eq!(item.display_detail, "https://calendar.google.com");
    }

    #[test]
    fn grocery_with_item_dispatches_add() {
        let (_, items) = load_items(&make_manager("shortcuts:\n  enabled: false\npaprika:\n"));
        let (item, args) = resolve_item(&items, "grocery oat milk").unwrap();
        assert_eq!(item.kind, ListItemKind::Grocery);
        assert_eq!(
            crate::commands::grocery::launcher_add(args.as_deref()),
            Some(crate::paprika::GroceryCommand::Add {
                item: "oat milk".to_string(),
                list: None,
            })
        );

        let (item, args) = resolve_item(&items, "grocery").unwrap();
        assert_eq!(item.kind, ListItemKind::Grocery);
        assert_eq!(
            crate::commands::grocery::launcher_add(args.as_deref()),
            None
        );
    }

    #[test]
    fn builtin_switch_detail_falls_back_to_global() {
        let cm = make_manager("shortcuts:\n  enabled: false\n");
        assert_eq!(builtin_switch(&cm).display_detail, "global");
    }

    fn item_hotkey(items: &[ListItem], key: &str) -> Option<String> {
        items
            .iter()
            .find(|item| item.key == key)
            .unwrap()
            .hotkey
            .map(|combo| combo.to_string())
    }

    #[test]
    fn command_items_carry_parsed_hotkey() {
        let cm = make_manager(
            "\
shortcuts:
  enabled: false
global:
- key: assist
  url: https://x
  hotkey: alt+a
- key: git
  url: https://y
",
        );
        let (_, items) = load_items(&cm);
        assert_eq!(item_hotkey(&items, "assist").as_deref(), Some("Alt+A"));
        assert_eq!(item_hotkey(&items, "git"), None);
    }

    #[test]
    fn more_specific_level_wins_shared_hotkey() {
        let cm = make_manager(
            "\
shortcuts:
  enabled: false
currentClient: apm
currentProject: web
global:
- key: a-global
  url: https://g
  hotkey: alt+a
- key: b-global
  url: https://g
  hotkey: alt+b
clients:
- name: apm
  commands:
  - key: b-client
    url: https://c
    hotkey: alt+b
  projects:
  - name: web
    commands:
    - key: z-project
      url: https://p
      hotkey: alt+a
",
        );
        let (_, items) = load_items(&cm);
        assert_eq!(item_hotkey(&items, "z-project").as_deref(), Some("Alt+A"));
        assert_eq!(item_hotkey(&items, "a-global"), None);
        assert_eq!(item_hotkey(&items, "b-client").as_deref(), Some("Alt+B"));
        assert_eq!(item_hotkey(&items, "b-global"), None);
    }

    #[test]
    fn overridden_command_drops_less_specific_hotkey() {
        let cm = make_manager(
            "\
shortcuts:
  enabled: false
currentClient: apm
global:
- key: assist
  url: https://g
  hotkey: alt+a
clients:
- name: apm
  commands:
  - key: assist
    url: https://c
",
        );
        let (_, items) = load_items(&cm);
        assert_eq!(item_hotkey(&items, "assist"), None);
    }
}
