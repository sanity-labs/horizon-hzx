use crate::error::{HzxError, Result};
use crate::mcp::client::{map_tool_is_error, CallOptions, McpClient};
use crate::state::paths::{atomic_write_0600, AppPaths};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::time::Duration;

const CACHE_TTL_SECS: i64 = 3600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Space {
    pub space_id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub persona_count: Option<u64>,
    #[serde(default)]
    pub member_count: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ListSpacesPayload {
    spaces: Vec<Space>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SpacesCache {
    origin: String,
    fetched_at_unix: i64,
    spaces: Vec<Space>,
}

pub fn list_spaces(client: &McpClient, timeout: Option<Duration>) -> Result<Vec<Space>> {
    let opts = CallOptions::idempotent(timeout, None);
    let res = client.call_tool("list_spaces", json!({}), &opts)?;
    let text = res.text();
    if res.is_error {
        return Err(map_tool_is_error(&text));
    }
    let payload: ListSpacesPayload = serde_json::from_str(&text).map_err(|e| {
        HzxError::server_unavailable(format!("invalid list_spaces JSON payload: {e}"))
    })?;
    Ok(payload.spaces)
}

pub fn save_spaces_cache(
    paths: &AppPaths,
    profile: &str,
    origin: &str,
    spaces: &[Space],
) -> Result<()> {
    let path = paths.spaces_cache_file(profile)?;
    let cache = SpacesCache {
        origin: origin.to_string(),
        fetched_at_unix: Timestamp::now().as_second(),
        spaces: spaces.to_vec(),
    };
    let bytes = serde_json::to_vec_pretty(&cache)
        .map_err(|e| HzxError::internal(format!("failed to serialize spaces cache: {e}")))?;
    atomic_write_0600(&path, &bytes)
}

fn load_fresh_cache(paths: &AppPaths, profile: &str, origin: &str) -> Option<Vec<Space>> {
    let path = paths.spaces_cache_file(profile).ok()?;
    let raw = fs::read_to_string(path).ok()?;
    let cache: SpacesCache = serde_json::from_str(&raw).ok()?;
    if cache.origin != origin {
        return None;
    }
    let age = Timestamp::now().as_second() - cache.fetched_at_unix;
    if (0..=CACHE_TTL_SECS).contains(&age) {
        Some(cache.spaces)
    } else {
        None
    }
}

enum MatchOutcome {
    Matched(String),
    Ambiguous(Vec<Space>),
    NotFound,
}

fn match_space(input: &str, spaces: &[Space]) -> MatchOutcome {
    if let Some(s) = spaces.iter().find(|s| s.space_id == input) {
        return MatchOutcome::Matched(s.space_id.clone());
    }
    let exact: Vec<Space> = spaces.iter().filter(|s| s.name == input).cloned().collect();
    if exact.len() == 1 {
        return MatchOutcome::Matched(exact[0].space_id.clone());
    }
    if exact.len() > 1 {
        return MatchOutcome::Ambiguous(exact);
    }

    let lower = input.to_ascii_lowercase();
    let ci: Vec<Space> = spaces
        .iter()
        .filter(|s| s.name.to_ascii_lowercase() == lower)
        .cloned()
        .collect();
    if ci.len() == 1 {
        return MatchOutcome::Matched(ci[0].space_id.clone());
    }
    if ci.len() > 1 {
        return MatchOutcome::Ambiguous(ci);
    }

    MatchOutcome::NotFound
}

fn ambiguous_error(input: &str, candidates: &[Space]) -> HzxError {
    let list = candidates
        .iter()
        .map(|s| format!("{} ({})", s.name, s.space_id))
        .collect::<Vec<_>>()
        .join(", ");
    HzxError::usage(format!(
        "space name '{input}' is ambiguous; matches: {list}"
    ))
    .with_hint("Pass the explicit space ID instead of the name.")
}

/// Resolve a `--space` argument (either a space ID or a space name).
/// Uses a 1-hour cache per profile/origin, refreshing via `list_spaces` on cache miss.
pub fn resolve_space_id(
    input: &str,
    client: &McpClient,
    paths: &AppPaths,
    profile: &str,
    timeout: Option<Duration>,
) -> Result<String> {
    if let Some(cached) = load_fresh_cache(paths, profile, client.origin()) {
        match match_space(input, &cached) {
            MatchOutcome::Matched(id) => return Ok(id),
            MatchOutcome::Ambiguous(cands) => return Err(ambiguous_error(input, &cands)),
            MatchOutcome::NotFound => {}
        }
    }

    let spaces = list_spaces(client, timeout)?;
    let _ = save_spaces_cache(paths, profile, client.origin(), &spaces);

    match match_space(input, &spaces) {
        MatchOutcome::Matched(id) => Ok(id),
        MatchOutcome::Ambiguous(cands) => Err(ambiguous_error(input, &cands)),
        MatchOutcome::NotFound => {
            if input.chars().any(|c| c.is_whitespace() || c == '/') {
                Err(HzxError::not_found(format!("space '{input}' not found"))
                    .with_hint("Run `hzx spaces` to list accessible spaces."))
            } else {
                // Pass single-token candidate through so scoped `/mcp/<id>` enforces 404.
                Ok(input.to_string())
            }
        }
    }
}
