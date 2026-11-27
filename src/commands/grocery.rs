use crate::config::{ConfigManager, PaprikaConfig};
use crate::paprika::{self, AisleGroup, GroceryCommand, GroceryList};
use anyhow::{Context, Result};
use colored::*;
use inquire::InquireError;
use std::fmt;

fn paprika_config(config_manager: &ConfigManager) -> Result<&PaprikaConfig> {
    config_manager
        .get_paprika_config()
        .context("Paprika is not configured: add a `paprika:` section to ~/.project-switch.yml")
}

fn run_and_save_token(
    config_manager: &mut ConfigManager,
    command: &GroceryCommand,
) -> Result<String> {
    let config = paprika_config(config_manager)?.clone();
    let output = paprika::run(&config, command)?;
    if let Some(token) = output.refreshed_token(&config) {
        config_manager.set_local_paprika_token(token)?;
    }
    Ok(output.stdout)
}

fn all_lists(config_manager: &mut ConfigManager) -> Result<Vec<GroceryList>> {
    let output = run_and_save_token(config_manager, &GroceryCommand::List)?;
    paprika::parse_lists(&output)
}

fn default_list_items(config_manager: &mut ConfigManager) -> Result<Vec<AisleGroup>> {
    Ok(paprika::default_list(all_lists(config_manager)?))
}

fn format_lists(lists: &[GroceryList]) -> String {
    let mut out = String::new();
    for list in lists {
        let marker = if list.default { " (default)" } else { "" };
        out.push_str(&format!("{}{marker}\n", list.name.bold()));
        if list.aisles.is_empty() {
            out.push_str("  (no items)\n");
        }
        for group in &list.aisles {
            out.push_str(&format!("  {}\n", group.aisle.to_uppercase().dimmed()));
            for item in &group.items {
                out.push_str(&format!("    - {}\n", item.name));
            }
        }
        out.push('\n');
    }
    out
}

pub fn execute(command: &GroceryCommand) -> Result<()> {
    let mut config_manager = ConfigManager::new()?;

    if *command == GroceryCommand::Auth {
        let config = config_manager
            .get_paprika_config()
            .cloned()
            .unwrap_or_default();
        let token = paprika::authenticate(&config)?;
        config_manager.set_local_paprika_token(&token)?;
        println!("{}", "Saved Paprika token to ~/.project-switch.yml".green());
        return Ok(());
    }

    if *command == GroceryCommand::List {
        print!("{}", format_lists(&all_lists(&mut config_manager)?));
        return Ok(());
    }

    print!("{}", run_and_save_token(&mut config_manager, command)?);
    Ok(())
}

pub fn launcher_add(args: Option<&str>) -> Option<GroceryCommand> {
    let item = args.map(str::trim).filter(|item| !item.is_empty())?;
    Some(GroceryCommand::Add {
        item: item.to_string(),
        list: None,
    })
}

pub fn run_with_loaded_config(command: &GroceryCommand) -> Result<String> {
    run_and_save_token(&mut ConfigManager::new()?, command)
}

pub fn apply_and_list(command: Option<&GroceryCommand>) -> Result<Vec<AisleGroup>> {
    let mut config_manager = ConfigManager::new()?;
    if let Some(command) = command {
        run_and_save_token(&mut config_manager, command)?;
    }
    default_list_items(&mut config_manager)
}

struct TerminalOption {
    label: String,
    item: String,
}

impl fmt::Display for TerminalOption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

fn terminal_options(groups: &[AisleGroup]) -> Vec<TerminalOption> {
    let width = groups
        .iter()
        .map(|g| g.aisle.chars().count())
        .max()
        .unwrap_or_default();
    groups
        .iter()
        .flat_map(|group| {
            let aisle = group.aisle.to_uppercase();
            group.items.iter().map(move |item| TerminalOption {
                label: format!("{aisle:<width$}  {}", item.name),
                item: item.name.clone(),
            })
        })
        .collect()
}

pub fn execute_from_launcher(config_manager: &mut ConfigManager, args: Option<&str>) -> Result<()> {
    if let Some(command) = launcher_add(args) {
        print!("{}", run_and_save_token(config_manager, &command)?);
        return Ok(());
    }

    let options = terminal_options(&default_list_items(config_manager)?);
    if options.is_empty() {
        println!("{}", "The default grocery list is empty".yellow());
        return Ok(());
    }
    let item = match inquire::Select::new("Remove from the default grocery list:", options).prompt()
    {
        Ok(option) => option.item,
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let remove = GroceryCommand::Remove { item, list: None };
    print!("{}", run_and_save_token(config_manager, &remove)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paprika::GroceryItem;

    fn item(name: &str) -> GroceryItem {
        GroceryItem {
            uid: name.to_string(),
            name: name.to_string(),
            ingredient: name.to_string(),
            quantity: String::new(),
            aisle: String::new(),
            order: 0,
        }
    }

    fn groups() -> Vec<AisleGroup> {
        vec![
            AisleGroup {
                aisle: "Dairy".to_string(),
                items: vec![item("milk"), item("butter")],
            },
            AisleGroup {
                aisle: "Other".to_string(),
                items: vec![item("nuggets")],
            },
        ]
    }

    #[test]
    fn terminal_options_are_prefixed_with_their_aisle_in_aisle_order() {
        let labels: Vec<String> = terminal_options(&groups())
            .into_iter()
            .map(|o| o.to_string())
            .collect();
        assert_eq!(labels, ["DAIRY  milk", "DAIRY  butter", "OTHER  nuggets"]);
        assert_eq!(terminal_options(&groups())[2].item, "nuggets");
    }

    #[test]
    fn list_output_groups_items_under_aisle_headings() {
        colored::control::set_override(false);
        let lists = [
            GroceryList {
                name: "Groceries".to_string(),
                default: true,
                aisles: groups(),
            },
            GroceryList {
                name: "Hardware".to_string(),
                default: false,
                aisles: vec![],
            },
        ];
        assert_eq!(
            format_lists(&lists),
            "Groceries (default)\n  DAIRY\n    - milk\n    - butter\n  OTHER\n    - nuggets\n\nHardware\n  (no items)\n\n"
        );
    }

    #[test]
    fn launcher_args_add_to_default_list() {
        assert_eq!(
            launcher_add(Some("oat milk ")),
            Some(GroceryCommand::Add {
                item: "oat milk".to_string(),
                list: None,
            })
        );
    }

    #[test]
    fn launcher_without_args_shows_list() {
        assert_eq!(launcher_add(None), None);
        assert_eq!(launcher_add(Some("  ")), None);
    }
}
