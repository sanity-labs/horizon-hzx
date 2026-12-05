use crate::error::{HzxError, Result};
use crate::mcp::jsonrpc::{JsonRpcRequest, JsonRpcResponse, ToolCallResult};
use crate::mcp::sse::parse_sse_response;
use crate::secret::redact::redact;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Once;
use std::thread;
use std::time::Duration;
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};
use ureq::Agent;

pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_TOOL_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryPolicy {
    /// Retry DNS/connect failures AND 5xx/503 (honouring Retry-After).
    Idempotent,
    /// Retry ONLY pre-write DNS/connect failures. Post-write errors become exit 75 (`outcome_unknown`).
    PreWriteOnly,
    /// Never retry (used by raw `tools call`).
    Never,
}

#[derive(Debug, Clone)]
pub struct CallOptions {
    pub timeout: Option<Duration>,
    pub retry: RetryPolicy,
    pub scoped_space: Option<String>,
}

impl CallOptions {
    pub fn idempotent(timeout: Option<Duration>, scoped_space: Option<String>) -> Self {
        Self {
            timeout: timeout.or(Some(DEFAULT_TOOL_TIMEOUT)),
            retry: RetryPolicy::Idempotent,
            scoped_space,
        }
    }

    pub fn exec(timeout: Option<Duration>, space_id: String) -> Self {
        Self {
            timeout,
            retry: RetryPolicy::PreWriteOnly,
            scoped_space: Some(space_id),
        }
    }

    pub fn raw(timeout: Option<Duration>, scoped_space: Option<String>) -> Self {
        Self {
            timeout: timeout.or(Some(DEFAULT_TOOL_TIMEOUT)),
            retry: RetryPolicy::Never,
            scoped_space,
        }
    }
}

pub struct McpClient {
    origin: String,
    token: String,
    debug: bool,
    user_agent: String,
    next_id: AtomicU64,
    native_certs: bool,
}

#[derive(Debug)]
pub struct ProbeResponse {
    pub status: u16,
    pub www_authenticate: Option<String>,
    pub body: String,
}

fn ensure_rustls_provider() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

