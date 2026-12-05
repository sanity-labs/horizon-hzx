use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Write;

use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockSpace {
    pub space_id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub role: String,
    #[serde(default)]
    pub persona_count: Option<u64>,
    #[serde(default)]
    pub member_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockSkill {
    pub name: String,
    pub kind: String,
    pub description: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockExecResponse {
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
    #[serde(default)]
    pub exit_code: i32,
    #[serde(default = "default_cwd")]
    pub cwd: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

fn default_cwd() -> String {
    "/workspace/home".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScriptedFault {
    /// Respond with HTTP 503 and optional Retry-After seconds.
    Http503 { retry_after_secs: Option<u64> },
    /// Sleep for `ms` milliseconds before handling normally.
    Delay { ms: u64 },
    /// Close the connection without writing an HTTP response (triggers exit 75 on exec).
    Disconnect,
    /// Wrap the normal JSON-RPC response in `text/event-stream`.
    Sse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockScenario {
    /// Valid user PATs.
    pub valid_tokens: Vec<String>,
    /// Space access keys (also starting with `persona_pat_`) that must return 401.
    #[serde(default)]
    pub rejected_space_keys: Vec<String>,
    /// Accessible spaces (used by `list_spaces` and `/mcp/<spaceId>`).
    pub spaces: Vec<MockSpace>,
    /// Core skills (used by `list_skills` and `read_skill`).
    #[serde(default)]
    pub skills: Vec<MockSkill>,
    /// Server remote-agent guide content.
    #[serde(default = "default_guide")]
    pub server_guide: String,
    /// Enable `/.well-known/oauth-protected-resource/mcp` (200 vs 404).
    #[serde(default = "default_true")]
    pub oauth_enabled: bool,
    /// Always respond using SSE (`text/event-stream`) instead of `application/json`.
    #[serde(default)]
    pub always_sse: bool,
    /// Ordered one-shot faults consumed on each POST `/mcp*` request.
    #[serde(default)]
    pub faults: VecDeque<ScriptedFault>,
    /// Ordered per-exec scripted responses (when non-empty, popped in order; last repeats if sticky).
    #[serde(default)]
    pub exec_script: VecDeque<MockExecResponse>,
    /// If true and `exec_script` has 1 item left, keep returning it instead of falling back to built-in evaluator.
    #[serde(default)]
    pub sticky_last_exec: bool,
    /// Simulated files under `/skills/core/...` or `/skills/local/...` for `cat <path>`.
    #[serde(default)]
    pub files: HashMap<String, String>,
}

fn default_guide() -> String {
    "# Horizon for remote agents\n\nMock server remote-agent guide.\n".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for MockScenario {
    fn default() -> Self {
        Self {
            valid_tokens: vec!["persona_pat_testtoken1234567890".to_string()],
            rejected_space_keys: vec!["persona_pat_spacekey1234567890".to_string()],
            spaces: vec![
                MockSpace {
                    space_id: "sp_alpha".to_string(),
                    name: "Alpha Shared".to_string(),
                    description: None,
                    role: "owner".to_string(),
                    persona_count: Some(1),
                    member_count: Some(2),
                },
                MockSpace {
                    space_id: "sp_beta".to_string(),
                    name: "Beta Lab".to_string(),
                    description: None,
                    role: "member".to_string(),
                    persona_count: Some(1),
                    member_count: Some(1),
                },
            ],
            skills: vec![
                MockSkill {
                    name: "using-threads".to_string(),
                    kind: "manual".to_string(),
                    description: "Work with Horizon threads.".to_string(),
                    content: "# using-threads\nPass explicit thread IDs.\n".to_string(),
                },
                MockSkill {
                    name: "when-planning-a-task".to_string(),
                    kind: "playbook".to_string(),
                    description: "Playbook for planning tasks.".to_string(),
                    content: "# when-planning-a-task\nPlan before acting.\n".to_string(),
                },
            ],
            server_guide: default_guide(),
            oauth_enabled: true,
            always_sse: false,
            faults: VecDeque::new(),
            exec_script: VecDeque::new(),
            sticky_last_exec: false,
            files: HashMap::from([(
                "/skills/core/using-threads/reference/extra.md".to_string(),
                "Extra reference doc.\n".to_string(),
            )]),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub body: String,
}

pub struct MockServer {
    pub url: String,
    state: Arc<Mutex<MockState>>,
    shutdown: Arc<Mutex<bool>>,
    handle: Option<JoinHandle<()>>,
}

struct MockState {
    scenario: MockScenario,
    requests: Vec<RecordedRequest>,
}

impl MockServer {
    pub fn start(scenario: MockScenario) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock port");
        let addr = listener.local_addr().expect("mock local_addr");
        let url = format!("http://127.0.0.1:{}", addr.port());
        let server = Server::from_listener(listener, None).expect("start tiny_http server");

        let state = Arc::new(Mutex::new(MockState {
            scenario,
            requests: Vec::new(),
        }));
        let shutdown = Arc::new(Mutex::new(false));

        let st = Arc::clone(&state);
        let sd = Arc::clone(&shutdown);
        let origin = url.clone();

        let handle = thread::spawn(move || loop {
            if *sd.lock().unwrap() {
                break;
            }
            match server.recv_timeout(Duration::from_millis(25)) {
                Ok(Some(req)) => handle_request(req, &st, &origin),
                Ok(None) => continue,
                Err(_) => break,
            }
        });

        Self {
            url,
            state,
            shutdown,
            handle: Some(handle),
        }
    }

    pub fn recorded_requests(&self) -> Vec<RecordedRequest> {
        self.state.lock().unwrap().requests.clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        *self.shutdown.lock().unwrap() = true;
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn json_header() -> Header {
    Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap()
}

fn sse_header() -> Header {
    Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..]).unwrap()
}

fn handle_request(mut req: Request, state: &Arc<Mutex<MockState>>, origin: &str) {
    let method = req.method().clone();
    let path = req.url().to_string();

    let mut body = String::new();
    let _ = req.as_reader().read_to_string(&mut body);

    {
        let mut st = state.lock().unwrap();
        st.requests.push(RecordedRequest {
            method: method.as_str().to_string(),
            path: path.clone(),
            body: body.clone(),
        });
    }

    // OAuth discovery probe
    if method == Method::Get && path == "/.well-known/oauth-protected-resource/mcp" {
        let enabled = state.lock().unwrap().scenario.oauth_enabled;
        if enabled {
            let payload = json!({
                "resource": format!("{origin}/mcp"),
                "authorization_servers": [origin],
                "scopes_supported": ["mcp"],
                "bearer_methods_supported": ["header"],
                "resource_name": "Horizon"
            })
            .to_string();
            let _ = req.respond(
                Response::from_string(payload)
                    .with_status_code(StatusCode(200))
                    .with_header(json_header()),
            );
        } else {
            let _ =
                req.respond(Response::from_string("Not found").with_status_code(StatusCode(404)));
        }
        return;
    }

    // Only /mcp and /mcp/<spaceId>
    let scoped_space = if path == "/mcp" {
        None
    } else if let Some(rest) = path.strip_prefix("/mcp/") {
        if rest.is_empty() || rest.contains('/') {
            let _ = req.respond(
                Response::from_string(r#"{"error":"not found"}"#)
                    .with_status_code(StatusCode(404))
                    .with_header(json_header()),
            );
            return;
        }
        Some(rest.to_string())
    } else {
        let _ = req.respond(
            Response::from_string(r#"{"error":"not found"}"#)
                .with_status_code(StatusCode(404))
                .with_header(json_header()),
        );
        return;
    };

    // Method check (405 on GET/DELETE)
    if method != Method::Post {
        let _ = req.respond(
            Response::from_string(r#"{"error":"method not allowed (stateless MCP endpoint)"}"#)
                .with_status_code(StatusCode(405))
                .with_header(json_header()),
        );
        return;
    }

    // Check fault queue before normal response
    let fault = {
        let mut st = state.lock().unwrap();
        st.scenario.faults.pop_front()
    };

    let mut force_sse = state.lock().unwrap().scenario.always_sse;
    if let Some(f) = fault {
        match f {
            ScriptedFault::Http503 { retry_after_secs } => {
                let mut resp = Response::from_string(r#"{"error":"temporarily unavailable"}"#)
                    .with_status_code(StatusCode(503))
                    .with_header(json_header());
                if let Some(s) = retry_after_secs {
                    resp.add_header(
                        Header::from_bytes(&b"Retry-After"[..], s.to_string().as_bytes()).unwrap(),
                    );
                }
                let _ = req.respond(resp);
                return;
            }
            ScriptedFault::Delay { ms } => {
                thread::sleep(Duration::from_millis(ms));
            }
            ScriptedFault::Disconnect => {
                // Write a broken chunked response so tiny_http flushes immediately and the client
                // fails mid-response (post-write error -> exit 75 outcome_unknown).
                let mut writer = req.into_writer();
                let _ = writer.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n!broken\r\n",
                );
                let _ = writer.flush();
                return;
            }
            ScriptedFault::Sse => {
                force_sse = true;
            }
        }
    }

    // Check Authorization header
    let auth_header = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("authorization"))
        .map(|h| h.value.as_str().to_string());

    let token_valid = {
        let st = state.lock().unwrap();
        match auth_header
            .as_deref()
            .and_then(|v| v.strip_prefix("Bearer "))
        {
            Some(tok) => {
                st.scenario.valid_tokens.iter().any(|t| t == tok)
                    && !st.scenario.rejected_space_keys.iter().any(|t| t == tok)
            }
            None => false,
        }
    };

    if !token_valid {
        let www_val = if scoped_space.is_some() {
            r#"Bearer realm="persona", error="invalid_token""#.to_string()
        } else {
            format!(
                r#"Bearer realm="persona", error="invalid_token", resource_metadata="{origin}/.well-known/oauth-protected-resource/mcp""#
            )
        };
        let mut resp = Response::from_string(r#"{"error":"unauthorized"}"#)
            .with_status_code(StatusCode(401))
            .with_header(json_header());
        resp.add_header(Header::from_bytes(&b"WWW-Authenticate"[..], www_val.as_bytes()).unwrap());
        let _ = req.respond(resp);
        return;
    }

    // Check Accept header (both application/json and text/event-stream mandatory)
    let accept = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("accept"))
        .map(|h| h.value.as_str().to_ascii_lowercase())
        .unwrap_or_default();
    if !accept.contains("application/json") || !accept.contains("text/event-stream") {
        let payload = json!({
            "jsonrpc": "2.0",
            "error": {
                "code": -32000,
                "message": "Not Acceptable: Client must accept both application/json and text/event-stream"
            },
            "id": null
        })
        .to_string();
        let _ = req.respond(
            Response::from_string(payload)
                .with_status_code(StatusCode(406))
                .with_header(json_header()),
        );
        return;
    }

    // Check MCP-Protocol-Version header if supplied
    if let Some(pv) = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("mcp-protocol-version"))
        .map(|h| h.value.as_str())
    {
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&pv) {
            let payload = json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32000,
                    "message": format!("Bad Request: Unsupported protocol version: {pv}")
                },
                "id": null
            })
            .to_string();
            let _ = req.respond(
                Response::from_string(payload)
                    .with_status_code(StatusCode(400))
                    .with_header(json_header()),
            );
            return;
        }
    }

    // If scoped, verify space exists (404 information hiding)
    if let Some(ref sid) = scoped_space {
        let exists = state
            .lock()
            .unwrap()
            .scenario
            .spaces
            .iter()
            .any(|s| &s.space_id == sid);
        if !exists {
            let _ = req.respond(
                Response::from_string(r#"{"error":"not found"}"#)
                    .with_status_code(StatusCode(404))
                    .with_header(json_header()),
            );
            return;
        }
    }

    // Parse JSON-RPC request
    let rpc: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(_) => {
            let payload = json!({
                "jsonrpc": "2.0",
                "error": { "code": -32700, "message": "Parse error" },
                "id": null
            })
            .to_string();
            let _ = req.respond(
                Response::from_string(payload)
                    .with_status_code(StatusCode(400))
                    .with_header(json_header()),
            );
            return;
        }
    };

    let id = rpc.get("id").cloned().unwrap_or(Value::Null);
    let method_name = rpc.get("method").and_then(Value::as_str).unwrap_or("");
    let params = rpc.get("params").cloned().unwrap_or_else(|| json!({}));

    let response_json = match method_name {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": "horizon-mock", "version": "1.0.0" }
            }
        }),
        "tools/list" => {
            let tools = if scoped_space.is_some() {
                json!([
                    { "name": "exec" },
                    { "name": "read_guide" },
                    { "name": "list_skills" },
                    { "name": "read_skill" }
                ])
            } else {
                json!([
                    { "name": "list_spaces" },
                    { "name": "exec" },
                    { "name": "read_guide" },
                    { "name": "list_skills" },
                    { "name": "read_skill" }
                ])
            };
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tools }
            })
        }
        "tools/call" => handle_tool_call(id, &params, scoped_space.as_deref(), state),
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        }),
    };

    if force_sse {
        let sse_body = format!(
            "event: message\ndata: {}\n\n",
            serde_json::to_string(&response_json).unwrap()
        );
        let _ = req.respond(
            Response::from_string(sse_body)
                .with_status_code(StatusCode(200))
                .with_header(sse_header()),
        );
    } else {
        let _ = req.respond(
            Response::from_string(response_json.to_string())
                .with_status_code(StatusCode(200))
                .with_header(json_header()),
        );
    }
}

