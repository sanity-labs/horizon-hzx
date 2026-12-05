use assert_cmd::Command;
use hzx_mock::{MockExecResponse, MockScenario, MockServer, MockSpace, ScriptedFault};
use predicates::prelude::*;
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::thread;
use tempfile::TempDir;

const TEST_PAT: &str = "persona_pat_testtoken1234567890";
const SPACE_KEY: &str = "persona_pat_spacekey1234567890";

struct TestEnv {
    dir: TempDir,
}

impl TestEnv {
    fn new() -> Self {
        Self {
            dir: TempDir::new().expect("tempdir"),
        }
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(assert_cmd::cargo::cargo_bin!("hzx"));
        c.env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_STATE_HOME", self.dir.path().join("state"))
            .env("XDG_CACHE_HOME", self.dir.path().join("cache"));
        c
    }

    fn cmd_authed(&self, origin: &str) -> Command {
        let mut c = self.cmd();
        c.env("HZX_ORIGIN", origin).env("HZX_TOKEN", TEST_PAT);
        c
    }
}

#[test]
fn no_args_prints_help_and_exits_zero() {
    let env = TestEnv::new();
    let no_args_out = env
        .cmd()
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "New to Horizon or hzx (human or agent)? Run `hzx guide`.",
        ))
        .get_output()
        .stdout
        .clone();
    let flag_help_out = env
        .cmd()
        .arg("--help")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        no_args_out, flag_help_out,
        "hzx with no args must produce byte-for-byte identical output to `hzx --help`"
    );
    let help = String::from_utf8(no_args_out).unwrap();
    assert!(help.contains("Usage: hzx"));
    assert!(help.contains("exec"));
    assert!(help.contains("wait"));
}

