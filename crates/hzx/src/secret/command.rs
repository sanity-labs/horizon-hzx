use crate::error::{HzxError, Result};
use std::process::Command;

/// Execute `token_command` directly as argv (no shell) and return its trimmed stdout.
pub fn run_token_command(argv: &[String]) -> Result<String> {
    let (program, args) = argv.split_first().ok_or_else(|| {
        HzxError::config("profile token_command is empty")
            .with_hint("Set token_command = [\"op\", \"read\", \"...\"] in config.toml.")
    })?;

    let output = Command::new(program).args(args).output().map_err(|e| {
        HzxError::config(format!("failed to execute token_command '{program}': {e}"))
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(HzxError::config(format!(
            "token_command '{program}' exited with {}: {}",
            output.status,
            stderr.trim()
        )));
    }

    let token = String::from_utf8(output.stdout)
        .map_err(|_| HzxError::config("token_command produced non-UTF-8 output"))?
        .trim()
        .to_string();

    if token.is_empty() {
        return Err(HzxError::auth_missing());
    }

    Ok(token)
}