fn tool_ok(id: Value, text: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": text }]
        }
    })
}

fn tool_err(id: Value, text: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": text }],
            "isError": true
        }
    })
}

fn handle_tool_call(
    id: Value,
    params: &Value,
    scoped_space: Option<&str>,
    state: &Arc<Mutex<MockState>>,
) -> Value {
    let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    match tool_name {
        "list_spaces" => {
            if scoped_space.is_some() {
                return tool_err(
                    id,
                    "MCP error -32602: Tool list_spaces not found".to_string(),
                );
            }
            let spaces = state.lock().unwrap().scenario.spaces.clone();
            tool_ok(id, json!({ "spaces": spaces }).to_string())
        }
        "list_skills" => {
            let skills: Vec<Value> = state
                .lock()
                .unwrap()
                .scenario
                .skills
                .iter()
                .map(|s| {
                    json!({
                        "name": s.name,
                        "kind": s.kind,
                        "description": s.description,
                    })
                })
                .collect();
            tool_ok(id, json!({ "skills": skills }).to_string())
        }
        "read_skill" => {
            let name = args.get("name").and_then(Value::as_str).unwrap_or("");
            let found = state
                .lock()
                .unwrap()
                .scenario
                .skills
                .iter()
                .find(|s| s.name == name)
                .map(|s| s.content.clone());
            match found {
                Some(content) => tool_ok(id, content),
                None => tool_err(id, format!("unknown skill: {name}")),
            }
        }
        "read_guide" => {
            let guide = state.lock().unwrap().scenario.server_guide.clone();
            tool_ok(id, guide)
        }
        "exec" => {
            // Determine target space: scoped URL wins (extra space_id arg is silently ignored).
            let target_space = match scoped_space {
                Some(s) => s.to_string(),
                None => match args.get("space_id").and_then(Value::as_str) {
                    Some(s) => {
                        let exists = state
                            .lock()
                            .unwrap()
                            .scenario
                            .spaces
                            .iter()
                            .any(|sp| sp.space_id == s);
                        if !exists {
                            return tool_err(id, "space not found".to_string());
                        }
                        s.to_string()
                    }
                    None => return tool_err(id, "space not found".to_string()),
                },
            };
            let _ = target_space;

            let command = args.get("command").and_then(Value::as_str).unwrap_or("");
            let cwd = args
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or("/workspace/home")
                .to_string();
            let mut env: BTreeMap<String, String> = args
                .get("env")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default();

            // Simulate 1 MiB server rejection if caller bypassed client cap
            let approx_size = command.len()
                + env
                    .iter()
                    .map(|(k, v)| k.len() + v.len() + 2)
                    .sum::<usize>();
            if approx_size > 1_048_576 {
                let res = MockExecResponse {
                    stdout: String::new(),
                    stderr: format!(
                        "environment is too large for a shell machine ({approx_size} bytes, limit 1048576): reload the terminal or unset large variables"
                    ),
                    exit_code: 1,
                    cwd,
                    env,
                };
                return tool_err(id, serde_json::to_string(&res).unwrap());
            }

            // Pop scripted exec response if configured
            let scripted = {
                let mut st = state.lock().unwrap();
                if st.scenario.exec_script.len() == 1 && st.scenario.sticky_last_exec {
                    st.scenario.exec_script.front().cloned()
                } else {
                    st.scenario.exec_script.pop_front()
                }
            };

            let res = if let Some(s) = scripted {
                s
            } else {
                eval_mock_command(command, cwd, &mut env, state)
            };

            let payload = serde_json::to_string(&res).unwrap();
            if res.exit_code == 0 {
                tool_ok(id, payload)
            } else {
                tool_err(id, payload)
            }
        }
        other => tool_err(id, format!("MCP error -32602: Tool {other} not found")),
    }
}

