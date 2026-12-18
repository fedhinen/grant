//! Registers `grant --mcp` with the coding agents Ajustes offers: Claude Code,
//! Codex and Kiro.
//!
//! Every agent runs one shim Grant owns, so moving the app only needs a
//! reinstall. Claude Code rewrites its own config while it runs, so Grant
//! goes through its `claude mcp` command; Codex gets a marked block in its
//! TOML config and Kiro one entry in its JSON config, with the rest of each
//! file left as it was.
use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use serde_json::{Map, Value, json};

use crate::{
    catalog::Paths,
    cli::{
        Shell,
        install::{END, START, State, edit_rc, read_text, remove, strip_block, write_owned},
    },
    process::{Cancellation, run},
};

const OWNED: &str =
    "# Generado por Grant. Se reemplaza al reinstalar el servidor MCP desde Ajustes.";
const NAME: &str = "grant";
/// Signing in can keep a call waiting up to three minutes.
const TIMEOUT_SECS: u32 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Agent {
    Claude,
    Codex,
    Kiro,
}

impl Agent {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Kiro];

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Kiro => "Kiro",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub agent: Agent,
    pub state: State,
    /// Whether the agent is on this Mac. Grant only registers with one it finds.
    pub found: bool,
}

/// Where the agents keep their MCP servers for one user.
#[derive(Clone, Debug)]
pub struct Layout {
    pub home: PathBuf,
    /// Grant's own folder for the shim.
    pub root: PathBuf,
    pub codex_home: PathBuf,
    /// The `claude` command, when Claude Code is installed.
    pub claude: Option<PathBuf>,
    pub executable: PathBuf,
}

impl Layout {
    pub fn resolve(paths: &Paths) -> Result<Self, String> {
        let executable = env::current_exe()
            .and_then(|path| path.canonicalize())
            .map_err(|_| "No se pudo ubicar el ejecutable de Grant.".to_string())?;
        let codex_home = env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| paths.home.join(".codex"));
        Ok(Self {
            claude: find_claude(&paths.home, env::var_os("PATH")),
            home: paths.home.clone(),
            root: paths.root.join("cli"),
            codex_home,
            executable,
        })
    }

    pub fn shim(&self) -> PathBuf {
        self.root.join("grant-mcp")
    }

    fn shim_text(&self) -> String {
        format!(
            "#!/bin/sh\n{OWNED}\nexec {} --mcp \"$@\"\n",
            Shell::Bash.quote(&self.executable.to_string_lossy())
        )
    }

    fn shim_current(&self) -> bool {
        read_text(&self.shim()).as_deref() == Some(&self.shim_text())
    }

    fn command(&self) -> String {
        self.shim().to_string_lossy().into_owned()
    }

    fn claude_config(&self) -> PathBuf {
        self.home.join(".claude.json")
    }

    fn codex_config(&self) -> PathBuf {
        self.codex_home.join("config.toml")
    }

    fn kiro_config(&self) -> PathBuf {
        self.home.join(".kiro/settings/mcp.json")
    }

    fn found(&self, agent: Agent) -> bool {
        match agent {
            Agent::Claude => self.claude.is_some(),
            Agent::Codex => self.codex_home.is_dir(),
            Agent::Kiro => self.home.join(".kiro").is_dir(),
        }
    }

    fn codex_block(&self) -> String {
        format!(
            "{START}\n# Servidor MCP de Grant. Se quita desde Ajustes de Grant.\n[mcp_servers.{NAME}]\ncommand = {}\nargs = []\ntool_timeout_sec = {TIMEOUT_SECS}\n{END}\n",
            toml_string(&self.command())
        )
    }
}

/// The GUI app does not inherit the shell's PATH, so look where Claude
/// Code's installers put the command too.
fn find_claude(home: &Path, path: Option<OsString>) -> Option<PathBuf> {
    path.iter()
        .flat_map(env::split_paths)
        .chain([
            home.join(".local/bin"),
            home.join(".claude/local"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ])
        .map(|directory| directory.join("claude"))
        .find(|candidate| executable(candidate))
}

fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// A TOML basic string.
fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            character if character.is_control() => {
                out.push_str(&format!("\\u{:04X}", character as u32))
            }
            character => out.push(character),
        }
    }
    out.push('"');
    out
}

pub fn status(layout: &Layout) -> Vec<Status> {
    Agent::ALL
        .into_iter()
        .map(|agent| Status {
            agent,
            state: state(layout, agent),
            found: layout.found(agent),
        })
        .collect()
}

fn state(layout: &Layout, agent: Agent) -> State {
    let current = |ours: bool| match (ours, layout.shim_current()) {
        (true, true) => State::Installed,
        _ => State::Outdated,
    };
    match agent {
        Agent::Claude | Agent::Kiro => {
            let path = match agent {
                Agent::Claude => layout.claude_config(),
                _ => layout.kiro_config(),
            };
            match json_entry(&path) {
                None => State::Missing,
                Some(entry) => {
                    current(entry.get("command").and_then(Value::as_str) == Some(&layout.command()))
                }
            }
        }
        Agent::Codex => match read_text(&layout.codex_config()) {
            Some(text) if text.lines().any(|line| line.trim_end() == START) => {
                current(text.contains(&layout.codex_block()))
            }
            _ => State::Missing,
        },
    }
}

