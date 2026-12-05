use crate::error::HzxError;
use crate::secret::redact::redact;
use serde::Serialize;
use std::io::{self, Write};

#[derive(Debug, Clone, Copy)]
pub struct Output {
    pub json: bool,
    pub jsonl: bool,
    pub quiet: bool,
    pub no_color: bool,
}

impl Output {
    pub fn new(json: bool, quiet: bool, no_color: bool) -> Self {
        Self {
            json,
            jsonl: false,
            quiet,
            no_color,
        }
    }

    pub fn with_jsonl(mut self, jsonl: bool) -> Self {
        self.jsonl = jsonl;
        self
    }

    pub fn print_json<T: Serialize>(&self, value: &T) -> crate::error::Result<()> {
        let s = serde_json::to_string_pretty(value)
            .map_err(|e| HzxError::internal(format!("failed to serialize JSON output: {e}")))?;
        let mut out = io::stdout().lock();
        writeln!(out, "{}", redact(&s))
            .map_err(|e| HzxError::internal(format!("failed to write stdout: {e}")))?;
        out.flush()
            .map_err(|e| HzxError::internal(format!("failed to flush stdout: {e}")))?;
        Ok(())
    }

    pub fn print_jsonl<T: Serialize>(&self, value: &T) -> crate::error::Result<()> {
        let s = serde_json::to_string(value)
            .map_err(|e| HzxError::internal(format!("failed to serialize JSONL output: {e}")))?;
        let mut out = io::stdout().lock();
        writeln!(out, "{}", redact(&s))
            .map_err(|e| HzxError::internal(format!("failed to write stdout: {e}")))?;
        out.flush()
            .map_err(|e| HzxError::internal(format!("failed to flush stdout: {e}")))?;
        Ok(())
    }

    pub fn print_text(&self, text: &str) -> crate::error::Result<()> {
        let mut out = io::stdout().lock();
        write!(out, "{}", redact(text))
            .map_err(|e| HzxError::internal(format!("failed to write stdout: {e}")))?;
        out.flush()
            .map_err(|e| HzxError::internal(format!("failed to flush stdout: {e}")))?;
        Ok(())
    }

    pub fn println_text(&self, text: &str) -> crate::error::Result<()> {
        let mut out = io::stdout().lock();
        writeln!(out, "{}", redact(text))
            .map_err(|e| HzxError::internal(format!("failed to write stdout: {e}")))?;
        out.flush()
            .map_err(|e| HzxError::internal(format!("failed to flush stdout: {e}")))?;
        Ok(())
    }

    pub fn diag(&self, msg: &str) {
        if !self.quiet {
            eprintln!("hzx: {}", redact(msg));
        }
    }

    pub fn diag_always(&self, msg: &str) {
        eprintln!("hzx: {}", redact(msg));
    }

    pub fn error(&self, err: &HzxError) {
        let code = err.code.as_str();
        let message = redact(&err.message);
        let hint = err.hint.as_deref().map(redact);

        eprintln!("hzx: {code}: {message}");
        if let Some(h) = &hint {
            eprintln!("hzx: hint: {h}");
        }

        if self.json {
            let envelope = serde_json::json!({
                "error": {
                    "code": code,
                    "message": message,
                    "hint": hint,
                }
            });
            if self.jsonl {
                let _ = self.print_jsonl(&envelope);
            } else {
                let _ = self.print_json(&envelope);
            }
        }
    }
}
