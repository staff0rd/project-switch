use crate::config::PaprikaConfig;
use anyhow::{Context, Result};
use clap::Subcommand;
use serde::Deserialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub const DEFAULT_IMAGE: &str = "ghcr.io/staff0rd/paprika";
pub const AUTH_HINT: &str =
    "Paprika needs a login: run `project-switch grocery auth` in a terminal";
const CONTAINER_HOME: &str = "/home/paprika";
const HOST_USER_HOME: &str = "/tmp/paprika";
const HOST_USER_WORKDIR: &str = "/tmp";
const TOKEN_FILE: &str = "token";
const PROMPT_WITHOUT_TTY_ERROR: &str = "credentials not provided";
const LOGIN_FAILED_ERROR: &str = "login failed";
const EMAIL_PROMPT: &str = "Paprika email: ";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stdin {
    Closed,
    Piped,
    Terminal,
}

struct Credentials<'a> {
    email: &'a str,
    password: &'a str,
}

impl Credentials<'_> {
    fn stdin_payload(&self) -> String {
        format!("{}\n{}\n", self.email, self.password)
    }
}

fn credentials(config: &PaprikaConfig) -> Option<Credentials<'_>> {
    let email = config
        .email
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())?;
    let password = config.password.as_deref().filter(|p| !p.is_empty())?;
    Some(Credentials { email, password })
}

#[derive(Debug)]
pub struct RunOutput {
    pub stdout: String,
    token: Option<String>,
}

impl RunOutput {
    pub fn refreshed_token(&self, config: &PaprikaConfig) -> Option<&str> {
        let token = self.token.as_deref()?;
        (configured_token(config).ok() != Some(token)).then_some(token)
    }
}

#[derive(Debug, Clone, PartialEq, Subcommand)]
pub enum GroceryCommand {
    #[command(about = "Log in to Paprika and save the token to ~/.project-switch.yml")]
    Auth,
    #[command(about = "Show unpurchased items on every grocery list")]
    List,
    #[command(about = "Add an item to the default grocery list")]
    Add {
        item: String,
        #[arg(long, help = "Grocery list name (case-insensitive)")]
        list: Option<String>,
    },
    #[command(about = "Remove an item from the default grocery list")]
    Remove {
        #[arg(required_unless_present = "uid")]
        item: Option<String>,
        #[arg(long, help = "Grocery list name (case-insensitive)")]
        list: Option<String>,
        #[arg(
            long,
            num_args = 1..,
            conflicts_with_all = ["item", "list"],
            help = "Remove unpurchased items by uid, on any list"
        )]
        uid: Vec<String>,
    },
}

impl GroceryCommand {
    fn container_args(&self) -> Vec<String> {
        let (name, item, list) = match self {
            GroceryCommand::Auth => ("auth", None, None),
            GroceryCommand::List => ("list", None, None),
            GroceryCommand::Add { item, list } => ("add", Some(item), list.as_ref()),
            GroceryCommand::Remove { item, list, .. } => ("remove", item.as_ref(), list.as_ref()),
        };
        let mut args = vec![name.to_string()];
        match self {
            GroceryCommand::List => args.push("--json".to_string()),
            GroceryCommand::Remove { uid, .. } if !uid.is_empty() => {
                args.push("--uid".to_string());
                args.extend(uid.iter().cloned());
            }
            _ => {}
        }
        args.extend(item.cloned());
        if let Some(list) = list {
            args.extend(["--list".to_string(), list.clone()]);
        }
        args
    }
}

fn image(config: &PaprikaConfig) -> &str {
    config.image.as_deref().unwrap_or(DEFAULT_IMAGE)
}

