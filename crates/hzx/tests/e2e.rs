use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::Value;
use std::env;
use std::fs;
use tempfile::TempDir;

struct E2eEnv {
    origin: String,
    alice_pat: String,
    bob_pat: String,
    space_key: String,
    shared_space: String,
    shared_space_name: String,
    alice_private: String,
    bob_private: String,
    dir: TempDir,
}

impl E2eEnv {
    fn from_env() -> Self {
        let req = |k: &str| {
            env::var(k).unwrap_or_else(|_| {
                panic!("missing {k}; run `eval \"$(./scripts/e2e/seed.sh)\"` before running ignored E2E tests")
            })
        };
        Self {
            origin: req("HZX_E2E_ORIGIN"),
            alice_pat: req("HZX_E2E_ALICE_PAT"),
            bob_pat: req("HZX_E2E_BOB_PAT"),
            space_key: req("HZX_E2E_SPACE_KEY"),
            shared_space: req("HZX_E2E_SHARED_SPACE"),
            shared_space_name: req("HZX_E2E_SHARED_SPACE_NAME"),
            alice_private: req("HZX_E2E_ALICE_PRIVATE_SPACE"),
            bob_private: req("HZX_E2E_BOB_PRIVATE_SPACE"),
            dir: TempDir::new().expect("tempdir"),
        }
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(assert_cmd::cargo::cargo_bin!("hzx"));
        c.env_clear()
            .env("PATH", env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_STATE_HOME", self.dir.path().join("state"))
            .env("XDG_CACHE_HOME", self.dir.path().join("cache"))
            .env("HZX_ORIGIN", &self.origin);
        c
    }

    fn alice(&self) -> Command {
        let mut c = self.cmd();
        c.env("HZX_TOKEN", &self.alice_pat);
        c
    }

    fn bob(&self) -> Command {
        let mut c = self.cmd();
        c.env("HZX_TOKEN", &self.bob_pat);
        c
    }
}

#[test]
#[ignore = "requires live local Horizon stack and HZX_E2E_* env vars"]
fn e2e_auth_space_key_hint_and_doctor() {
    let e = E2eEnv::from_env();

    // Space access key (which also starts with persona_pat_) fails with 401 -> exit 77 + hint
    assert!(e.space_key.starts_with("persona_pat_"));
    e.cmd()
        .args(["auth", "login", "--store", "file"])
        .write_stdin(format!("{}\n", e.space_key))
        .assert()
        .code(77)
        .stderr(predicate::str::contains("space access key"))
        .stderr(predicate::str::contains("persona_pat_"));

    // User PAT login succeeds
    e.cmd()
        .args(["auth", "login", "--store", "file"])
        .write_stdin(format!("{}\n", e.alice_pat))
        .assert()
        .success()
        .stdout(predicate::str::contains(&e.shared_space_name));

    // Doctor passes against live server and scoped space
    let doc = e
        .alice()
        .args(["doctor", "--space", &e.shared_space, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&doc).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["oauth"], "enabled");
}

#[test]
#[ignore = "requires live local Horizon stack and HZX_E2E_* env vars"]
fn e2e_spaces_isolation_alice_vs_bob() {
    let e = E2eEnv::from_env();

    let alice_out = e
        .alice()
        .args(["spaces", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let alice_spaces: Value = serde_json::from_slice(&alice_out).unwrap();
    let alice_ids: Vec<&str> = alice_spaces
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["space_id"].as_str().unwrap())
        .collect();
    assert!(alice_ids.contains(&e.shared_space.as_str()));
    assert!(alice_ids.contains(&e.alice_private.as_str()));
    assert!(!alice_ids.contains(&e.bob_private.as_str()));

    let bob_out = e
        .bob()
        .args(["spaces", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let bob_spaces: Value = serde_json::from_slice(&bob_out).unwrap();
    let bob_ids: Vec<&str> = bob_spaces
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["space_id"].as_str().unwrap())
        .collect();
    assert!(bob_ids.contains(&e.shared_space.as_str()));
    assert!(bob_ids.contains(&e.bob_private.as_str()));
    assert!(!bob_ids.contains(&e.alice_private.as_str()));

    // Bob trying to exec in Alice's private space gets 404 -> exit 79
    e.bob()
        .args(["exec", "--space", &e.alice_private, "pwd"])
        .assert()
        .code(79)
        .stderr(predicate::str::contains("space not found or not a member"));
}

#[test]
#[ignore = "requires live local Horizon stack and HZX_E2E_* env vars"]
fn e2e_skills_and_server_guide() {
    let e = E2eEnv::from_env();

    let list_out = e
        .alice()
        .args(["skills", "list", "--kind", "playbook", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let playbooks: Value = serde_json::from_slice(&list_out).unwrap();
    assert!(!playbooks.as_array().unwrap().is_empty());
    assert!(playbooks
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["kind"] == "playbook"));

    e.alice()
        .args(["skills", "read", "using-threads"])
        .assert()
        .success()
        .stdout(predicate::str::contains("threads"));

    e.alice()
        .args(["skills", "read", "no-such-skill-xyz"])
        .assert()
        .code(79);

    e.alice()
        .args([
            "skills",
            "read",
            "--space",
            &e.shared_space,
            "using-threads",
            "--file",
            "SKILL.md",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("using-threads"));

    e.alice()
        .args(["guide", "--server"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Horizon for remote agents"))
        .stdout(predicate::str::contains("hzx note on server guide"));
}

#[test]
#[ignore = "requires live local Horizon stack and HZX_E2E_* env vars"]
fn e2e_exec_session_roundtrip_and_heredoc() {
    let e = E2eEnv::from_env();

    // Name resolution via space name works!
    e.alice()
        .args([
            "exec",
            "--space",
            &e.shared_space_name,
            "--session",
            "s1",
            "mkdir -p /workspace/home/e2e_sub && cd /workspace/home/e2e_sub && export EXP_V=yes && LOCAL_V=unexported_ok",
        ])
        .assert()
        .success();

    e.alice()
        .args([
            "exec",
            "--space",
            &e.shared_space,
            "--session",
            "s1",
            "pwd && echo \"$EXP_V:$LOCAL_V\"",
        ])
        .assert()
        .success()
        .stdout("/workspace/home/e2e_sub\nyes:unexported_ok\n");

    // Stateless call is unaffected
    e.alice()
        .args(["exec", "--space", &e.shared_space, "pwd"])
        .assert()
        .success()
        .stdout("/workspace/home\n");

    // Single-quoted heredoc via --stdin preserves literal $VAR and backticks
    e.alice()
        .args(["exec", "--space", &e.shared_space, "--stdin", "--", "cat"])
        .write_stdin("literal $HOME and `uname` ok\n")
        .assert()
        .success()
        .stdout("literal $HOME and `uname` ok\n");
}

#[test]
#[ignore = "requires live local Horizon stack and HZX_E2E_* env vars"]
fn e2e_truncation_file_readback() {
    let e = E2eEnv::from_env();

    // Generate >30KB output so Horizon truncates stdout and saves to /workspace/home/.out/<id>.txt
    let out = e
        .alice()
        .args([
            "exec",
            "--space",
            &e.shared_space,
            "--json",
            "seq 1 800 | awk '{printf \"line-%04d-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\\n\", $1}'",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["truncated"]["stdout"], true);
    let full_path = v["full_output"]["stdout"]
        .as_str()
        .expect("truncation full_output path");
    assert!(full_path.starts_with("/workspace/home/.out/"));

    // Read back line count from the persisted .out file
    let wc = e
        .alice()
        .args([
            "exec",
            "--space",
            &e.shared_space,
            &format!("wc -l < '{full_path}'"),
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(String::from_utf8(wc).unwrap().trim(), "800");
}

#[test]
#[ignore = "requires live local Horizon stack and HZX_E2E_* env vars"]
fn e2e_1mib_client_guard_and_server_rejection() {
    let e = E2eEnv::from_env();

    // Client-side guard blocks > 1,000,000 bytes before sending
    let big = e.dir.path().join("big.txt");
    fs::write(&big, "a".repeat(1_050_000)).unwrap();
    e.alice()
        .args([
            "exec",
            "--space",
            &e.shared_space,
            "--stdin-file",
            big.to_str().unwrap(),
            "cat",
        ])
        .assert()
        .code(65)
        .stderr(predicate::str::contains("payload_too_large"));

    // Server-side 1 MiB rejection via raw `tools call exec --json -` (read from stdin to avoid OS ARG_MAX)
    let server_big = "x".repeat(1_060_000);
    let args_json = serde_json::json!({ "command": format!("echo {server_big}") }).to_string();
    let raw_out = e
        .alice()
        .args([
            "tools",
            "call",
            "--space",
            &e.shared_space,
            "exec",
            "--json",
            "-",
        ])
        .write_stdin(args_json)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let raw_str = String::from_utf8(raw_out).unwrap();
    assert!(
        raw_str.contains("environment is too large") || raw_str.contains("limit 1048576"),
        "expected server 1 MiB rejection, got: {raw_str}"
    );
}

#[test]
#[ignore = "requires live local Horizon stack and HZX_E2E_* env vars"]
fn e2e_thread_message_and_wait_records_recipe() {
    let e = E2eEnv::from_env();

    // 1. Create a thread rooted in the space's host persona (external mcp:<userId> must pass --persona)
    let create_out = e
        .alice()
        .args([
            "exec",
            "--space",
            &e.shared_space,
            "threads create 'hzx E2E wait test' --persona host",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let create_str = String::from_utf8(create_out).unwrap();
    // Format: `Created t-xxxxxx  ...`
    let thread_id = create_str
        .split_whitespace()
        .find(|w| w.starts_with("t-"))
        .unwrap_or_else(|| panic!("could not find thread id in: {create_str}"))
        .to_string();

    // 2. Establish initial baseline on the empty thread before sending message
    // (or message directly and verify --records catches the reply once it arrives).
    // Let's seed the cursor cleanly with `--timeout 2s` before messaging, or better yet:
    // Send a message, then wait — wait: on a fresh cursor, poll 1 sets baseline! So if the persona
    // hasn't replied yet at poll 1, poll 2 catches it; if the persona replied in <1s before poll 1,
    // poll 1 would baseline it! So the canonical workflow is:
    //   a) baseline cursor (or wait with cursor initialized before `threads message`), OR
    //   b) verify with a fresh message AFTER baseline is established.
    // Let's do (a): run `wait --timeout 2s` once on the brand-new thread to record baseline,
    // then send `threads message`, then `wait` catches the persona reply!
    e.alice()
        .args([
            "wait",
            "--space",
            &e.shared_space,
            "--interval",
            "2s",
            "--timeout",
            "2s",
            "--jitter",
            "0%",
            "--records",
            r"^  \d{4}-\d\d-\d\dT[\d:.]+Z  ",
            "--match",
            r"(?m)^  \S+  \S+  message$",
            "--exclude",
            r"(?m)^  \S+  mcp:",
            "--cursor",
            &thread_id,
            "--",
            &format!("threads show {thread_id} --full"),
        ])
        .assert()
        .code(124);

    // 3. Send a message to wake the thread's host persona
    e.alice()
        .args([
            "exec",
            "--space",
            &e.shared_space,
            "--stdin",
            "--",
            &format!("threads message {thread_id}"),
        ])
        .write_stdin("Hello Host from hzx E2E!\n")
        .assert()
        .success();

    // 4. Wait with the documented --records recipe; should catch the host/<tid>/1 reply!
    let wait_out = e
        .alice()
        .args([
            "wait",
            "--space",
            &e.shared_space,
            "--interval",
            "2s",
            "--timeout",
            "30s",
            "--jitter",
            "0%",
            "--records",
            r"^  \d{4}-\d\d-\d\dT[\d:.]+Z  ",
            "--match",
            r"(?m)^  \S+  \S+  message$",
            "--exclude",
            r"(?m)^  \S+  mcp:",
            "--cursor",
            &thread_id,
            "--json",
            "--",
            &format!("threads show {thread_id} --full"),
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&wait_out).unwrap();
    assert_eq!(v["matched"], true);
    let new_items = v["new"].as_array().unwrap();
    assert!(!new_items.is_empty());
    let first_reply = new_items[0].as_str().unwrap();
    assert!(
        first_reply.contains(&format!("host/{thread_id}/")),
        "expected host persona reply, got: {first_reply}"
    );
}
