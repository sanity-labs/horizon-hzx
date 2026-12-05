use crate::error::{HzxError, Result};
use crate::mcp::jsonrpc::JsonRpcResponse;
use serde_json::Value;

/// Parse a `text/event-stream` response body and return the JSON-RPC response matching `expected_id`.
pub fn parse_sse_response(body: &str, expected_id: u64) -> Result<JsonRpcResponse> {
    let mut data_lines: Vec<&str> = Vec::new();
    let mut fallback: Option<JsonRpcResponse> = None;

    for raw_line in body.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            if !data_lines.is_empty() {
                let payload = data_lines.join("\n");
                data_lines.clear();
                if let Some(resp) = try_match_payload(&payload, expected_id, &mut fallback) {
                    return Ok(resp);
                }
            }
            continue;
        }
        if line.starts_with(':') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            let val = rest.strip_prefix(' ').unwrap_or(rest);
            data_lines.push(val);
        }
    }

    if !data_lines.is_empty() {
        let payload = data_lines.join("\n");
        if let Some(resp) = try_match_payload(&payload, expected_id, &mut fallback) {
            return Ok(resp);
        }
    }

    if let Some(resp) = fallback {
        return Ok(resp);
    }

    Err(HzxError::server_unavailable(
        "SSE response contained no matching JSON-RPC message",
    ))
}

fn try_match_payload(
    payload: &str,
    expected_id: u64,
    fallback: &mut Option<JsonRpcResponse>,
) -> Option<JsonRpcResponse> {
    let trimmed = payload.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return None;
    }
    if let Ok(resp) = serde_json::from_str::<JsonRpcResponse>(trimmed) {
        if id_matches(resp.id.as_ref(), expected_id) {
            return Some(resp);
        }
        if resp.error.is_some() && resp.id.is_none() && fallback.is_none() {
            *fallback = Some(resp);
        }
    } else if let Ok(batch) = serde_json::from_str::<Vec<JsonRpcResponse>>(trimmed) {
        for resp in batch {
            if id_matches(resp.id.as_ref(), expected_id) {
                return Some(resp);
            }
        }
    }
    None
}

fn id_matches(id: Option<&Value>, expected: u64) -> bool {
    match id {
        Some(Value::Number(n)) => n.as_u64() == Some(expected),
        Some(Value::String(s)) => s.parse::<u64>().ok() == Some(expected),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_matching_id_from_sse_stream() {
        let sse = concat!(
            ": keep-alive\n\n",
            "event: message\n",
            "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{}}\n\n",
            "event: message\n",
            "data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"ok\":false}}\n\n",
            "event: message\n",
            "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n\n",
        );
        let resp = parse_sse_response(sse, 1).unwrap();
        assert_eq!(resp.result.unwrap()["ok"], true);
    }

    #[test]
    fn handles_multiline_data_and_crlf() {
        let sse = "data: {\"jsonrpc\":\"2.0\",\r\ndata: \"id\":7,\r\ndata: \"result\":{\"v\":42}}\r\n\r\n";
        let resp = parse_sse_response(sse, 7).unwrap();
        assert_eq!(resp.result.unwrap()["v"], 42);
    }
}