fn eval_mock_command(
    command: &str,
    mut cwd: String,
    env: &mut BTreeMap<String, String>,
    state: &Arc<Mutex<MockState>>,
) -> MockExecResponse {
    // Support `cat '<path>'` against scenario.files
    if let Some(rest) = command.strip_prefix("cat ") {
        let path = rest.trim().trim_matches('\'').trim_matches('"');
        if let Some(content) = state.lock().unwrap().scenario.files.get(path).cloned() {
            env.insert("PWD".to_string(), cwd.clone());
            env.insert("?".to_string(), "0".to_string());
            return MockExecResponse {
                stdout: content,
                stderr: String::new(),
                exit_code: 0,
                cwd,
                env: env.clone(),
            };
        }
        return MockExecResponse {
            stdout: String::new(),
            stderr: format!("cat: {path}: No such file or directory\n"),
            exit_code: 1,
            cwd,
            env: env.clone(),
        };
    }

    // Simple session round-trip helpers for mock tests:
    // `cd <dir>`, `SET K=V`, `GET K`, `pwd`, `echo <text>`
    let mut stdout = String::new();
    let mut stderr = String::new();
    let mut exit_code = 0;

    if command == "pwd" {
        stdout = format!("{cwd}\n");
    } else if let Some(dir) = command.strip_prefix("cd ") {
        cwd = dir.trim().to_string();
    } else if let Some(assign) = command.strip_prefix("LOCAL=") {
        // Simulate unexported variable round-trip
        env.insert("LOCAL".to_string(), assign.trim().to_string());
    } else if command == "echo $LOCAL" {
        stdout = format!("{}\n", env.get("LOCAL").cloned().unwrap_or_default());
    } else if command == "TRUNC_A" {
        stdout = "line1\n... (truncated: 801 lines, 41KB) full output: /workspace/home/.out/01MOCKTRUNCATIONAAAA000001.txt\nlast\n".to_string();
    } else if command == "TRUNC_B" {
        stdout = "single…\n... (truncated lines, 29KB) full output: /workspace/home/.out/01MOCKTRUNCATIONBBBB000002.txt\n".to_string();
    } else if command == "CANCELLED" {
        stderr = "[cancelled by client]\n".to_string();
        exit_code = 130;
    } else if let Some(code_str) = command.strip_prefix("exit ") {
        exit_code = code_str.trim().parse::<i32>().unwrap_or(1);
    } else {
        stdout = format!("{command}\n");
    }

    env.insert("PWD".to_string(), cwd.clone());
    env.insert("?".to_string(), exit_code.to_string());
    MockExecResponse {
        stdout,
        stderr,
        exit_code,
        cwd,
        env: env.clone(),
    }
}