impl McpClient {
    pub fn new(origin: impl Into<String>, token: impl Into<String>, debug: bool) -> Self {
        ensure_rustls_provider();
        let origin = origin.into().trim_end_matches('/').to_string();
        let user_agent = format!(
            "hzx/{} ({}/{})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        let native_certs = std::env::var("HZX_CA_NATIVE")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        Self {
            origin,
            token: token.into(),
            debug,
            user_agent,
            next_id: AtomicU64::new(1),
            native_certs,
        }
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    fn build_agent(&self, timeout: Option<Duration>) -> Result<Agent> {
        let root_certs = if self.native_certs {
            let loaded = rustls_native_certs::load_native_certs();
            let certs: Vec<Certificate<'static>> = loaded
                .certs
                .into_iter()
                .map(|c| Certificate::from_der(c.as_ref()).to_owned())
                .collect();
            if certs.is_empty() {
                RootCerts::WebPki
            } else {
                RootCerts::new_with_certs(&certs)
            }
        } else {
            RootCerts::WebPki
        };

        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(root_certs)
            .build();

        let config = Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .timeout_connect(Some(DEFAULT_CONNECT_TIMEOUT))
            .timeout_global(timeout)
            .build();

        Ok(config.into())
    }

    fn endpoint_url(&self, scoped_space: Option<&str>) -> String {
        match scoped_space {
            Some(space_id) => format!("{}/mcp/{space_id}", self.origin),
            None => format!("{}/mcp", self.origin),
        }
    }

    pub fn initialize(&self, timeout: Option<Duration>) -> Result<Value> {
        let opts = CallOptions::idempotent(timeout, None);
        let params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "hzx",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        self.rpc("initialize", params, &opts)
    }

    pub fn list_tools(
        &self,
        scoped_space: Option<String>,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let opts = CallOptions::idempotent(timeout, scoped_space);
        self.rpc("tools/list", json!({}), &opts)
    }

    pub fn call_tool(
        &self,
        tool_name: &str,
        arguments: Value,
        opts: &CallOptions,
    ) -> Result<ToolCallResult> {
        let params = json!({
            "name": tool_name,
            "arguments": arguments,
        });
        let val = self.rpc("tools/call", params, opts)?;
        serde_json::from_value::<ToolCallResult>(val).map_err(|e| {
            HzxError::server_unavailable(format!(
                "invalid MCP tools/call result for '{tool_name}': {e}"
            ))
        })
    }

    /// Perform an unauthenticated/authenticated GET probe (used by `hzx doctor`).
    pub fn probe_get(&self, path: &str, timeout: Option<Duration>) -> Result<ProbeResponse> {
        let agent = self.build_agent(timeout.or(Some(DEFAULT_TOOL_TIMEOUT)))?;
        let url = format!("{}{path}", self.origin);
        let resp = agent
            .get(&url)
            .header("User-Agent", &self.user_agent)
            .call()
            .map_err(|e| HzxError::server_unavailable(format!("GET {url} failed: {e}")))?;

        let status = resp.status().as_u16();
        let www_authenticate = resp
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = resp.into_body().read_to_string().unwrap_or_default();
        Ok(ProbeResponse {
            status,
            www_authenticate,
            body,
        })
    }

    /// Perform an unauthenticated POST to `/mcp` to read `WWW-Authenticate` (used by `hzx doctor`).
    pub fn probe_unauth_mcp(&self, timeout: Option<Duration>) -> Result<ProbeResponse> {
        let agent = self.build_agent(timeout.or(Some(DEFAULT_TOOL_TIMEOUT)))?;
        let url = format!("{}/mcp", self.origin);
        let resp = agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("User-Agent", &self.user_agent)
            .send("{}")
            .map_err(|e| HzxError::server_unavailable(format!("POST {url} failed: {e}")))?;
        let status = resp.status().as_u16();
        let www_authenticate = resp
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = resp.into_body().read_to_string().unwrap_or_default();
        Ok(ProbeResponse {
            status,
            www_authenticate,
            body,
        })
    }

    pub fn rpc(&self, method: &str, params: Value, opts: &CallOptions) -> Result<Value> {
        let url = self.endpoint_url(opts.scoped_space.as_deref());
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req_body = JsonRpcRequest::new(id, method, params);
        let body_str = serde_json::to_string(&req_body)
            .map_err(|e| HzxError::internal(format!("failed to encode JSON-RPC request: {e}")))?;

        let max_attempts = match opts.retry {
            RetryPolicy::Idempotent => 3,
            RetryPolicy::PreWriteOnly => 2,
            RetryPolicy::Never => 1,
        };

        let mut attempt = 0;
        loop {
            attempt += 1;
            let agent = self.build_agent(opts.timeout)?;

            if self.debug {
                eprintln!(
                    "hzx: debug: -> POST {} (attempt {attempt}/{max_attempts}, method={method}, id={id})",
                    redact(&url)
                );
                eprintln!(
                    "hzx: debug: -> headers: Content-Type: application/json, Accept: application/json, text/event-stream, MCP-Protocol-Version: {MCP_PROTOCOL_VERSION}, Authorization: [STRIPPED]"
                );
                let preview: String = redact(&body_str).chars().take(500).collect();
                eprintln!("hzx: debug: -> body: {preview}");
            }

            let call_res = agent
                .post(&url)
                .header("Authorization", &format!("Bearer {}", self.token))
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION)
                .header("User-Agent", &self.user_agent)
                .send(&body_str);

            match call_res {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let content_type = resp
                        .headers()
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let retry_after = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_retry_after);

                    let raw_body = match resp.into_body().read_to_string() {
                        Ok(s) => s,
                        Err(e) => {
                            if opts.retry == RetryPolicy::PreWriteOnly {
                                return Err(HzxError::outcome_unknown(format!(
                                    "connection dropped while reading response: {e}"
                                )));
                            }
                            if opts.retry == RetryPolicy::Idempotent && attempt < max_attempts {
                                thread::sleep(backoff_duration(attempt, None));
                                continue;
                            }
                            return Err(HzxError::server_unavailable(format!(
                                "failed reading response body: {e}"
                            )));
                        }
                    };

                    if self.debug {
                        let preview: String = redact(&raw_body).chars().take(500).collect();
                        eprintln!(
                            "hzx: debug: <- HTTP {status} (content-type: {content_type}): {preview}"
                        );
                    }

                    if status >= 500
                        && opts.retry == RetryPolicy::Idempotent
                        && attempt < max_attempts
                    {
                        thread::sleep(backoff_duration(attempt, retry_after));
                        continue;
                    }

                    return map_http_and_rpc(
                        status,
                        &content_type,
                        &raw_body,
                        id,
                        opts.scoped_space.is_some(),
                    );
                }
                Err(e) => {
                    if self.debug {
                        eprintln!("hzx: debug: <- transport error: {}", redact(&e.to_string()));
                    }
                    let pre_write = is_pre_write_error(&e);
                    if pre_write
                        && matches!(
                            opts.retry,
                            RetryPolicy::Idempotent | RetryPolicy::PreWriteOnly
                        )
                        && attempt < max_attempts
                    {
                        thread::sleep(backoff_duration(attempt, None));
                        continue;
                    }
                    if !pre_write && opts.retry == RetryPolicy::PreWriteOnly {
                        return Err(HzxError::outcome_unknown(format!(
                            "request timed out or disconnected after sending: {e}"
                        )));
                    }
                    return Err(HzxError::server_unavailable(format!(
                        "HTTP request to {} failed: {e}",
                        self.origin
                    )));
                }
            }
        }
    }
}

fn is_pre_write_error(err: &ureq::Error) -> bool {
    matches!(
        err,
        ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::ConnectProxyFailed(_)
    )
}

fn parse_retry_after(header: &str) -> Option<Duration> {
    let trimmed = header.trim();
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(Duration::from_secs(secs.min(30)));
    }
    None
}

fn backoff_duration(attempt: usize, retry_after: Option<Duration>) -> Duration {
    if let Some(d) = retry_after {
        return d;
    }
    let ms = 250u64.saturating_mul(1u64 << (attempt.saturating_sub(1).min(4)));
    Duration::from_millis(ms)
}