fn docker_args(
    image: &str,
    token_dir: &Path,
    user: Option<&str>,
    command: &GroceryCommand,
    stdin: Stdin,
) -> Vec<String> {
    let mut args = vec!["run".to_string(), "--rm".to_string()];
    match stdin {
        Stdin::Closed => {}
        Stdin::Piped => args.push("-i".to_string()),
        Stdin::Terminal => args.push("-it".to_string()),
    }
    let home = match user {
        Some(user) => {
            args.extend([
                "--user".to_string(),
                user.to_string(),
                "-e".to_string(),
                format!("HOME={HOST_USER_HOME}"),
                "-w".to_string(),
                HOST_USER_WORKDIR.to_string(),
            ]);
            HOST_USER_HOME
        }
        None => CONTAINER_HOME,
    };
    args.push("--mount".to_string());
    args.push(format!(
        "type=bind,src={},dst={home}/.paprika",
        token_dir.display()
    ));
    args.push(image.to_string());
    args.extend(command.container_args());
    args
}

struct TokenDir {
    path: PathBuf,
}

impl TokenDir {
    fn create() -> Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "project-switch-paprika-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir(&path)
            .with_context(|| format!("Failed to create temp dir: {}", path.display()))?;
        Ok(Self { path })
    }

    fn token_path(&self) -> PathBuf {
        self.path.join(TOKEN_FILE)
    }

    #[cfg(unix)]
    fn owner(&self) -> Option<String> {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(&self.path).ok()?;
        Some(format!("{}:{}", meta.uid(), meta.gid()))
    }

    #[cfg(not(unix))]
    fn owner(&self) -> Option<String> {
        None
    }

    fn docker_command(
        &self,
        config: &PaprikaConfig,
        command: &GroceryCommand,
        stdin: Stdin,
    ) -> Command {
        let mut docker = Command::new("docker");
        docker.args(docker_args(
            image(config),
            &self.path,
            self.owner().as_deref(),
            command,
            stdin,
        ));
        docker
    }

    fn saved_token(&self) -> Option<String> {
        let token = fs::read_to_string(self.token_path()).ok()?;
        let token = token.trim();
        (!token.is_empty()).then(|| token.to_string())
    }

    fn run_with_credentials(
        &self,
        config: &PaprikaConfig,
        command: &GroceryCommand,
        credentials: &Credentials,
    ) -> Result<String> {
        let output = piped_output(
            self.docker_command(config, command, Stdin::Piped),
            &credentials.stdin_payload(),
        )?;
        interpret(&output, true)
    }
}

impl Drop for TokenDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn docker_spawn_error(e: std::io::Error) -> anyhow::Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        anyhow::anyhow!("Docker not found: install Docker and make sure `docker` is on PATH")
    } else {
        anyhow::anyhow!("Failed to run docker: {e}")
    }
}

fn configured_token(config: &PaprikaConfig) -> Result<&str> {
    config
        .token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .context(AUTH_HINT)
}

fn piped_output(mut docker: Command, input: &str) -> Result<Output> {
    let mut child = docker
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(docker_spawn_error)?;
    if let Some(mut stdin) = child.stdin.take() {
        match stdin.write_all(input.as_bytes()) {
            Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => {
                return Err(e).context("Failed to send Paprika credentials to docker");
            }
            _ => {}
        }
    }
    child
        .wait_with_output()
        .context("Failed to wait for the Paprika container")
}

fn interpret_output(
    success: bool,
    stdout: &str,
    stderr: &str,
    has_credentials: bool,
) -> Result<String> {
    if success {
        return Ok(stdout
            .strip_prefix(EMAIL_PROMPT)
            .unwrap_or(stdout)
            .to_string());
    }
    let stderr = stderr.trim();
    if has_credentials && stderr.contains(LOGIN_FAILED_ERROR) {
        anyhow::bail!(
            "Paprika rejected paprika.email/paprika.password in ~/.project-switch.yml: {stderr}"
        );
    }
    if stderr.contains(PROMPT_WITHOUT_TTY_ERROR) {
        anyhow::bail!(AUTH_HINT);
    }
    if stderr.is_empty() {
        anyhow::bail!("Paprika container failed with no error output");
    }
    anyhow::bail!("{stderr}")
}