#[test]
fn guide_embedded_skill_and_server_with_footnote() {
    let env = TestEnv::new();
    env.cmd()
        .arg("guide")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "external agent accessing Horizon as a guest",
        ))
        .stdout(predicate::str::contains("threads snapshot"));

    env.cmd()
        .args(["guide", "--skill"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("---\nname: hzx\n"));

    let server = MockServer::start(MockScenario::default());
    env.cmd_authed(&server.url)
        .args(["guide", "--server"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Mock server remote-agent guide."))
        .stdout(predicate::str::contains("exported and unexported"))
        .stdout(predicate::str::contains("180 s"));
}

#[test]
fn version_and_completions() {
    let env = TestEnv::new();
    env.cmd()
        .arg("version")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("hzx "));

    let out = env
        .cmd()
        .args(["version", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["name"], "hzx");

    env.cmd()
        .args(["completions", "zsh"])
        .assert()
        .success()
        .stdout(predicate::str::contains("#compdef hzx"));
}

#[test]
fn auth_login_status_logout_and_space_key_hint() {
    let server = MockServer::start(MockScenario::default());
    let env = TestEnv::new();

    // Space access key must fail 401 -> exit 77 with exact hint
    env.cmd()
        .args(["auth", "login", "--origin", &server.url, "--store", "file"])
        .write_stdin(format!("{SPACE_KEY}\n"))
        .assert()
        .code(77)
        .stderr(predicate::str::contains("hzx: auth_invalid:"))
        .stderr(predicate::str::contains("space access key"))
        .stderr(predicate::str::contains("persona_pat_"));

    // Valid PAT succeeds, stores in file, prints random prefix (never full token!)
    let login_out = env
        .cmd()
        .args(["auth", "login", "--origin", &server.url, "--store", "file"])
        .write_stdin(format!("{TEST_PAT}\n"))
        .assert()
        .success()
        .stdout(predicate::str::contains("testtoke…"))
        .stdout(predicate::str::contains("Alpha Shared"))
        .get_output()
        .stdout
        .clone();
    assert!(!String::from_utf8_lossy(&login_out).contains(TEST_PAT));

    // auth status reads stored file token
    let status_out = env
        .cmd()
        .args(["auth", "status", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let status_json: Value = serde_json::from_slice(&status_out).unwrap();
    assert_eq!(status_json["authenticated"], true);
    assert!(status_json["token_source"]
        .as_str()
        .unwrap()
        .starts_with("file:"));

    // HZX_TOKEN always takes precedence over stored token
    let env_status = env
        .cmd()
        .env("HZX_TOKEN", TEST_PAT)
        .args(["auth", "status", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let env_json: Value = serde_json::from_slice(&env_status).unwrap();
    assert_eq!(env_json["token_source"], "env:HZX_TOKEN");

    // auth logout deletes stored token and reminds to revoke in UI
    env.cmd()
        .args(["auth", "logout"])
        .assert()
        .success()
        .stderr(predicate::str::contains("revoke"));

    // After logout, auth status fails 77 (missing)
    env.cmd().args(["auth", "status"]).assert().code(77);
}

#[test]
fn config_layers_profiles_and_ignores_dot_horizon() {
    let server = MockServer::start(MockScenario::default());
    let env = TestEnv::new();

    // Place a `.horizon` file in working directory; v1 must neither read nor warn about it.
    fs::write(
        env.dir.path().join(".horizon"),
        "space = \"should_not_be_read\"\n",
    )
    .unwrap();

    // Login under profile "work"
    env.cmd()
        .current_dir(env.dir.path())
        .args([
            "auth",
            "login",
            "--profile",
            "work",
            "--origin",
            &server.url,
            "--store",
            "file",
        ])
        .write_stdin(format!("{TEST_PAT}\n"))
        .assert()
        .success();

    env.cmd()
        .current_dir(env.dir.path())
        .args(["profile", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("work"));

    env.cmd()
        .current_dir(env.dir.path())
        .args(["profile", "use", "work"])
        .assert()
        .success();

    let cfg_out = env
        .cmd()
        .current_dir(env.dir.path())
        .env("HZX_SPACE", "sp_beta")
        .args(["config", "show", "--sources", "--json"])
        .assert()
        .success()
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();
    let cfg: Value = serde_json::from_slice(&cfg_out).unwrap();
    assert_eq!(cfg["profile"]["value"], "work");
    assert_eq!(cfg["origin"]["source"], "profile:work");
    assert_eq!(cfg["space"]["value"], "sp_beta");
    assert_eq!(cfg["space"]["source"], "env");
}

#[test]
fn token_command_resolves_without_shell_and_debug_redacts_token() {
    let server = MockServer::start(MockScenario::default());
    let env = TestEnv::new();

    let cfg_dir = env.dir.path().join("config").join("hzx");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("config.toml"),
        format!(
            "default_profile = \"cmd\"\n\n[profiles.cmd]\norigin = \"{}\"\ntoken_command = [\"/bin/echo\", \"{}\"]\n",
            server.url, TEST_PAT
        ),
    )
    .unwrap();

    let out = env
        .cmd()
        .args(["--debug", "spaces", "--json"])
        .assert()
        .success()
        .get_output()
        .clone();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Authorization: [STRIPPED]"));
    assert!(!stderr.contains(TEST_PAT));

    let spaces: Value = serde_json::from_slice(&out.stdout).unwrap();
    insta::assert_json_snapshot!("spaces_list_json", spaces);
}

#[test]
fn space_resolution_ambiguous_and_not_found() {
    let mut scenario = MockScenario::default();
    scenario.spaces.push(MockSpace {
        space_id: "sp_alpha_2".to_string(),
        name: "Alpha Shared".to_string(),
        description: None,
        role: "member".to_string(),
        persona_count: Some(1),
        member_count: Some(3),
    });
    let server = MockServer::start(scenario);
    let env = TestEnv::new();

    // Ambiguous name -> exit 64 listing candidates
    env.cmd_authed(&server.url)
        .args(["exec", "--space", "Alpha Shared", "pwd"])
        .assert()
        .code(64)
        .stderr(predicate::str::contains("ambiguous"))
        .stderr(predicate::str::contains("sp_alpha"))
        .stderr(predicate::str::contains("sp_alpha_2"));

    // Unique name resolves to sp_beta and hits /mcp/sp_beta
    env.cmd_authed(&server.url)
        .args(["exec", "--space", "Beta Lab", "pwd"])
        .assert()
        .success()
        .stdout("/workspace/home\n");
    assert!(server
        .recorded_requests()
        .iter()
        .any(|r| r.path == "/mcp/sp_beta"));

    // Nonexistent space ID hits scoped route -> 404 -> exit 79
    env.cmd_authed(&server.url)
        .args(["exec", "--space", "sp_missing", "pwd"])
        .assert()
        .code(79)
        .stderr(predicate::str::contains("space not found or not a member"));

    // Missing space -> exit 64 suggesting `hzx spaces`
    env.cmd_authed(&server.url)
        .args(["exec", "pwd"])
        .assert()
        .code(64)
        .stderr(predicate::str::contains("hzx spaces"));
}

#[test]
fn skills_list_read_supporting_file_retry_and_sse() {
    let mut scenario = MockScenario::default();
    // Inject a 503 with Retry-After: 0 followed by SSE mode to verify both idempotent retry and SSE parsing!
    scenario.faults.push_back(ScriptedFault::Http503 {
        retry_after_secs: Some(0),
    });
    scenario.faults.push_back(ScriptedFault::Sse);

    let server = MockServer::start(scenario);
    let env = TestEnv::new();

    // Works without --space (falls back to unscoped /mcp), retries 503, parses SSE!
    let out = env
        .cmd_authed(&server.url)
        .args(["skills", "list", "--kind", "playbook", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let skills: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(skills.as_array().unwrap().len(), 1);
    assert_eq!(skills[0]["name"], "when-planning-a-task");

    // Read skill
    env.cmd_authed(&server.url)
        .args(["skills", "read", "using-threads"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Pass explicit thread IDs."));

    // Unknown skill -> exit 79
    env.cmd_authed(&server.url)
        .args(["skills", "read", "does-not-exist"])
        .assert()
        .code(79)
        .stderr(predicate::str::contains("unknown skill"));

    // Supporting file via --file
    env.cmd_authed(&server.url)
        .args([
            "skills",
            "read",
            "--space",
            "sp_alpha",
            "using-threads",
            "--file",
            "reference/extra.md",
        ])
        .assert()
        .success()
        .stdout("Extra reference doc.\n");

    // Path traversal rejected
    env.cmd_authed(&server.url)
        .args([
            "skills",
            "read",
            "--space",
            "sp_alpha",
            "using-threads",
            "--file",
            "../etc/passwd",
        ])
        .assert()
        .code(64);
}

#[test]
fn exec_passthrough_json_truncation_heredoc_cap_disconnect_and_cancelled() {
    let server = MockServer::start(MockScenario::default());
    let env = TestEnv::new();

    // Remote non-zero exit passthrough in text mode
    env.cmd_authed(&server.url)
        .args(["exec", "--space", "sp_alpha", "exit 42"])
        .assert()
        .code(42);

    // JSON mode exits 0 on remote non-zero exit
    let json_out = env
        .cmd_authed(&server.url)
        .args(["exec", "--space", "sp_alpha", "--json", "exit 42"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let val: Value = serde_json::from_slice(&json_out).unwrap();
    insta::assert_json_snapshot!("exec_nonzero_json", val);

    // Truncation variant A & B hints on stderr + structured JSON
    env.cmd_authed(&server.url)
        .args(["exec", "--space", "sp_alpha", "TRUNC_A"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "hzx: stdout truncated; full output at /workspace/home/.out/01MOCKTRUNCATIONAAAA000001.txt",
        ));

    let tb = env
        .cmd_authed(&server.url)
        .args(["exec", "--space", "sp_alpha", "--json", "TRUNC_B"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let tb_val: Value = serde_json::from_slice(&tb).unwrap();
    assert_eq!(tb_val["truncated"]["stdout"], true);
    assert_eq!(
        tb_val["full_output"]["stdout"],
        "/workspace/home/.out/01MOCKTRUNCATIONBBBB000002.txt"
    );

    // Remote 130 [cancelled...] maps to 75
    env.cmd_authed(&server.url)
        .args(["exec", "--space", "sp_alpha", "CANCELLED"])
        .assert()
        .code(75)
        .stderr(predicate::str::contains("outcome_unknown"));

    // Script file (-f) + --stdin-file heredoc wrapping
    let script = env.dir.path().join("run.sh");
    fs::write(&script, "cat").unwrap();
    let data = env.dir.path().join("msg.txt");
    fs::write(&data, "literal $VAR `cmd`\n").unwrap();
    env.cmd_authed(&server.url)
        .args([
            "exec",
            "--space",
            "sp_alpha",
            "-f",
            script.to_str().unwrap(),
            "--stdin-file",
            data.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("<<'HZX_EOF_"))
        .stdout(predicate::str::contains("literal $VAR `cmd`"));

    // 1 MiB client-side guard refuses before sending!
    let big_file = env.dir.path().join("big.txt");
    fs::write(&big_file, "x".repeat(1_050_000)).unwrap();
    let before_count = server.recorded_requests().len();
    env.cmd_authed(&server.url)
        .args([
            "exec",
            "--space",
            "sp_alpha",
            "--stdin-file",
            big_file.to_str().unwrap(),
            "cat",
        ])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("payload_too_large"));
    // No new exec request sent (note: spaces cache already populated, so 0 requests total!)
    assert_eq!(server.recorded_requests().len(), before_count);

    // Disconnect mid-exec -> exit 75 outcome_unknown, NEVER retried!
    let mut disc_scenario = MockScenario::default();
    disc_scenario.faults.push_back(ScriptedFault::Disconnect);
    let disc_server = MockServer::start(disc_scenario);
    // Warm spaces cache via another call? No, pass direct space ID after priming cache with spaces
    // Actually let's put spaces first, or pass no faults on list_spaces by having Disconnect on 2nd req?
    // Wait: list_spaces runs first on cold cache! Let's seed cache by running `spaces` on a clean server or
    // pushing fault after warming: easier — just add 1 no-op Delay(0) for list_spaces? Even better:
    // put Disconnect as 2nd request? Wait: let's warm spaces cache first with a separate MockServer? No, cache keys on origin!
    // Let's write a tiny Delay(1) for list_spaces, then Disconnect for exec!
    drop(disc_server);
    let mut disc_scenario2 = MockScenario::default();
    disc_scenario2
        .faults
        .push_back(ScriptedFault::Delay { ms: 1 }); // list_spaces
    disc_scenario2.faults.push_back(ScriptedFault::Disconnect); // exec
    let disc_server2 = MockServer::start(disc_scenario2);

    env.cmd_authed(&disc_server2.url)
        .args(["exec", "--space", "sp_alpha", "echo risky"])
        .assert()
        .code(75)
        .stderr(predicate::str::contains("outcome_unknown"));
    let exec_reqs: Vec<_> = disc_server2
        .recorded_requests()
        .into_iter()
        .filter(|r| r.path == "/mcp/sp_alpha")
        .collect();
    assert_eq!(
        exec_reqs.len(),
        1,
        "exec must NEVER auto-retry after disconnect"
    );
}

#[test]
fn sessions_roundtrip_unexported_vars_hide_values_by_default_and_serialize_processes() {
    let server = MockServer::start(MockScenario::default());
    let env = TestEnv::new();

    // Persist cwd and unexported LOCAL variable in session "agent1"
    env.cmd_authed(&server.url)
        .args([
            "exec",
            "--space",
            "sp_alpha",
            "--session",
            "agent1",
            "cd /workspace/sub",
        ])
        .assert()
        .success();
    env.cmd_authed(&server.url)
        .args([
            "exec",
            "--space",
            "sp_alpha",
            "--session",
            "agent1",
            "LOCAL=secret_val",
        ])
        .assert()
        .success();
    env.cmd_authed(&server.url)
        .args(["exec", "--space", "sp_alpha", "--session", "agent1", "pwd"])
        .assert()
        .success()
        .stdout("/workspace/sub\n");
    env.cmd_authed(&server.url)
        .args([
            "exec",
            "--space",
            "sp_alpha",
            "--session",
            "agent1",
            "echo $LOCAL",
        ])
        .assert()
        .success()
        .stdout("secret_val\n");

    // Stateless call in same space still starts at /workspace/home with empty LOCAL
    env.cmd_authed(&server.url)
        .args(["exec", "--space", "sp_alpha", "pwd"])
        .assert()
        .success()
        .stdout("/workspace/home\n");

    // session show prints variable names only (NOT values), and `?` was dropped!
    env.cmd_authed(&server.url)
        .args(["session", "show", "--space", "sp_alpha", "agent1"])
        .assert()
        .success()
        .stdout(predicate::str::contains("LOCAL"))
        .stdout(predicate::str::contains("secret_val").not())
        .stdout(predicate::str::contains("  ?\n").not());

    // session show --values includes the value
    env.cmd_authed(&server.url)
        .args([
            "session", "show", "--space", "sp_alpha", "agent1", "--values",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("LOCAL=secret_val"));

    // session list, rm, clear
    env.cmd_authed(&server.url)
        .args(["session", "list", "--space", "sp_alpha"])
        .assert()
        .success()
        .stdout(predicate::str::contains("agent1"));

    // Two concurrent processes sharing session "shared" serialize via flock without losing updates
    let mut conc_scenario = MockScenario::default();
    conc_scenario
        .faults
        .push_back(ScriptedFault::Delay { ms: 1 }); // spaces
    conc_scenario
        .faults
        .push_back(ScriptedFault::Delay { ms: 200 }); // proc 1
    let conc_server = MockServer::start(conc_scenario);

    // Prime spaces cache for conc_server
    env.cmd_authed(&conc_server.url)
        .arg("spaces")
        .assert()
        .success();

    let dir_path = env.dir.path().to_path_buf();
    let url1 = conc_server.url.clone();
    let url2 = conc_server.url.clone();

    let h1 = thread::spawn(move || {
        Command::new(assert_cmd::cargo::cargo_bin!("hzx"))
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &dir_path)
            .env("XDG_CONFIG_HOME", dir_path.join("config"))
            .env("XDG_STATE_HOME", dir_path.join("state"))
            .env("XDG_CACHE_HOME", dir_path.join("cache"))
            .env("HZX_ORIGIN", &url1)
            .env("HZX_TOKEN", TEST_PAT)
            .args([
                "exec",
                "--space",
                "sp_alpha",
                "--session",
                "shared",
                "LOCAL=from_p1",
            ])
            .assert()
            .success();
    });

    thread::sleep(std::time::Duration::from_millis(40));
    let dir_path2 = env.dir.path().to_path_buf();
    let h2 = thread::spawn(move || {
        Command::new(assert_cmd::cargo::cargo_bin!("hzx"))
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &dir_path2)
            .env("XDG_CONFIG_HOME", dir_path2.join("config"))
            .env("XDG_STATE_HOME", dir_path2.join("state"))
            .env("XDG_CACHE_HOME", dir_path2.join("cache"))
            .env("HZX_ORIGIN", &url2)
            .env("HZX_TOKEN", TEST_PAT)
            .args([
                "exec",
                "--space",
                "sp_alpha",
                "--session",
                "shared",
                "cd /workspace/after_p1",
            ])
            .assert()
            .success();
    });

    h1.join().unwrap();
    h2.join().unwrap();

    // Both updates survived because proc 2 waited for proc 1's lock!
    env.cmd_authed(&conc_server.url)
        .args([
            "exec",
            "--space",
            "sp_alpha",
            "--session",
            "shared",
            "echo $LOCAL",
        ])
        .assert()
        .success()
        .stdout("from_p1\n");
    env.cmd_authed(&conc_server.url)
        .args(["exec", "--space", "sp_alpha", "--session", "shared", "pwd"])
        .assert()
        .success()
        .stdout("/workspace/after_p1\n");

    env.cmd_authed(&server.url)
        .args(["session", "rm", "--space", "sp_alpha", "agent1"])
        .assert()
        .success();
    env.cmd_authed(&server.url)
        .args(["session", "clear", "--space", "sp_alpha"])
        .assert()
        .success();
}

#[test]
fn wait_records_reports_persona_reply_exactly_once_across_two_invocations() {
    let poll1 = "\
t-0lpmzm  Live test
events:
  2026-12-05T11:00:00.000Z  mcp:alice  message
      Initial prompt
";
    let poll2 = "\
t-0lpmzm  Live test
events:
  2026-12-05T11:00:00.000Z  mcp:alice  message
      Initial prompt
  2026-12-05T11:00:02.000Z  mcp:bob  message
      Excluded MCP note
";
    let poll3 = "\
t-0lpmzm  Live test
events:
  2026-12-05T11:00:00.000Z  mcp:alice  message
      Initial prompt
  2026-12-05T11:00:02.000Z  mcp:bob  message
      Excluded MCP note
  2026-12-05T11:00:04.000Z  host/t-0lpmzm/1  message
      Inert model fixture response.
";
    let poll4 = "\
t-0lpmzm  Live test
events:
  2026-12-05T11:00:00.000Z  mcp:alice  message
      Initial prompt
  2026-12-05T11:00:02.000Z  mcp:bob  message
      Excluded MCP note
  2026-12-05T11:00:04.000Z  host/t-0lpmzm/1  message
      Inert model fixture response.
  2026-12-05T11:00:10.000Z  host/t-0lpmzm/1  message
      Inert model fixture response.
";

    let mk = |s: &str| MockExecResponse {
        stdout: s.to_string(),
        stderr: String::new(),
        exit_code: 0,
        cwd: "/workspace/home".to_string(),
        env: BTreeMap::new(),
    };

    let scenario = MockScenario {
        exec_script: VecDeque::from([
            mk(poll1),
            mk(poll2),
            mk(poll3),
            // Invocation 2 starts by seeing poll3 (already reported!), then poll4 has a new reply:
            mk(poll3),
            mk(poll4),
        ]),
        ..Default::default()
    };
    let server = MockServer::start(scenario);
    let env = TestEnv::new();

    // Invocation 1: catches reply 1 on poll 3
    let out1 = env
        .cmd_authed(&server.url)
        .args([
            "wait",
            "--space",
            "sp_alpha",
            "--interval",
            "2s",
            "--jitter",
            "0%",
            "--timeout",
            "30s",
            "--records",
            r"^  \d{4}-\d\d-\d\dT[\d:.]+Z  ",
            "--match",
            r"(?m)^  \S+  \S+  message$",
            "--exclude",
            r"(?m)^  \S+  mcp:",
            "--cursor",
            "t-0lpmzm",
            "--json",
            "--",
            "threads show t-0lpmzm --full",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let j1: Value = serde_json::from_slice(&out1).unwrap();
    assert_eq!(j1["matched"], true);
    assert_eq!(j1["polls"], 3);
    let new1 = j1["new"].as_array().unwrap();
    assert_eq!(new1.len(), 1);
    assert!(new1[0].as_str().unwrap().contains("11:00:04.000Z"));

    // Invocation 2: does NOT re-report 11:00:04.000Z, catches 11:00:10.000Z (even though body is identical!)
    let out2 = env
        .cmd_authed(&server.url)
        .args([
            "wait",
            "--space",
            "sp_alpha",
            "--interval",
            "2s",
            "--jitter",
            "0%",
            "--timeout",
            "30s",
            "--records",
            r"^  \d{4}-\d\d-\d\dT[\d:.]+Z  ",
            "--match",
            r"(?m)^  \S+  \S+  message$",
            "--exclude",
            r"(?m)^  \S+  mcp:",
            "--cursor",
            "t-0lpmzm",
            "--json",
            "--",
            "threads show t-0lpmzm --full",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let j2: Value = serde_json::from_slice(&out2).unwrap();
    assert_eq!(j2["matched"], true);
    assert_eq!(j2["polls"], 2);
    let new2 = j2["new"].as_array().unwrap();
    assert_eq!(new2.len(), 1);
    assert!(new2[0].as_str().unwrap().contains("11:00:10.000Z"));

    // Cursor management
    env.cmd_authed(&server.url)
        .args(["cursors", "list", "--space", "sp_alpha"])
        .assert()
        .success()
        .stdout(predicate::str::contains("t-0lpmzm"));
    env.cmd_authed(&server.url)
        .args(["wait", "--space", "sp_alpha", "--reset-cursor", "t-0lpmzm"])
        .assert()
        .success();
}

#[test]
fn wait_jq_stream_and_timeout_json() {
    let mk = |s: &str| MockExecResponse {
        stdout: s.to_string(),
        stderr: String::new(),
        exit_code: 0,
        cwd: "/workspace/home".to_string(),
        env: BTreeMap::new(),
    };

    let scenario = MockScenario {
        exec_script: VecDeque::from([
            mk(r#"{"status":"running"}"#),
            mk(r#"{"status":"done","ok":true}"#),
        ]),
        ..Default::default()
    };
    let server = MockServer::start(scenario);
    let env = TestEnv::new();

    let out = env
        .cmd_authed(&server.url)
        .args([
            "wait",
            "--space",
            "sp_alpha",
            "--interval",
            "2s",
            "--jitter",
            "0%",
            "--until-jq",
            r#".status == "done""#,
            "--json",
            "--",
            "job status j1 --json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["matched"], true);
    assert_eq!(v["polls"], 2);

    // Timeout returns exit 124 and matched:false JSON
    let t_scenario = MockScenario {
        exec_script: VecDeque::from([mk("still waiting\n")]),
        sticky_last_exec: true,
        ..Default::default()
    };
    let t_server = MockServer::start(t_scenario);

    let tout = env
        .cmd_authed(&t_server.url)
        .args([
            "wait",
            "--space",
            "sp_alpha",
            "--interval",
            "2s",
            "--timeout",
            "2s",
            "--jitter",
            "0%",
            "--until-regex",
            "NEVER_MATCHES",
            "--json",
            "--",
            "echo still waiting",
        ])
        .assert()
        .code(124)
        .get_output()
        .stdout
        .clone();
    let tv: Value = serde_json::from_slice(&tout).unwrap();
    assert_eq!(tv["matched"], false);
}

#[test]
fn tools_call_and_doctor() {
    let scenario = MockScenario {
        oauth_enabled: false,
        ..Default::default()
    };
    let server = MockServer::start(scenario);
    let env = TestEnv::new();

    env.cmd_authed(&server.url)
        .args(["tools", "call", "list_spaces"])
        .assert()
        .success()
        .stdout(predicate::str::contains("sp_alpha"));

    // Unknown tool -> HTTP 200 isError -> exit 69 server_too_old
    env.cmd_authed(&server.url)
        .args(["tools", "call", "no_such_tool", "--json", "{}"])
        .assert()
        .code(69)
        .stderr(predicate::str::contains("server_too_old"));

    // Doctor reports all checks and notes OAuth disabled (PERSONA_PUBLIC_ORIGIN)
    let doc_out = env
        .cmd_authed(&server.url)
        .args(["doctor", "--space", "sp_alpha", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let doc: Value = serde_json::from_slice(&doc_out).unwrap();
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["protocol_version"], "2025-06-18");
    assert_eq!(doc["oauth"], "disabled");

    env.cmd_authed(&server.url)
        .args(["doctor", "--space", "sp_alpha"])
        .assert()
        .success()
        .stdout(predicate::str::contains("PERSONA_PUBLIC_ORIGIN"));
}

#[test]
fn wait_new_lines_stream_jsonl_and_raw_tcp_disconnect() {
    use std::io::Read;
    use std::net::TcpListener;

    // 1. --new-lines --emit stream --count 2 --json produces 2 JSONL events
    let mk = |s: &str| MockExecResponse {
        stdout: s.to_string(),
        stderr: String::new(),
        exit_code: 0,
        cwd: "/workspace/home".to_string(),
        env: BTreeMap::new(),
    };
    let scenario = MockScenario {
        exec_script: VecDeque::from([
            mk("boot\n"),
            mk("boot\nline1\n"),
            mk("boot\nline1\nline2\n"),
        ]),
        ..Default::default()
    };
    let server = MockServer::start(scenario);
    let env = TestEnv::new();

    let out = env
        .cmd_authed(&server.url)
        .args([
            "wait",
            "--space",
            "sp_alpha",
            "--interval",
            "2s",
            "--jitter",
            "0%",
            "--new-lines",
            "--emit",
            "stream",
            "--count",
            "2",
            "--no-cursor",
            "--json",
            "--",
            "cat log.txt",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["new"], serde_json::json!(["line1"]));
    assert_eq!(lines[1]["new"], serde_json::json!(["line2"]));

    // 2. Real raw TCP EOF mid-exec -> exit 75 outcome_unknown, zero retries
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://127.0.0.1:{}", addr.port());

    // Pre-populate spaces cache for this origin so exec goes straight to /mcp/sp_alpha
    let cache_dir = env.dir.path().join("cache").join("hzx");
    fs::create_dir_all(&cache_dir).unwrap();
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    fs::write(
        cache_dir.join("spaces-default.json"),
        serde_json::json!({
            "origin": url,
            "fetched_at_unix": now_unix,
            "spaces": [{ "space_id": "sp_alpha", "name": "Alpha", "role": "owner" }]
        })
        .to_string(),
    )
    .unwrap();

    let accept_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ac = std::sync::Arc::clone(&accept_count);
    let handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            ac.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            // Abruptly close TCP socket without writing any HTTP response
            drop(stream);
        }
    });

    env.cmd_authed(&url)
        .args(["exec", "--space", "sp_alpha", "echo drop"])
        .assert()
        .code(75)
        .stderr(predicate::str::contains("outcome_unknown"));
    handle.join().unwrap();
    assert_eq!(accept_count.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn json_error_envelope_all_codes_stream_and_state_dir_permissions() {
    let env = TestEnv::new();

    // 1. Auth 401 (exit 77) in --json mode -> stdout JSON envelope + stderr preserved + snapshot
    let server = MockServer::start(MockScenario::default());
    let auth_out = env
        .cmd()
        .env("HZX_ORIGIN", &server.url)
        .env("HZX_TOKEN", "garbage_token")
        .args(["--json", "spaces"])
        .assert()
        .code(77)
        .stderr(predicate::str::contains("hzx: auth_invalid:"))
        .get_output()
        .stdout
        .clone();
    let auth_val: Value = serde_json::from_slice(&auth_out).expect("stdout must be valid JSON");
    assert_eq!(auth_val["error"]["code"], "auth_invalid");
    assert!(auth_val["error"]["message"].is_string());
    assert!(auth_val["error"]["hint"]
        .as_str()
        .unwrap()
        .contains("persona_pat_"));
    insta::assert_json_snapshot!("error_envelope_auth_401", auth_val);

    // 2. Not found (exit 79) in --json mode (subcommand --json)
    let nf_out = env
        .cmd_authed(&server.url)
        .args(["skills", "read", "--json", "no-such-skill"])
        .assert()
        .code(79)
        .stderr(predicate::str::contains("hzx: not_found:"))
        .get_output()
        .stdout
        .clone();
    let nf_val: Value = serde_json::from_slice(&nf_out).expect("stdout must be valid JSON");
    assert_eq!(nf_val["error"]["code"], "not_found");
    assert!(nf_val["error"]["message"].is_string());

    // 3. Outcome unknown (exit 75) in --json mode (disconnect mid-exec)
    let mut disc_scenario = MockScenario::default();
    disc_scenario.faults.push_back(ScriptedFault::Disconnect);
    let disc_server = MockServer::start(disc_scenario);
    // Pre-populate spaces cache for disc_server so exec goes straight to /mcp/sp_alpha
    let cache_dir = env.dir.path().join("cache").join("hzx");
    fs::create_dir_all(&cache_dir).unwrap();
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    fs::write(
        cache_dir.join("spaces-default.json"),
        serde_json::json!({
            "origin": disc_server.url,
            "fetched_at_unix": now_unix,
            "spaces": [{ "space_id": "sp_alpha", "name": "Alpha Shared", "role": "owner" }]
        })
        .to_string(),
    )
    .unwrap();
    let disc_out = env
        .cmd_authed(&disc_server.url)
        .args(["exec", "--space", "sp_alpha", "--json", "echo hi"])
        .assert()
        .code(75)
        .stderr(predicate::str::contains("hzx: outcome_unknown:"))
        .get_output()
        .stdout
        .clone();
    let disc_val: Value = serde_json::from_slice(&disc_out).expect("stdout must be valid JSON");
    assert_eq!(disc_val["error"]["code"], "outcome_unknown");
    assert!(disc_val["error"]["hint"].is_string());

    // 4. Usage error (exit 64) in --json mode: command-level (missing space) and clap parse error
    let usage_out = env
        .cmd_authed(&server.url)
        .args(["exec", "--json", "pwd"])
        .assert()
        .code(64)
        .stderr(predicate::str::contains("hzx: usage:"))
        .get_output()
        .stdout
        .clone();
    let usage_val: Value = serde_json::from_slice(&usage_out).expect("stdout must be valid JSON");
    assert_eq!(usage_val["error"]["code"], "usage");

    let clap_out = env
        .cmd()
        .args(["--json", "--not-a-real-flag"])
        .assert()
        .code(64)
        .stderr(predicate::str::contains("hzx: usage:"))
        .get_output()
        .stdout
        .clone();
    let clap_val: Value = serde_json::from_slice(&clap_out).expect("stdout must be valid JSON");
    assert_eq!(clap_val["error"]["code"], "usage");
    assert!(clap_val["error"]["message"]
        .as_str()
        .unwrap()
        .contains("--not-a-real-flag"));

    // 5. `tools call` with global --json or HZX_OUTPUT=json emits JSON error envelope
    let tools_out = env
        .cmd_authed(&server.url)
        .args(["--json", "tools", "call", "no_such_tool", "--json", "{}"])
        .assert()
        .code(69)
        .get_output()
        .stdout
        .clone();
    let tools_val: Value = serde_json::from_slice(&tools_out).expect("stdout must be valid JSON");
    assert_eq!(tools_val["error"]["code"], "server_too_old");

    let tools_env_out = env
        .cmd_authed(&server.url)
        .env("HZX_OUTPUT", "json")
        .args(["tools", "call", "no_such_tool", "--json", "{}"])
        .assert()
        .code(69)
        .get_output()
        .stdout
        .clone();
    let tools_env_val: Value =
        serde_json::from_slice(&tools_env_out).expect("stdout must be valid JSON");
    assert_eq!(tools_env_val["error"]["code"], "server_too_old");

    // 6. `wait --emit stream --json` emits the error as a single final JSONL line
    let stream_out = env
        .cmd()
        .env("HZX_ORIGIN", &server.url)
        .env("HZX_TOKEN", "garbage_token")
        .args([
            "wait",
            "--space",
            "sp_alpha",
            "--interval",
            "2s",
            "--jitter",
            "0%",
            "--new-lines",
            "--emit",
            "stream",
            "--no-cursor",
            "--json",
            "--",
            "cat log.txt",
        ])
        .assert()
        .code(77)
        .get_output()
        .stdout
        .clone();
    let stream_str = String::from_utf8(stream_out).unwrap();
    let stream_lines: Vec<&str> = stream_str.lines().collect();
    assert_eq!(
        stream_lines.len(),
        1,
        "stream error must be a single JSONL line, got: {stream_str}"
    );
    let stream_val: Value = serde_json::from_str(stream_lines[0]).unwrap();
    assert_eq!(stream_val["error"]["code"], "auth_invalid");

    // 7. Missing token with overridden HOME -> exit 77 auth_missing (not raw keychain exit 78)
    let missing_out = env
        .cmd()
        .env("HZX_ORIGIN", &server.url)
        .args(["--json", "spaces"])
        .assert()
        .code(77)
        .stderr(predicate::str::contains("hzx: auth_missing:"))
        .get_output()
        .stdout
        .clone();
    let missing_val: Value = serde_json::from_slice(&missing_out).unwrap();
    assert_eq!(missing_val["error"]["code"], "auth_missing");
    assert!(missing_val["error"]["hint"]
        .as_str()
        .unwrap()
        .contains("HZX_TOKEN"));

    // 8. State parent directories (hzx, sessions, sessions/<profile>, sessions/<profile>/<space>) are 0700
    env.cmd_authed(&server.url)
        .args([
            "exec",
            "--space",
            "sp_alpha",
            "--session",
            "permcheck",
            "echo ok",
        ])
        .assert()
        .success();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let state_hzx = env.dir.path().join("state").join("hzx");
        for dir in [
            state_hzx.clone(),
            state_hzx.join("sessions"),
            state_hzx.join("sessions").join("default"),
            state_hzx.join("sessions").join("default").join("sp_alpha"),
        ] {
            let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode,
                0o700,
                "expected 0700 on {}, got {:o}",
                dir.display(),
                mode
            );
        }
    }
}

#[test]
fn profile_add_creates_refuses_overwrite_and_supports_force() {
    let env = TestEnv::new();

    // Missing --origin is a usage error (64)
    env.cmd()
        .args(["profile", "add", "staging"])
        .assert()
        .code(64)
        .stderr(predicate::str::contains("--origin"));

    // Add profile with --origin and --space
    let out = env
        .cmd()
        .args([
            "profile",
            "add",
            "staging",
            "--origin",
            "https://staging.example.com",
            "--space",
            "sp_stage",
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["name"], "staging");
    assert_eq!(v["origin"], "https://staging.example.com");
    assert_eq!(v["space"], "sp_stage");

    // Refuses to overwrite without --force (exit 78)
    env.cmd()
        .args([
            "profile",
            "add",
            "staging",
            "--origin",
            "https://other.example.com",
        ])
        .assert()
        .code(78)
        .stderr(predicate::str::contains("already exists"));

    // Overwrites with --force and clears optional --space when omitted
    env.cmd()
        .args([
            "profile",
            "add",
            "staging",
            "--origin",
            "https://other.example.com",
            "--force",
        ])
        .assert()
        .success();

    let show_out = env
        .cmd()
        .args(["profile", "show", "staging", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let show: Value = serde_json::from_slice(&show_out).unwrap();
    assert_eq!(show["origin"], "https://other.example.com");
    assert!(show["space"].is_null());
}
