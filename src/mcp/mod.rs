//! `grant --mcp`: a small MCP server over stdio so coding agents can list
//! Grant's profiles, check and start their AWS CLI sessions and open a page
//! of the AWS console in Firefox.
//!
//! JSON-RPC messages travel one per line on stdin and stdout, so only
//! protocol goes to stdout. Each tool call runs on its own thread and can be
//! cancelled; credentials never leave the process.
pub mod install;
#[cfg(test)]
mod tests;
mod tools;

use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    sync::{Arc, Mutex},
    thread,
};

use serde_json::{Value, json};

use crate::{catalog::Paths, process::Cancellation};

pub(crate) use tools::Tools;

/// Newest first. A client asking for one of these gets it back.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Grant manages the user's AWS CLI profiles (IAM Identity Center, AssumeRole and others) grouped by client organization. \
Use list_profiles to find the right profile and its CLI name, then pass `--profile <cli_name>` to the AWS CLI. \
Before running AWS CLI commands, call whoami to confirm the session works; if it reports that a login is needed, call start_session, which signs in through the user's browser. \
Use open_console to show the user a page of the AWS console (for example a CloudTrail event you found) in Firefox, signed in with the profile.";

type Output = Arc<Mutex<Box<dyn Write + Send>>>;

/// Entry point for `grant --mcp`. Returns the process exit code.
pub fn main() -> i32 {
    let paths = match Paths::resolve() {
        Ok(paths) => paths,
        Err(error) => {
            eprintln!("grant: {error}");
            return 1;
        }
    };
    serve(
        Tools::detect(paths),
        io::stdin().lock(),
        Box::new(io::stdout()),
    );
    0
}

/// Answers requests from `input` until it closes, then cancels whatever is
/// still running and waits for it.
pub(crate) fn serve(tools: Tools, input: impl BufRead, output: Box<dyn Write + Send>) {
    let tools = Arc::new(tools);
    let output: Output = Arc::new(Mutex::new(output));
    let calls: Arc<Mutex<HashMap<String, Call>>> = Arc::default();
    let mut workers = Vec::new();
    for line in input.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(_) => {
                send(&output, &failure(Value::Null, -32700, "Parse error"));
                continue;
            }
        };
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // A response to a request this server never sends, or junk.
            if message.get("id").is_some()
                && message.get("result").is_none()
                && message.get("error").is_none()
            {
                send(
                    &output,
                    &failure(message["id"].clone(), -32600, "Invalid Request"),
                );
            }
            continue;
        };
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (method, id) {
            ("notifications/cancelled", _) => {
                if let Some(request) = params.get("requestId")
                    && let Some(call) = calls.lock().unwrap().get_mut(&request.to_string())
                {
                    call.withdrawn = true;
                    call.cancel.cancel();
                }
            }
            (_, None) => {}
            ("initialize", Some(id)) => {
                let asked = params.get("protocolVersion").and_then(Value::as_str);
                let version = VERSIONS
                    .into_iter()
                    .find(|version| Some(*version) == asked)
                    .unwrap_or(VERSIONS[0]);
                send(
                    &output,
                    &success(
                        id,
                        json!({
                            "protocolVersion": version,
                            "capabilities": { "tools": { "listChanged": false } },
                            "serverInfo": {
                                "name": "grant",
                                "title": "Grant",
                                "version": env!("CARGO_PKG_VERSION"),
                            },
                            "instructions": INSTRUCTIONS,
                        }),
                    ),
                );
            }
            ("ping", Some(id)) => send(&output, &success(id, json!({}))),
            ("tools/list", Some(id)) => send(
                &output,
                &success(id, json!({ "tools": tools::definitions() })),
            ),
            ("tools/call", Some(id)) => {
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    send(&output, &failure(id, -32602, "Missing tool name"));
                    continue;
                };
                if !tools::exists(name) {
                    send(
                        &output,
                        &failure(id, -32602, &format!("Unknown tool: {name}")),
                    );
                    continue;
                }
                let name = name.to_owned();
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let token = params
                    .get("_meta")
                    .and_then(|meta| meta.get("progressToken"))
                    .cloned();
                let key = id.to_string();
                let cancel = Cancellation::default();
                calls.lock().unwrap().insert(
                    key.clone(),
                    Call {
                        cancel: cancel.clone(),
                        withdrawn: false,
                    },
                );
                let (tools, output, calls) = (tools.clone(), output.clone(), calls.clone());
                workers.push(thread::spawn(move || {
                    let progress = Progress {
                        output: output.clone(),
                        token,
                    };
                    let result = tools.call(&name, &arguments, &cancel, &|message| {
                        progress.report(message)
                    });
                    let withdrawn = calls
                        .lock()
                        .unwrap()
                        .remove(&key)
                        .is_some_and(|call| call.withdrawn);
                    // A request the client cancelled gets no response.
                    if !withdrawn {
                        send(&output, &success(id, result));
                    }
                }));
            }
            (_, Some(id)) => send(&output, &failure(id, -32601, "Method not found")),
        }
        workers.retain(|worker| !worker.is_finished());
    }
    for call in calls.lock().unwrap().values() {
        call.cancel.cancel();
    }
    for worker in workers {
        let _ = worker.join();
    }
}

/// A running tool call. `withdrawn` when the client cancelled it, rather
/// than closing stdin.
struct Call {
    cancel: Cancellation,
    withdrawn: bool,
}

/// Tells the client a call is waiting on the person, when it asked to hear.
struct Progress {
    output: Output,
    token: Option<Value>,
}

impl Progress {
    fn report(&self, message: &str) {
        eprintln!("grant: {message}");
        if let Some(token) = &self.token {
            send(
                &self.output,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": { "progressToken": token, "progress": 0, "message": message },
                }),
            );
        }
    }
}

fn success(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn failure(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn send(output: &Output, message: &Value) {
    let Ok(mut line) = serde_json::to_string(message) else {
        return;
    };
    line.push('\n');
    if let Ok(mut output) = output.lock() {
        let _ = output
            .write_all(line.as_bytes())
            .and_then(|()| output.flush());
    }
}
