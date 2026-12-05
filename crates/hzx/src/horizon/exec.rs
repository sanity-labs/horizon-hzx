use crate::error::{HzxError, Result};
use crate::mcp::client::{map_tool_is_error, CallOptions, McpClient};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Duration;

/// Conservative safety cap below Horizon's 1 MiB (1,048,576 byte) shell payload limit.
pub const EXEC_PAYLOAD_CAP_BYTES: usize = 1_000_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub cwd: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExecJsonOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub cwd: String,
    pub truncated: StreamFlags,
    pub full_output: StreamPaths,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamFlags {
    pub stdout: bool,
    pub stderr: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamPaths {
    pub stdout: Option<String>,
    pub stderr: Option<String>,
}

fn truncation_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?m)^\.\.\. \(truncated(?:: \d+)? lines, \d+KB\) full output: (/workspace/home/\.out/[A-Za-z0-9]+\.txt)$",
        )
        .expect("valid truncation regex")
    })
}

/// Extract the `/workspace/home/.out/<id>.txt` path if `stream` contains either Horizon truncation marker.
pub fn parse_truncation_path(stream: &str) -> Option<String> {
    truncation_regex()
        .captures(stream)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

impl ExecResult {
    pub fn to_json_output(&self) -> ExecJsonOutput {
        let stdout_path = parse_truncation_path(&self.stdout);
        let stderr_path = parse_truncation_path(&self.stderr);
        ExecJsonOutput {
            stdout: self.stdout.clone(),
            stderr: self.stderr.clone(),
            exit_code: self.exit_code,
            cwd: self.cwd.clone(),
            truncated: StreamFlags {
                stdout: stdout_path.is_some(),
                stderr: stderr_path.is_some(),
            },
            full_output: StreamPaths {
                stdout: stdout_path,
                stderr: stderr_path,
            },
        }
    }

    /// True if the server reported a cancelled execution (exit 130 with `[cancelled...]`).
    pub fn is_remote_cancelled(&self) -> bool {
        self.exit_code == 130
            && (self.stderr.contains("[cancelled") || self.stdout.contains("[cancelled"))
    }
}

fn random_hex_16() -> Result<String> {
    let mut buf = [0u8; 8];
    getrandom::fill(&mut buf)
        .map_err(|e| HzxError::internal(format!("failed generating random bytes: {e}")))?;
    let mut s = String::with_capacity(16);
    for b in buf {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    Ok(s)
}

/// Wrap `command` to receive `stdin_data` via a single-quoted heredoc so `$` and backticks stay literal.
pub fn wrap_with_heredoc(command: &str, stdin_data: &str) -> Result<String> {
    let delim = loop {
        let candidate = format!("HZX_EOF_{}", random_hex_16()?);
        if !stdin_data.contains(&candidate) && !command.contains(&candidate) {
            break candidate;
        }
    };
    Ok(wrap_with_specific_delim(command, stdin_data, &delim))
}

pub fn wrap_with_specific_delim(command: &str, stdin_data: &str, delim: &str) -> String {
    let mut out = String::with_capacity(command.len() + stdin_data.len() + delim.len() * 2 + 24);
    out.push_str("{ ");
    out.push_str(command);
    if !command.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("} <<'");
    out.push_str(delim);
    out.push_str("'\n");
    out.push_str(stdin_data);
    if !stdin_data.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(delim);
    out
}

/// Estimate the server's combined command + env payload size in bytes.
pub fn estimate_payload_bytes(command: &str, env: Option<&BTreeMap<String, String>>) -> usize {
    let mut total = command.len();
    if let Some(map) = env {
        for (k, v) in map {
            // Account for key, value, quotes, colon, comma overhead in JSON/env serialization.
            total = total.saturating_add(k.len() + v.len() + 6);
        }
    }
    total
}

pub fn check_payload_size(command: &str, env: Option<&BTreeMap<String, String>>) -> Result<()> {
    let size = estimate_payload_bytes(command, env);
    if size > EXEC_PAYLOAD_CAP_BYTES {
        return Err(HzxError::payload_too_large(size, EXEC_PAYLOAD_CAP_BYTES));
    }
    Ok(())
}

pub fn run_exec(
    client: &McpClient,
    space_id: &str,
    command: &str,
    cwd: Option<&str>,
    env: Option<&BTreeMap<String, String>>,
    timeout: Option<Duration>,
) -> Result<ExecResult> {
    check_payload_size(command, env)?;

    let mut args = Map::new();
    args.insert("command".to_string(), Value::String(command.to_string()));
    if let Some(dir) = cwd {
        args.insert("cwd".to_string(), Value::String(dir.to_string()));
    }
    if let Some(map) = env {
        let mut env_obj = Map::new();
        for (k, v) in map {
            env_obj.insert(k.clone(), Value::String(v.clone()));
        }
        args.insert("env".to_string(), Value::Object(env_obj));
    }

    let opts = CallOptions::exec(timeout, space_id.to_string());
    let tool_res = client.call_tool("exec", Value::Object(args), &opts)?;
    let text = tool_res.text();

    match serde_json::from_str::<ExecResult>(&text) {
        Ok(exec_res) => Ok(exec_res),
        Err(parse_err) => {
            if tool_res.is_error {
                Err(map_tool_is_error(&text))
            } else {
                Err(HzxError::server_unavailable(format!(
                    "invalid exec JSON payload: {parse_err}"
                )))
            }
        }
    }
}

/// Escape a single argument for POSIX/bash single-quoted strings.
pub fn shell_single_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub fn make_truncation_hint(stream_name: &str, path: &str) -> String {
    format!("{stream_name} truncated; full output at {path} (hzx exec 'sed -n 1,400p {path}')")
}

#[allow(dead_code)]
pub fn empty_args() -> Value {
    json!({})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_truncation_marker_variants() {
        let variant_a = "line1\n... (truncated: 801 lines, 41KB) full output: /workspace/home/.out/01M92Z7N3VZT6QRWPJ1V1TBSEJ.txt\nlast";
        assert_eq!(
            parse_truncation_path(variant_a).as_deref(),
            Some("/workspace/home/.out/01M92Z7N3VZT6QRWPJ1V1TBSEJ.txt")
        );

        let variant_b = "abc…\n... (truncated lines, 29KB) full output: /workspace/home/.out/01M92Z9W81B7HP9P7HEKCN285H.txt";
        assert_eq!(
            parse_truncation_path(variant_b).as_deref(),
            Some("/workspace/home/.out/01M92Z9W81B7HP9P7HEKCN285H.txt")
        );

        assert_eq!(parse_truncation_path("normal output\n"), None);
    }

    #[test]
    fn heredoc_preserves_special_chars_and_avoids_delimiter_collision() {
        let data = "hello $USER `uname` HZX_EOF_0000000000000000";
        let wrapped = wrap_with_heredoc("cat | wc -c", data).unwrap();
        assert!(wrapped.starts_with("{ cat | wc -c\n} <<'HZX_EOF_"));
        assert!(wrapped.contains("hello $USER `uname`"));
        let delim_line = wrapped.lines().last().unwrap();
        assert!(delim_line.starts_with("HZX_EOF_"));
        assert_ne!(delim_line, "HZX_EOF_0000000000000000");
    }

    #[test]
    fn guards_1mib_payload_limit() {
        let big = "a".repeat(EXEC_PAYLOAD_CAP_BYTES + 1);
        let err = check_payload_size(&big, None).unwrap_err();
        assert_eq!(err.exit_code(), 65);

        let mut env = BTreeMap::new();
        env.insert("BIG".to_string(), "b".repeat(600_000));
        let cmd = "c".repeat(450_000);
        let err2 = check_payload_size(&cmd, Some(&env)).unwrap_err();
        assert_eq!(err2.exit_code(), 65);

        assert!(check_payload_size("echo hi", None).is_ok());
    }
}
