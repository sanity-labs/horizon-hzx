use crate::error::{HzxError, Result};
use crate::horizon::exec::{run_exec, shell_single_quote};
use crate::mcp::client::{map_tool_is_error, CallOptions, McpClient};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Component, Path};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Deserialize)]
struct ListSkillsPayload {
    skills: Vec<Skill>,
}

pub fn list_skills(
    client: &McpClient,
    scoped_space: Option<String>,
    kind_filter: Option<&str>,
    timeout: Option<Duration>,
) -> Result<Vec<Skill>> {
    let opts = CallOptions::idempotent(timeout, scoped_space);
    let res = client.call_tool("list_skills", json!({}), &opts)?;
    let text = res.text();
    if res.is_error {
        return Err(map_tool_is_error(&text));
    }
    let payload: ListSkillsPayload = serde_json::from_str(&text).map_err(|e| {
        HzxError::server_unavailable(format!("invalid list_skills JSON payload: {e}"))
    })?;

    let mut skills = payload.skills;
    if let Some(kind) = kind_filter {
        let target = kind.to_ascii_lowercase();
        skills.retain(|s| s.kind.eq_ignore_ascii_case(&target));
    }
    Ok(skills)
}

pub fn read_skill(
    client: &McpClient,
    scoped_space: Option<String>,
    name: &str,
    timeout: Option<Duration>,
) -> Result<String> {
    let opts = CallOptions::idempotent(timeout, scoped_space);
    let res = client.call_tool("read_skill", json!({ "name": name }), &opts)?;
    let text = res.text();
    if res.is_error {
        return Err(map_tool_is_error(&text));
    }
    Ok(text)
}

pub fn validate_skill_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(HzxError::usage(format!("invalid skill name '{name}'")));
    }
    Ok(())
}

pub fn validate_relpath(relpath: &str) -> Result<()> {
    if relpath.is_empty() || relpath.contains('\0') || relpath.contains('\\') {
        return Err(HzxError::usage(format!(
            "invalid relative path '{relpath}'"
        )));
    }
    let path = Path::new(relpath);
    if path.is_absolute() || relpath.starts_with('/') {
        return Err(HzxError::usage(format!(
            "skill file path must be relative, got '{relpath}'"
        )));
    }
    for comp in path.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(HzxError::usage(format!(
                    "skill file path must not traverse outside the skill directory: '{relpath}'"
                )));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    Ok(())
}

pub fn read_skill_supporting_file(
    client: &McpClient,
    space_id: &str,
    name: &str,
    relpath: Option<&str>,
    local: bool,
    timeout: Option<Duration>,
) -> Result<String> {
    validate_skill_name(name)?;
    let base = if local {
        "/skills/local"
    } else {
        "/skills/core"
    };
    let full_path = match relpath {
        Some(rel) => {
            validate_relpath(rel)?;
            format!("{base}/{name}/{rel}")
        }
        None => format!("{base}/{name}/SKILL.md"),
    };

    let cmd = format!("cat {}", shell_single_quote(&full_path));
    let res = run_exec(client, space_id, &cmd, None, None, timeout)?;
    if res.exit_code != 0 {
        if res.stderr.contains("No such file") || res.stderr.contains("not found") {
            return Err(HzxError::not_found(format!(
                "skill file not found: {full_path}"
            )));
        }
        return Err(HzxError::server_error(format!(
            "failed reading {full_path} (exit {}): {}",
            res.exit_code,
            res.stderr.trim()
        )));
    }
    Ok(res.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        assert!(validate_relpath("reference/api.md").is_ok());
        assert!(validate_relpath("../secret").is_err());
        assert!(validate_relpath("a/../../etc/passwd").is_err());
        assert!(validate_relpath("/etc/passwd").is_err());
        assert!(validate_relpath("").is_err());
    }
}