pub fn map_http_and_rpc(
    status: u16,
    content_type: &str,
    raw_body: &str,
    expected_id: u64,
    is_scoped: bool,
) -> Result<Value> {
    match status {
        200 => {}
        401 => {
            return Err(HzxError::auth_invalid(
                "authentication failed (HTTP 401 unauthorized)",
            ));
        }
        404 => {
            if is_scoped {
                return Err(HzxError::not_found("space not found or not a member"));
            }
            return Err(HzxError::not_found("MCP endpoint not found (HTTP 404)"));
        }
        400 | 405 | 406 => {
            let detail = extract_error_detail(raw_body);
            return Err(HzxError::bad_request(format!(
                "server rejected request (HTTP {status}): {detail}"
            )));
        }
        500..=599 => {
            let detail = extract_error_detail(raw_body);
            return Err(HzxError::server_unavailable(format!(
                "server error (HTTP {status}): {detail}"
            )));
        }
        other => {
            let detail = extract_error_detail(raw_body);
            return Err(HzxError::server_unavailable(format!(
                "unexpected HTTP status {other}: {detail}"
            )));
        }
    }

    let ct_lower = content_type.to_ascii_lowercase();
    let rpc_resp: JsonRpcResponse = if ct_lower.starts_with("text/event-stream") {
        parse_sse_response(raw_body, expected_id)?
    } else {
        serde_json::from_str(raw_body).map_err(|e| {
            HzxError::server_unavailable(format!("invalid JSON-RPC response from server: {e}"))
        })?
    };

    if let Some(err) = rpc_resp.error {
        if err.code == -32602 {
            return Err(HzxError::usage(format!(
                "invalid parameters (JSON-RPC {}): {}",
                err.code, err.message
            )));
        }
        return Err(HzxError::bad_request(format!(
            "JSON-RPC error {}: {}",
            err.code, err.message
        )));
    }

    rpc_resp.result.ok_or_else(|| {
        HzxError::server_unavailable("JSON-RPC response contained neither result nor error")
    })
}

/// Map `result.isError: true` text for non-exec tools (or non-JSON exec errors).
pub fn map_tool_is_error(text: &str) -> HzxError {
    let trimmed = text.trim();
    if trimmed.contains("unknown skill:") {
        return HzxError::not_found(trimmed);
    }
    if trimmed.contains("space not found") {
        return HzxError::not_found(trimmed);
    }
    if trimmed.contains("MCP error -32602: Tool") && trimmed.contains("not found") {
        return HzxError::server_too_old(trimmed);
    }
    HzxError::server_error(trimmed)
}

fn extract_error_detail(raw: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(raw) {
        if let Some(msg) = val.get("error").and_then(|e| {
            e.get("message")
                .and_then(Value::as_str)
                .or_else(|| e.as_str())
        }) {
            return msg.to_string();
        }
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "(empty body)".to_string()
    } else {
        trimmed.chars().take(240).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn maps_http_error_matrix() {
        let e401 = map_http_and_rpc(
            401,
            "application/json",
            r#"{"error":"unauthorized"}"#,
            1,
            false,
        )
        .unwrap_err();
        assert_eq!(e401.code, ErrorCode::AuthInvalid);
        assert_eq!(e401.exit_code(), 77);
        assert!(e401.hint.unwrap().contains("space access key"));

        let e404_scoped =
            map_http_and_rpc(404, "application/json", r#"{"error":"not found"}"#, 1, true)
                .unwrap_err();
        assert_eq!(e404_scoped.code, ErrorCode::NotFound);
        assert_eq!(e404_scoped.exit_code(), 79);
        assert!(e404_scoped.message.contains("space not found"));

        for status in [400, 405, 406] {
            let e = map_http_and_rpc(status, "application/json", r#"{"error":"bad"}"#, 1, false)
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::BadRequest);
            assert_eq!(e.exit_code(), 69);
        }

        let e503 = map_http_and_rpc(503, "text/plain", "unavailable", 1, false).unwrap_err();
        assert_eq!(e503.code, ErrorCode::ServerUnavailable);
        assert_eq!(e503.exit_code(), 69);
    }

    #[test]
    fn maps_jsonrpc_and_tool_is_error_matrix() {
        let e_rpc = map_http_and_rpc(
            200,
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"bad arg"}}"#,
            1,
            false,
        )
        .unwrap_err();
        assert_eq!(e_rpc.exit_code(), 64);

        let e_skill = map_tool_is_error("unknown skill: nope");
        assert_eq!(e_skill.exit_code(), 79);

        let e_space = map_tool_is_error("space not found");
        assert_eq!(e_space.exit_code(), 79);

        let e_tool = map_tool_is_error("MCP error -32602: Tool no_such_tool not found");
        assert_eq!(e_tool.code, ErrorCode::ServerTooOld);
        assert_eq!(e_tool.exit_code(), 69);

        let e_other = map_tool_is_error("unexpected boom");
        assert_eq!(e_other.exit_code(), 69);
    }
}
