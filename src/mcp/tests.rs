use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use super::{
    Tools,
    install::{self, Agent, Layout},
    serve,
};
use crate::{
    browser::{Browser, Launcher},
    catalog::Access,
    cli::install::State,
    tests::Workspace,
};

/// stdin for the server: lines arrive when the test sends them.
struct Pipe {
    lines: mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
}

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_empty() {
            match self.lines.recv() {
                Ok(line) => self.pending = line,
                Err(_) => return Ok(0),
            }
        }
        let count = buffer.len().min(self.pending.len());
        buffer[..count].copy_from_slice(&self.pending[..count]);
        self.pending.drain(..count);
        Ok(count)
    }
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Client {
    input: Option<mpsc::Sender<Vec<u8>>>,
    output: Shared,
    server: Option<JoinHandle<()>>,
    next: u64,
}

impl Client {
    fn start(tools: Tools) -> Self {
        let (input, lines) = mpsc::channel();
        let output = Shared::default();
        let writer = output.clone();
        let server = thread::spawn(move || {
            serve(
                tools,
                io::BufReader::new(Pipe {
                    lines,
                    pending: Vec::new(),
                }),
                Box::new(writer),
            )
        });
        Self {
            input: Some(input),
            output,
            server: Some(server),
            next: 0,
        }
    }

    fn raw(&self, line: &str) {
        self.input
            .as_ref()
            .unwrap()
            .send(format!("{line}\n").into_bytes())
            .unwrap();
    }

    fn send(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = json!(self.next);
        self.raw(
            &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string(),
        );
        id
    }