fn interpret(output: &Output, has_credentials: bool) -> Result<String> {
    interpret_output(
        output.status.success(),
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
        has_credentials,
    )
}

pub fn run(config: &PaprikaConfig, command: &GroceryCommand) -> Result<RunOutput> {
    let credentials = credentials(config);
    let token = match &credentials {
        Some(_) => configured_token(config).ok(),
        None => Some(configured_token(config)?),
    };
    let dir = TokenDir::create()?;
    if let Some(token) = token {
        fs::write(dir.token_path(), token).context("Failed to write Paprika token to temp dir")?;
    }
    let stdout = match &credentials {
        Some(credentials) => dir.run_with_credentials(config, command, credentials)?,
        None => {
            let output = dir
                .docker_command(config, command, Stdin::Closed)
                .stdin(Stdio::null())
                .output()
                .map_err(docker_spawn_error)?;
            interpret(&output, false)?
        }
    };
    Ok(RunOutput {
        stdout,
        token: dir.saved_token(),
    })
}

pub const OTHER_AISLE: &str = "Other";

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GroceryItem {
    pub uid: String,
    pub name: String,
    #[serde(default)]
    pub ingredient: String,
    #[serde(default)]
    pub quantity: String,
    #[serde(default)]
    pub aisle: String,
    #[serde(default, rename = "order_flag")]
    pub order: i64,
}

impl GroceryItem {
    fn quantity_prefix(&self) -> &str {
        let quantity = self.quantity.trim();
        match self.name.trim().strip_prefix(quantity) {
            Some(rest) if rest.is_empty() || rest.starts_with(char::is_whitespace) => quantity,
            _ => "",
        }
    }

    fn description(&self) -> &str {
        self.name.trim()[self.quantity_prefix().len()..].trim()
    }

    fn merge_key(&self) -> (String, String) {
        (
            self.ingredient.trim().to_lowercase(),
            self.description().to_lowercase(),
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroceryEntry {
    pub name: String,
    pub uids: Vec<String>,
}

impl GroceryEntry {
    pub fn remove_command(&self) -> GroceryCommand {
        GroceryCommand::Remove {
            item: None,
            list: None,
            uid: self.uids.clone(),
        }
    }
}

fn merge(items: &[&GroceryItem]) -> GroceryEntry {
    let uids = items.iter().map(|item| item.uid.clone()).collect();
    let name = match items {
        [item] => item.name.clone(),
        _ => {
            let quantity =
                crate::quantity::combine(items.iter().map(|item| item.quantity_prefix()));
            format!("{quantity} {}", items[0].description())
                .trim()
                .to_string()
        }
    };
    GroceryEntry { name, uids }
}

fn merge_duplicates(items: &[GroceryItem]) -> Vec<GroceryEntry> {
    let mut groups: Vec<((String, String), Vec<&GroceryItem>)> = Vec::new();
    for item in items {
        let key = item.merge_key();
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, group)) => group.push(item),
            None => groups.push((key, vec![item])),
        }
    }
    groups.iter().map(|(_, group)| merge(group)).collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct AisleGroup {
    pub aisle: String,
    pub items: Vec<GroceryEntry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroceryList {
    pub name: String,
    pub default: bool,
    pub aisles: Vec<AisleGroup>,
}

#[derive(Deserialize)]
struct ListJson {
    lists: Vec<ListJsonList>,
    #[serde(default)]
    aisles: Vec<AisleJson>,
}

#[derive(Deserialize)]
struct ListJsonList {
    name: Option<String>,
    #[serde(default)]
    default: bool,
    items: Vec<GroceryItem>,
}

#[derive(Deserialize)]
struct AisleJson {
    name: String,
    #[serde(default)]
    order_flag: i64,
}

type AisleRank = (u8, usize, String);

fn group_by_aisle(mut items: Vec<GroceryItem>, aisle_order: &[String]) -> Vec<AisleGroup> {
    items.sort_by_key(|item| item.order);
    let mut groups: Vec<(AisleRank, String, Vec<GroceryItem>)> = Vec::new();
    for item in items {
        let aisle = item.aisle.trim().to_string();
        let rank = if aisle.is_empty() {
            (2, 0, String::new())
        } else {
            match aisle_order
                .iter()
                .position(|known| known.eq_ignore_ascii_case(&aisle))
            {
                Some(i) => (0, i, String::new()),
                None => (1, 0, aisle.to_lowercase()),
            }
        };
        match groups.iter_mut().find(|(r, _, _)| *r == rank) {
            Some((_, _, group)) => group.push(item),
            None => {
                let name = match rank.0 {
                    0 => aisle_order[rank.1].clone(),
                    2 => OTHER_AISLE.to_string(),
                    _ => aisle,
                };
                groups.push((rank, name, vec![item]));
            }
        }
    }
    groups.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));
    groups
        .into_iter()
        .map(|(_, aisle, items)| AisleGroup {
            aisle,
            items: merge_duplicates(&items),
        })
        .collect()
}

