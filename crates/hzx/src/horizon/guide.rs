use crate::error::Result;
use crate::mcp::client::{map_tool_is_error, CallOptions, McpClient};
use serde_json::json;
use std::time::Duration;

pub const EMBEDDED_GUIDE: &str = include_str!("../guide.md");

pub const SERVER_GUIDE_FOOTNOTE: &str = r#"

---
> **hzx note on server guide:**
> 1. All shell variables (exported and unexported) round-trip in `exec` env, not only exported ones.
> 2. The MCP route sets no default 180 s exec timeout; use in-shell `timeout N <cmd>` for bounded commands.
"#;

pub fn embedded_guide_as_skill() -> String {
    format!(
        "---\nname: hzx\ndescription: \"Drive Horizon spaces from outside via hzx (MCP CLI): exec, sessions, skills, and wait recipes.\"\n---\n\n{EMBEDDED_GUIDE}"
    )
}

pub fn read_server_guide(
    client: &McpClient,
    scoped_space: Option<String>,
    timeout: Option<Duration>,
) -> Result<String> {
    let opts = CallOptions::idempotent(timeout, scoped_space);
    let res = client.call_tool("read_guide", json!({}), &opts)?;
    let text = res.text();
    if res.is_error {
        return Err(map_tool_is_error(&text));
    }
    Ok(format!("{}{SERVER_GUIDE_FOOTNOTE}", text.trim_end()))
}