    fn messages(&self) -> Vec<Value> {
        String::from_utf8(self.output.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn response(&self, id: &Value) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(found) = self
                .messages()
                .into_iter()
                .find(|message| &message["id"] == id && message.get("method").is_none())
            {
                return found;
            }
            assert!(Instant::now() < deadline, "no response for {id}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        self.response(&id)
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )["result"]
            .clone()
    }

    fn close(&mut self) {
        self.input.take();
        self.server.take().unwrap().join().unwrap();
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.input.take();
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

fn tools(work: &Workspace) -> Tools {
    Tools::new(
        work.paths.clone(),
        Some(work.aws()),
        Launcher::fixture(work.log()),
    )
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

#[test]
fn the_server_speaks_json_rpc_and_lists_four_tools() {
    let work = Workspace::new();
    let mut client = Client::start(tools(&work));

    let init = client.request(
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "grant");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    let newer = client.request("initialize", json!({ "protocolVersion": "1999-01-01" }));
    assert_eq!(newer["result"]["protocolVersion"], super::VERSIONS[0]);
    client.raw(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);

    let listed = client.request("tools/list", json!({}));
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["list_profiles", "start_session", "open_console", "whoami"]
    );
    for tool in listed["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["outputSchema"]["type"], "object");
    }

    assert_eq!(client.request("ping", json!({}))["result"], json!({}));
    assert_eq!(
        client.request("resources/list", json!({}))["error"]["code"],
        -32601
    );
    let unknown = client.request("tools/call", json!({ "name": "rm", "arguments": {} }));
    assert_eq!(unknown["error"]["code"], -32602);
    client.raw("{not json");
    client.close();
    assert!(
        client
            .messages()
            .iter()
            .any(|message| message["error"]["code"] == -32700)
    );
}

#[test]
fn whoami_never_signs_in_and_start_session_does_it_once() {
    let mut work = Workspace::new();
    let profile = work.profile("ReadOnly", "alpha-read", Some(Browser::Safari));
    work.save(profile);
    let mut client = Client::start(tools(&work));

    let listed = client.call("list_profiles", json!({}));
    assert_eq!(listed["isError"], false);
    let first = &listed["structuredContent"]["profiles"][0];
    assert_eq!(first["cli_name"], "alpha-read");
    assert_eq!(first["organization"], "Xaldigital Equipo");
    assert_eq!(first["kind"], "Identity Center");
    assert_eq!(first["session"], "login_required");
    assert_eq!(
        client.call("list_profiles", json!({ "query": "nada parecido" }))["structuredContent"]["profiles"],
        json!([])
    );

    // No session: whoami says so without opening the browser.
    let who = client.call("whoami", json!({ "profile": "alpha-read" }));
    assert_eq!(who["isError"], true);
    assert!(text(&who).contains("start_session"), "{}", text(&who));
    assert!(work.launches().is_empty());

    // start_session signs in with the profile's browser and proves the identity.
    let id = client.send(
        "tools/call",
        json!({
            "name": "start_session",
            "arguments": { "profile": "ReadOnly" },
            "_meta": { "progressToken": "login-1" }
        }),
    );
    let started = client.response(&id)["result"].clone();
    assert_eq!(started["isError"], false, "{}", text(&started));
    assert_eq!(work.launches(), ["com.apple.Safari"]);
    assert_eq!(started["structuredContent"]["account"], "111122223333");
    assert_eq!(started["structuredContent"]["cli_name"], "alpha-read");
    assert!(
        started["structuredContent"]["arn"]
            .as_str()
            .unwrap()
            .contains("AWSReservedSSO_ReadOnly_")
    );
    assert!(client.messages().iter().any(|message| {
        message["method"] == "notifications/progress"
            && message["params"]["progressToken"] == "login-1"
    }));

    // Now whoami answers, and a second start_session needs no browser.
    let who = client.call("whoami", json!({ "profile": "alpha-read" }));
    assert_eq!(who["isError"], false, "{}", text(&who));
    assert_eq!(who["structuredContent"]["account"], "111122223333");
    assert_eq!(
        client.call("list_profiles", json!({ "query": "alpha" }))["structuredContent"]["profiles"]
            [0]["session"],
        "active"
    );
    client.call("start_session", json!({ "profile": "alpha-read" }));
    assert_eq!(work.launches().len(), 1);

    // An expired session: whoami still never signs in.
    work.expire();
    let who = client.call("whoami", json!({ "profile": "alpha-read" }));
    assert_eq!(who["isError"], true);
    assert_eq!(work.launches().len(), 1);

    // Wrong names and arguments come back as tool errors the agent can read.
    let missing = client.call("whoami", json!({ "profile": "alpha" }));
    assert_eq!(missing["isError"], true);
    assert!(text(&missing).contains("alpha-read"), "{}", text(&missing));
    assert_eq!(client.call("whoami", json!({}))["isError"], true);
    assert_eq!(
        client.call(
            "start_session",
            json!({ "profile": "alpha-read", "force": "yes" })
        )["isError"],
        true
    );

    // No result ever carries the credentials AWS CLI holds.
    client.close();
    let all = String::from_utf8(client.output.0.lock().unwrap().clone()).unwrap();
    for secret in [
        "ASIAFIXTURE",
        "fixture-secret",
        "SessionToken",
        "accessToken",
    ] {
        assert!(!all.contains(secret), "{secret}");
    }
}

#[test]
fn open_console_checks_the_page_and_iam_web_has_no_cli_session() {
    let mut work = Workspace::new();
    let profile = work.profile("ReadOnly", "alpha-read", None);
    work.save(profile);
    let mut iam = work.profile("Console", "", None);
    iam.access = Access::Iam;
    iam.alias = "Consola web".into();
    iam.connection = String::new();
    let mut next = work.catalog.clone();
    next.profiles.push(iam);
    work.paths.save(&work.catalog, &next).unwrap();
    work.catalog = next;
    let mut client = Client::start(tools(&work));

    let bad = client.call(
        "open_console",
        json!({ "profile": "alpha-read", "url": "https://evil.test/console.aws.amazon.com/" }),
    );
    assert_eq!(bad["isError"], true);
    assert!(text(&bad).contains("console.aws.amazon.com"));
    assert!(work.launches().is_empty());

    // Without Grant Containers an SSO profile opens the portal shortcut in Firefox.
    let event =
        "https://us-east-1.console.aws.amazon.com/cloudtrailv2/home?region=us-east-1#/events/abc";
    let opened = client.call(
        "open_console",
        json!({ "profile": "alpha-read", "url": event }),
    );
    assert_eq!(opened["isError"], false, "{}", text(&opened));
    assert_eq!(opened["structuredContent"]["opened"], "tab");
    assert_eq!(opened["structuredContent"]["url"], event);
    assert_eq!(work.launches(), ["org.mozilla.firefox"]);

    for tool in ["whoami", "start_session"] {
        let refused = client.call(tool, json!({ "profile": "Consola web" }));
        assert_eq!(refused["isError"], true);
        assert!(
            text(&refused).contains("open_console"),
            "{}",
            text(&refused)
        );
    }
    let listed = client.call("list_profiles", json!({ "query": "consola" }));
    assert_eq!(
        listed["structuredContent"]["profiles"][0]["session"],
        "console_only"
    );
    assert_eq!(listed["structuredContent"]["profiles"][0]["cli"], false);
}

#[test]
fn a_cancelled_call_stops_the_login_and_gets_no_response() {
    let mut work = Workspace::new();
    let profile = work.profile("ReadOnly", "alpha-read", Some(Browser::Safari));
    work.save(profile);
    work.mode("cancel");
    let mut client = Client::start(tools(&work));
    let started = Instant::now();
    let id = client.send(
        "tools/call",
        json!({ "name": "start_session", "arguments": { "profile": "alpha-read" } }),
    );
    // Wait until the login is waiting on the browser.
    while work.launches().is_empty() {
        assert!(started.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(10));
    }
    client.raw(
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": id }
        })
        .to_string(),
    );
    let answered = client.request("ping", json!({}));
    assert_eq!(answered["result"], json!({}));
    client.close();
    assert!(started.elapsed() < Duration::from_secs(15));
    assert!(
        !client
            .messages()
            .iter()
            .any(|message| message["id"] == id && message.get("method").is_none())
    );
}

struct Agents {
    _directory: tempfile::TempDir,
    layout: Layout,
    claude_log: PathBuf,
}

/// A HOME where every agent is installed, with a `claude` that records its
/// arguments and keeps `~/.claude.json` like the real one.
fn agents() -> Agents {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    fs::create_dir_all(home.join(".codex")).unwrap();
    fs::create_dir_all(home.join(".kiro/settings")).unwrap();
    let bin = directory.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    let claude_log = directory.path().join("claude.log");
    fs::write(
        &claude,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$2\" in\n  add) printf '{{\"mcpServers\":{{\"grant\":{{\"command\":\"%s\"}}}}}}' \"$7\" > \"$HOME/.claude.json\" ;;\n  remove) printf '{{\"mcpServers\":{{}}}}' > \"$HOME/.claude.json\" ;;\nesac\n",
            log = claude_log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    let layout = Layout {
        root: directory.path().join("grant/cli"),
        codex_home: home.join(".codex"),
        claude: Some(claude),
        executable: PathBuf::from("/Applications/Grant.app/Contents/MacOS/grant"),
        home,
    };
    Agents {
        _directory: directory,
        layout,
        claude_log,
    }
}

fn state(layout: &Layout, agent: Agent) -> State {
    install::status(layout)
        .into_iter()
        .find(|status| status.agent == agent)
        .unwrap()
        .state
}

#[test]
fn each_agent_registers_the_shim_and_keeps_the_rest_of_its_config() {
    let Agents {
        _directory,
        layout,
        claude_log,
    } = agents();
    let shim = layout.shim().to_string_lossy().into_owned();
    let codex = layout.codex_home.join("config.toml");
    let codex_before = "model = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"other\"\n";
    fs::write(&codex, codex_before).unwrap();
    let kiro = layout.home.join(".kiro/settings/mcp.json");
    let kiro_before = "{\n  \"mcpServers\": {\n    \"zeta\": { \"command\": \"z\", \"disabled\": false },\n    \"alpha\": { \"command\": \"a\" }\n  },\n  \"powers\": true\n}\n";
    fs::write(&kiro, kiro_before).unwrap();

    for agent in Agent::ALL {
        assert_eq!(state(&layout, agent), State::Missing);
        install::install(&layout, agent).unwrap();
        assert_eq!(state(&layout, agent), State::Installed, "{agent:?}");
    }
    assert!(
        fs::read_to_string(layout.shim())
            .unwrap()
            .ends_with("--mcp \"$@\"\n")
    );

    assert_eq!(
        fs::read_to_string(&claude_log).unwrap(),
        format!("mcp add --scope user grant -- {shim}\n")
    );

    let toml = fs::read_to_string(&codex).unwrap();
    assert!(toml.starts_with(codex_before));
    assert!(toml.contains(&format!(
        "[mcp_servers.grant]\ncommand = \"{shim}\"\nargs = []\ntool_timeout_sec = 300\n"
    )));
    // Installing again replaces the block instead of adding another.
    install::install(&layout, Agent::Codex).unwrap();
    assert_eq!(fs::read_to_string(&codex).unwrap(), toml);

    let json: Value = serde_json::from_str(&fs::read_to_string(&kiro).unwrap()).unwrap();
    let keys: Vec<&String> = json["mcpServers"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["zeta", "alpha", "grant"]);
    assert_eq!(json["mcpServers"]["grant"]["command"], shim.as_str());
    assert_eq!(json["mcpServers"]["grant"]["timeout"], 300000);
    assert_eq!(json["mcpServers"]["zeta"]["disabled"], false);
    assert_eq!(json["powers"], true);

    // Re-registering Claude Code removes the old entry first.
    install::install(&layout, Agent::Claude).unwrap();
    assert!(fs::read_to_string(&claude_log).unwrap().ends_with(&format!(
        "mcp remove --scope user grant\nmcp add --scope user grant -- {shim}\n"
    )));

    // A moved app is outdated until reinstalled.
    let moved = Layout {
        executable: PathBuf::from("/Users/me/Grant.app/Contents/MacOS/grant"),
        ..layout.clone()
    };
    assert_eq!(state(&moved, Agent::Kiro), State::Outdated);

    for agent in Agent::ALL {
        install::uninstall(&layout, agent).unwrap();
        assert_eq!(state(&layout, agent), State::Missing, "{agent:?}");
    }
    assert_eq!(fs::read_to_string(&codex).unwrap(), codex_before);
    let json: Value = serde_json::from_str(&fs::read_to_string(&kiro).unwrap()).unwrap();
    assert!(json["mcpServers"].get("grant").is_none());
    assert_eq!(json["mcpServers"]["zeta"]["command"], "z");
    assert!(!layout.shim().exists());
}

#[test]
fn a_foreign_codex_server_named_grant_is_left_alone_and_missing_agents_are_refused() {
    let Agents {
        _directory,
        mut layout,
        ..
    } = agents();
    let codex = layout.codex_home.join("config.toml");
    let foreign = "[mcp_servers.grant]\ncommand = \"mine\"\n";
    fs::write(&codex, foreign).unwrap();
    assert!(install::install(&layout, Agent::Codex).is_err());
    assert_eq!(fs::read_to_string(&codex).unwrap(), foreign);

    layout.claude = None;
    fs::remove_dir_all(layout.home.join(".kiro")).unwrap();
    let statuses = install::status(&layout);
    assert!(
        statuses
            .iter()
            .filter(|status| status.agent != Agent::Codex)
            .all(|status| !status.found)
    );
    assert!(install::install(&layout, Agent::Claude).is_err());
    assert!(install::install(&layout, Agent::Kiro).is_err());
}