pub fn parse_lists(output: &str) -> Result<Vec<GroceryList>> {
    let json: ListJson = serde_json::from_str(output.trim())
        .context("Unexpected `list --json` output from the Paprika container")?;
    let mut aisles = json.aisles;
    aisles.sort_by_key(|aisle| aisle.order_flag);
    let aisle_order: Vec<String> = aisles.into_iter().map(|aisle| aisle.name).collect();
    Ok(json
        .lists
        .into_iter()
        .map(|list| GroceryList {
            name: list.name.unwrap_or_else(|| "(unnamed list)".to_string()),
            default: list.default,
            aisles: group_by_aisle(list.items, &aisle_order),
        })
        .collect())
}

pub fn default_list(lists: Vec<GroceryList>) -> Vec<AisleGroup> {
    lists
        .into_iter()
        .find(|list| list.default)
        .map(|list| list.aisles)
        .unwrap_or_default()
}

pub fn authenticate(config: &PaprikaConfig) -> Result<String> {
    let dir = TokenDir::create()?;
    match credentials(config) {
        Some(credentials) => {
            dir.run_with_credentials(config, &GroceryCommand::Auth, &credentials)?;
        }
        None => {
            let status = dir
                .docker_command(config, &GroceryCommand::Auth, Stdin::Terminal)
                .status()
                .map_err(docker_spawn_error)?;
            if !status.success() {
                anyhow::bail!("Paprika login failed ({status})");
            }
        }
    }
    dir.saved_token()
        .context("Paprika login finished without saving a token")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(item: &str, list: Option<&str>) -> GroceryCommand {
        GroceryCommand::Add {
            item: item.to_string(),
            list: list.map(str::to_string),
        }
    }

    fn args(command: &GroceryCommand, user: Option<&str>) -> Vec<String> {
        let stdin = if *command == GroceryCommand::Auth {
            Stdin::Terminal
        } else {
            Stdin::Closed
        };
        docker_args(DEFAULT_IMAGE, Path::new("/tmp/tok"), user, command, stdin)
    }

    fn with_credentials(email: Option<&str>, password: Option<&str>) -> PaprikaConfig {
        PaprikaConfig {
            email: email.map(str::to_string),
            password: password.map(str::to_string),
            ..Default::default()
        }
    }

    const MOUNT: &str = "type=bind,src=/tmp/tok,dst=/home/paprika/.paprika";

    #[test]
    fn credentials_pipe_stdin_without_a_tty() {
        for command in [GroceryCommand::Auth, GroceryCommand::List] {
            let args = docker_args(
                DEFAULT_IMAGE,
                Path::new("/tmp/tok"),
                None,
                &command,
                Stdin::Piped,
            );
            assert_eq!(args[..5], ["run", "--rm", "-i", "--mount", MOUNT]);
        }
    }

    #[test]
    fn credentials_are_sent_as_prompt_answers() {
        let config = with_credentials(Some(" me@example.com "), Some(" pass word"));
        assert_eq!(
            credentials(&config).unwrap().stdin_payload(),
            "me@example.com\n pass word\n"
        );
    }

    #[test]
    fn credentials_need_both_fields() {
        assert!(credentials(&with_credentials(Some("me@example.com"), None)).is_none());
        assert!(credentials(&with_credentials(None, Some("pw"))).is_none());
        assert!(credentials(&with_credentials(Some(" "), Some("pw"))).is_none());
        assert!(credentials(&with_credentials(Some("me@example.com"), Some(""))).is_none());
    }

    #[test]
    fn refreshed_token_is_only_reported_when_it_changed() {
        let config = PaprikaConfig {
            token: Some("old".to_string()),
            ..Default::default()
        };
        let output = |token: Option<&str>| RunOutput {
            stdout: String::new(),
            token: token.map(str::to_string),
        };
        assert_eq!(output(Some("new")).refreshed_token(&config), Some("new"));
        assert_eq!(output(Some("old")).refreshed_token(&config), None);
        assert_eq!(output(None).refreshed_token(&config), None);
        assert_eq!(
            output(Some("new")).refreshed_token(&PaprikaConfig::default()),
            Some("new")
        );
    }

    #[test]
    fn email_prompt_is_stripped_from_stdout() {
        assert_eq!(
            interpret_output(true, "Paprika email: Groceries (default)\n", "", true).unwrap(),
            "Groceries (default)\n"
        );
    }

    #[test]
    fn bad_credentials_name_the_config_fields() {
        let stderr =
            "Paprika password: \nError: login failed, check your email and password (Invalid)\n";
        let err = interpret_output(false, "", stderr, true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("paprika.email/paprika.password"), "got: {err}");
        assert!(!err.contains("grocery auth"), "got: {err}");
    }

    #[test]
    fn auth_runs_interactively() {
        assert_eq!(
            args(&GroceryCommand::Auth, None),
            [
                "run",
                "--rm",
                "-it",
                "--mount",
                MOUNT,
                DEFAULT_IMAGE,
                "auth"
            ]
        );
    }

    #[test]
    fn non_auth_commands_are_not_interactive() {
        assert_eq!(
            args(&GroceryCommand::List, None),
            [
                "run",
                "--rm",
                "--mount",
                MOUNT,
                DEFAULT_IMAGE,
                "list",
                "--json"
            ]
        );
        assert_eq!(
            args(&add("Milk", None), None)[3..],
            [MOUNT, DEFAULT_IMAGE, "add", "Milk"]
        );
    }

    #[test]
    fn list_flag_is_passed_through() {
        let remove = GroceryCommand::Remove {
            item: Some("Nails".to_string()),
            list: Some("Hardware".to_string()),
            uid: Vec::new(),
        };
        assert_eq!(
            args(&remove, None)[4..],
            [DEFAULT_IMAGE, "remove", "Nails", "--list", "Hardware"]
        );
        assert_eq!(
            args(&add("Oat milk", Some("Groceries")), None)[5..],
            ["add", "Oat milk", "--list", "Groceries"]
        );
    }

    #[test]
    fn host_user_gets_home_and_cwd_outside_the_images_private_home() {
        assert_eq!(
            args(&GroceryCommand::List, Some("1000:1000"))[2..10],
            [
                "--user",
                "1000:1000",
                "-e",
                "HOME=/tmp/paprika",
                "-w",
                "/tmp",
                "--mount",
                "type=bind,src=/tmp/tok,dst=/tmp/paprika/.paprika"
            ]
        );
    }

    #[test]
    fn image_override_is_used() {
        let config = PaprikaConfig {
            image: Some("paprika".to_string()),
            ..Default::default()
        };
        assert_eq!(image(&config), "paprika");
        assert_eq!(image(&PaprikaConfig::default()), DEFAULT_IMAGE);
    }

    #[test]
    fn missing_token_asks_for_auth() {
        for token in [None, Some(""), Some("  ")] {
            let config = PaprikaConfig {
                token: token.map(str::to_string),
                ..Default::default()
            };
            let err = run(&config, &GroceryCommand::List).unwrap_err();
            assert_eq!(err.to_string(), AUTH_HINT);
        }
    }

    #[test]
    fn rejected_token_asks_for_auth() {
        let stderr = "Saved token was rejected, please log in again.\n\nError: credentials not provided (run the container with -it)\n";
        let err = interpret_output(false, "", stderr, false).unwrap_err();
        assert_eq!(err.to_string(), AUTH_HINT);
    }

    #[test]
    fn container_errors_surface_stderr() {
        let err = interpret_output(false, "", "Error: unknown list \"Nope\"\n", true).unwrap_err();
        assert_eq!(err.to_string(), "Error: unknown list \"Nope\"");
        assert!(interpret_output(false, "", "", false).is_err());
    }

    #[test]
    fn success_returns_stdout() {
        assert_eq!(
            interpret_output(true, "Added \"Milk\" to Groceries.\n", "", false).unwrap(),
            "Added \"Milk\" to Groceries.\n"
        );
    }

    const LIST_JSON: &str = r#"{
      "lists": [
        {"uid": "H", "name": "Hardware", "default": false,
         "items": [{"uid": "1", "name": "Nails", "ingredient": "", "quantity": "", "aisle": "", "order_flag": 0}]},
        {"uid": "G", "name": "Groceries", "default": true, "items": [
          {"uid": "2", "name": "nuggets", "ingredient": "nuggets", "quantity": "", "aisle": "", "order_flag": 1},
          {"uid": "3", "name": "milk", "ingredient": "milk", "quantity": "", "aisle": "Dairy", "order_flag": 5},
          {"uid": "4", "name": "lemon", "ingredient": "lemon", "quantity": "", "aisle": "Produce", "order_flag": 2},
          {"uid": "5", "name": "butter", "ingredient": "butter", "quantity": "", "aisle": "dairy", "order_flag": 3},
          {"uid": "6", "name": "widget", "ingredient": "widget", "quantity": "", "aisle": "Gadgets", "order_flag": 4}
        ]}
      ],
      "aisles": [
        {"uid": "p", "name": "Produce", "order_flag": 7},
        {"uid": "d", "name": "Dairy", "order_flag": 2}
      ]
    }"#;

    fn names(groups: &[AisleGroup]) -> Vec<(String, Vec<String>)> {
        groups
            .iter()
            .map(|g| {
                let items = g.items.iter().map(|i| i.name.clone()).collect();
                (g.aisle.clone(), items)
            })
            .collect()
    }

    #[test]
    fn default_list_is_grouped_in_paprika_aisle_order_with_other_last() {
        let groups = default_list(parse_lists(LIST_JSON).unwrap());
        let expected = [
            ("Dairy", vec!["butter", "milk"]),
            ("Produce", vec!["lemon"]),
            ("Gadgets", vec!["widget"]),
            ("Other", vec!["nuggets"]),
        ]
        .map(|(aisle, items)| {
            let items = items.into_iter().map(str::to_string).collect();
            (aisle.to_string(), items)
        });
        assert_eq!(names(&groups), expected);
    }

    #[test]
    fn every_list_is_parsed() {
        let lists = parse_lists(LIST_JSON).unwrap();
        assert_eq!(lists[0].name, "Hardware");
        assert!(!lists[0].default);
        assert_eq!(
            names(&lists[0].aisles),
            [("Other".to_string(), vec!["Nails".to_string()])]
        );
        assert_eq!(lists[1].aisles[0].items[0].uids, ["5"]);
    }

    #[test]
    fn empty_or_missing_default_list_has_no_items() {
        let empty = r#"{"lists": [{"uid": "G", "name": "Groceries", "default": true, "items": []}], "aisles": []}"#;
        assert!(default_list(parse_lists(empty).unwrap()).is_empty());
        assert!(default_list(parse_lists(r#"{"lists": []}"#).unwrap()).is_empty());
    }

    #[test]
    fn duplicates_in_an_aisle_merge_into_one_entry_with_every_uid() {
        let json = r#"{"lists": [{"uid": "G", "name": "Groceries", "default": true, "items": [
          {"uid": "a", "name": "20 g Parmesan cheese, plus extra for serving", "ingredient": "parmesan cheese", "quantity": "20 g", "aisle": "Dairy", "order_flag": 0},
          {"uid": "b", "name": "zest and juice of 1 lemon", "ingredient": "and juice of 1 lemon", "quantity": "zest", "aisle": "Produce", "order_flag": 1},
          {"uid": "c", "name": "20 g Parmesan cheese, plus extra for serving", "ingredient": "parmesan cheese", "quantity": "20 g", "aisle": "Dairy", "order_flag": 2},
          {"uid": "d", "name": "½ a bunch of parsley", "ingredient": "a bunch of parsley", "quantity": "½", "aisle": "Produce", "order_flag": 3},
          {"uid": "e", "name": "zest and juice of 1 lemon", "ingredient": "and juice of 1 lemon", "quantity": "zest", "aisle": "Produce", "order_flag": 4},
          {"uid": "f", "name": "½ a bunch of parsley", "ingredient": "a bunch of parsley", "quantity": "½", "aisle": "Produce", "order_flag": 5},
          {"uid": "g", "name": "milk", "ingredient": "milk", "quantity": "", "aisle": "Dairy", "order_flag": 6},
          {"uid": "h", "name": "milk", "ingredient": "milk", "quantity": "", "aisle": "Dairy", "order_flag": 7},
          {"uid": "i", "name": "20 g Parmesan cheese", "ingredient": "parmesan cheese", "quantity": "20 g", "aisle": "Dairy", "order_flag": 8}
        ]}]}"#;
        let entry = |name: &str, uids: &[&str]| GroceryEntry {
            name: name.to_string(),
            uids: uids.iter().map(|u| u.to_string()).collect(),
        };
        let groups = default_list(parse_lists(json).unwrap());
        assert_eq!(
            groups[0].items,
            [
                entry("40 g Parmesan cheese, plus extra for serving", &["a", "c"]),
                entry("milk", &["g", "h"]),
                entry("20 g Parmesan cheese", &["i"]),
            ]
        );
        assert_eq!(
            groups[1].items,
            [
                entry("zest + zest and juice of 1 lemon", &["b", "e"]),
                entry("1 a bunch of parsley", &["d", "f"]),
            ]
        );
    }

    #[test]
    fn quantity_prefix_must_end_on_a_word_boundary() {
        let item = GroceryItem {
            uid: "1".to_string(),
            name: "20 g cheese".to_string(),
            ingredient: "cheese".to_string(),
            quantity: "2".to_string(),
            aisle: String::new(),
            order: 0,
        };
        assert_eq!(item.description(), "20 g cheese");
    }

    #[test]
    fn remove_by_uid_passes_every_uid() {
        let remove = GroceryEntry {
            name: "40 g Parmesan".to_string(),
            uids: vec!["a".to_string(), "c".to_string()],
        }
        .remove_command();
        assert_eq!(
            args(&remove, None)[4..],
            [DEFAULT_IMAGE, "remove", "--uid", "a", "c"]
        );
    }

    #[test]
    fn non_json_list_output_is_an_error() {
        assert!(parse_lists("Groceries (default)\n  - Milk\n").is_err());
    }

    #[test]
    fn token_dir_is_removed_on_drop() {
        let dir = TokenDir::create().unwrap();
        fs::write(dir.token_path(), "tok").unwrap();
        let path = dir.path.clone();
        drop(dir);
        assert!(!path.exists());
    }
}