/// The `grant` server in a JSON config with a top-level `mcpServers`.
fn json_entry(path: &Path) -> Option<Value> {
    let text = read_text(path)?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value.get("mcpServers")?.get(NAME).cloned()
}

pub fn install(layout: &Layout, agent: Agent) -> Result<Vec<Status>, String> {
    if !layout.found(agent) {
        return Err(format!("{} no está instalado en este Mac.", agent.name()));
    }
    write_owned(&layout.shim(), &layout.shim_text(), 0o755)?;
    match agent {
        Agent::Claude => {
            if json_entry(&layout.claude_config()).is_some() {
                claude(layout, &["mcp", "remove", "--scope", "user", NAME])?;
            }
            let command = layout.command();
            claude(
                layout,
                &["mcp", "add", "--scope", "user", NAME, "--", &command],
            )?;
        }
        Agent::Codex => edit_rc(&layout.codex_config(), |text| {
            let mut text = strip_block(text)?;
            if text.lines().any(|line| {
                let line = line.trim();
                line == format!("[mcp_servers.{NAME}]")
                    || line.starts_with(&format!("[mcp_servers.{NAME}."))
            }) {
                return Err(format!(
                    "{} ya tiene un servidor «{NAME}» que no es de Grant. Quítalo de {} y vuelve a intentar.",
                    Agent::Codex.name(),
                    layout.codex_config().display()
                ));
            }
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&layout.codex_block());
            Ok(text)
        })?,
        Agent::Kiro => edit_json(&layout.kiro_config(), |servers| {
            let entry = servers
                .entry(NAME)
                .or_insert_with(|| Value::Object(Map::new()));
            let Value::Object(entry) = entry else {
                return Err(KIRO_SHAPE.into());
            };
            entry.insert("command".into(), layout.command().into());
            entry.insert("args".into(), json!([]));
            entry.insert("timeout".into(), json!(TIMEOUT_SECS * 1000));
            Ok(())
        })?,
    }
    Ok(status(layout))
}

pub fn uninstall(layout: &Layout, agent: Agent) -> Result<Vec<Status>, String> {
    match agent {
        Agent::Claude => {
            if json_entry(&layout.claude_config()).is_some() {
                claude(layout, &["mcp", "remove", "--scope", "user", NAME])?;
            }
        }
        Agent::Codex => {
            let path = layout.codex_config();
            if path.symlink_metadata().is_ok() {
                edit_rc(&path, strip_block)?;
            }
        }
        Agent::Kiro => {
            if json_entry(&layout.kiro_config()).is_some() {
                edit_json(&layout.kiro_config(), |servers| {
                    servers.remove(NAME);
                    Ok(())
                })?;
            }
        }
    }
    let statuses = status(layout);
    if statuses.iter().all(|status| status.state == State::Missing) {
        remove(&layout.shim())?;
    }
    Ok(statuses)
}

const KIRO_SHAPE: &str =
    "El archivo mcp.json de Kiro no tiene la forma esperada. Revísalo y vuelve a intentar.";

/// Edits `mcpServers` in a JSON config, keeping every other key and their order.
fn edit_json(
    path: &Path,
    edit: impl FnOnce(&mut Map<String, Value>) -> Result<(), String>,
) -> Result<(), String> {
    edit_rc(path, |text| {
        let mut value: Value = if text.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(text).map_err(|_| KIRO_SHAPE.to_string())?
        };
        let root = value.as_object_mut().ok_or(KIRO_SHAPE)?;
        let servers = root
            .entry("mcpServers")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or(KIRO_SHAPE)?;
        edit(servers)?;
        let mut text = serde_json::to_string_pretty(&value).map_err(|_| KIRO_SHAPE)?;
        text.push('\n');
        Ok(text)
    })
}

fn claude(layout: &Layout, args: &[&str]) -> Result<(), String> {
    let program = layout
        .claude
        .as_ref()
        .ok_or("Claude Code no está instalado en este Mac.")?;
    let mut command = Command::new(program);
    command.args(args).env("HOME", &layout.home);
    // Its installers can leave a script that needs node from Homebrew.
    let mut path: Vec<PathBuf> = program
        .parent()
        .into_iter()
        .map(Path::to_path_buf)
        .collect();
    path.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    path.extend(env::var_os("PATH").iter().flat_map(env::split_paths));
    if let Ok(joined) = env::join_paths(path) {
        command.env("PATH", joined);
    }
    let output = run(
        command,
        None,
        Duration::from_secs(30),
        &Cancellation::default(),
        |_, _| Ok(()),
    )
    .map_err(|_| "No se pudo ejecutar el comando claude.".to_string())?;
    if output.success {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&output.stderr);
    let detail = detail
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    Err(format!(
        "Claude Code no aceptó el cambio{}",
        if detail.is_empty() {
            ".".to_string()
        } else {
            format!(": {}", detail.trim())
        }
    ))
}
