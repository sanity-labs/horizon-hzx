use crate::error::{ErrorCode, HzxError, Result};
use crate::horizon::exec::ExecResult;
use crate::state::cursor::{load_cursor, lock_cursor, save_cursor, CursorState};
use crate::wait::clock::{apply_jitter, Clock};
use crate::wait::cond::{evaluate_poll, WaitConditions};
use jiff::Timestamp;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const MIN_INTERVAL: Duration = Duration::from_secs(2);
pub const MAX_CONSECUTIVE_TRANSIENT_ERRORS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmitMode {
    First,
    Stream,
}

#[derive(Debug, Clone)]
pub struct WaitConfig {
    pub interval: Duration,
    pub timeout: Option<Duration>,
    pub jitter_pct: u8,
    pub emit: EmitMode,
    pub count: Option<usize>,
    pub verbose: bool,
    pub cursor_key: Option<String>,
    pub cursor_path: Option<PathBuf>,
}

impl WaitConfig {
    /// Per-poll request timeout: `min(3 * interval, 60s)`.
    pub fn poll_request_timeout(&self) -> Duration {
        let triple = self.interval.saturating_mul(3);
        triple.min(Duration::from_secs(60))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WaitFinalJson {
    pub matched: bool,
    pub polls: u64,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WaitStreamEvent {
    pub ts: String,
    pub poll: u64,
    pub exit_code: i32,
    pub new: Vec<String>,
}

pub enum WaitOutcome {
    Matched(WaitFinalJson),
    StreamFinished { batches: usize },
    TimedOut(WaitFinalJson),
}

/// Core polling loop parameterized by `poll_fn`, `emit_batch_fn`, and injectable `Clock`.
/// `emit_batch_fn` must flush output before returning so cursor persistence achieves at-least-once delivery.
#[allow(clippy::too_many_arguments)]
pub fn run_wait_loop<C, P, E>(
    cfg: &WaitConfig,
    conds: &WaitConditions,
    clock: &mut C,
    interrupted: &AtomicBool,
    mut poll_fn: P,
    mut emit_batch_fn: E,
) -> Result<WaitOutcome>
where
    C: Clock,
    P: FnMut(Duration) -> Result<ExecResult>,
    E: FnMut(&WaitStreamEvent, &ExecResult) -> Result<()>,
{
    let (mut cursor, mut has_baseline) = load_initial_cursor(cfg)?;
    let mut polls: u64 = 0;
    let mut consecutive_transient: usize = 0;
    let mut batches_emitted: usize = 0;
    let mut last_exit_code: Option<i32> = None;

    loop {
        if interrupted.load(Ordering::SeqCst) {
            return Err(HzxError::interrupted());
        }

        polls += 1;
        let poll_timeout = cfg.poll_request_timeout();
        let res = match poll_fn(poll_timeout) {
            Ok(r) => {
                consecutive_transient = 0;
                last_exit_code = Some(r.exit_code);
                r
            }
            Err(err) => {
                if matches!(err.code, ErrorCode::AuthInvalid | ErrorCode::AuthMissing) {
                    return Err(err);
                }
                if matches!(
                    err.code,
                    ErrorCode::ServerUnavailable
                        | ErrorCode::BadRequest
                        | ErrorCode::ServerError
                        | ErrorCode::OutcomeUnknown
                ) {
                    consecutive_transient += 1;
                    if cfg.verbose {
                        eprintln!(
                            "hzx: poll {polls} transient error ({consecutive_transient}/{MAX_CONSECUTIVE_TRANSIENT_ERRORS}): {}",
                            err.message
                        );
                    }
                    if consecutive_transient >= MAX_CONSECUTIVE_TRANSIENT_ERRORS {
                        return Err(err);
                    }
                    if !sleep_next(cfg, clock, interrupted)? {
                        return Ok(WaitOutcome::TimedOut(WaitFinalJson {
                            matched: false,
                            polls,
                            elapsed_ms: clock.now().as_millis() as u64,
                            exit_code: last_exit_code,
                            stdout: None,
                            new: None,
                            cursor: cfg.cursor_key.clone(),
                        }));
                    }
                    continue;
                }
                return Err(err);
            }
        };

        let eval = evaluate_poll(conds, &res, &cursor, has_baseline);

        if eval.established_initial_baseline {
            if let Some(h) = eval.new_baseline_hash {
                cursor.set_baseline_hash(h);
            }
            cursor.record_seen(eval.new_seen_ids);
            has_baseline = true;
            persist_cursor(cfg, &cursor)?;
        } else if eval.matched {
            let items = eval
                .emitted_items
                .clone()
                .unwrap_or_else(|| vec![conds.stream.extract(&res)]);
            let event = WaitStreamEvent {
                ts: Timestamp::now().to_string(),
                poll: polls,
                exit_code: res.exit_code,
                new: items.clone(),
            };

            // Emit and flush BEFORE persisting cursor (at-least-once delivery).
            emit_batch_fn(&event, &res)?;

            if let Some(h) = eval.new_baseline_hash {
                cursor.set_baseline_hash(h);
            }
            if !eval.new_seen_ids.is_empty() {
                cursor.record_seen(eval.new_seen_ids);
            }
            if conds.uses_cursor_baseline() {
                persist_cursor(cfg, &cursor)?;
            }

            batches_emitted += 1;
            match cfg.emit {
                EmitMode::First => {
                    return Ok(WaitOutcome::Matched(WaitFinalJson {
                        matched: true,
                        polls,
                        elapsed_ms: clock.now().as_millis() as u64,
                        exit_code: Some(res.exit_code),
                        stdout: if conds.is_incremental() {
                            None
                        } else {
                            Some(res.stdout)
                        },
                        new: if conds.is_incremental() {
                            Some(items)
                        } else {
                            None
                        },
                        cursor: cfg.cursor_key.clone(),
                    }));
                }
                EmitMode::Stream => {
                    if let Some(limit) = cfg.count {
                        if batches_emitted >= limit {
                            return Ok(WaitOutcome::StreamFinished {
                                batches: batches_emitted,
                            });
                        }
                    }
                }
            }
        } else {
            // Non-matching poll: if incremental saw new non-matching records (e.g. excluded),
            // do not re-check them forever — record seen ids safely since nothing was emitted.
            if conds.is_incremental() && !eval.new_seen_ids.is_empty() {
                cursor.record_seen(eval.new_seen_ids);
                persist_cursor(cfg, &cursor)?;
            }
        }

        if !sleep_next(cfg, clock, interrupted)? {
            return Ok(WaitOutcome::TimedOut(WaitFinalJson {
                matched: false,
                polls,
                elapsed_ms: clock.now().as_millis() as u64,
                exit_code: last_exit_code,
                stdout: None,
                new: None,
                cursor: cfg.cursor_key.clone(),
            }));
        }
    }
}

fn sleep_next<C: Clock>(cfg: &WaitConfig, clock: &mut C, interrupted: &AtomicBool) -> Result<bool> {
    let now = clock.now();
    if let Some(limit) = cfg.timeout {
        if now >= limit {
            return Ok(false);
        }
        let unit = clock.jitter_unit();
        let mut wait_dur = apply_jitter(cfg.interval, cfg.jitter_pct, unit);
        let remaining = limit - now;
        if wait_dur > remaining {
            wait_dur = remaining;
        }
        if !clock.sleep(wait_dur, interrupted) {
            return Err(HzxError::interrupted());
        }
        if clock.now() >= limit {
            return Ok(false);
        }
        Ok(true)
    } else {
        let unit = clock.jitter_unit();
        let wait_dur = apply_jitter(cfg.interval, cfg.jitter_pct, unit);
        if !clock.sleep(wait_dur, interrupted) {
            return Err(HzxError::interrupted());
        }
        Ok(true)
    }
}

fn load_initial_cursor(cfg: &WaitConfig) -> Result<(CursorState, bool)> {
    let Some(path) = &cfg.cursor_path else {
        return Ok((CursorState::default(), false));
    };
    let key = cfg.cursor_key.as_deref().unwrap_or("default");
    let _lock = lock_cursor(path, key)?;
    match load_cursor(path)? {
        Some(c) => {
            let has_base = c.baseline_hash.is_some() || !c.seen.is_empty();
            Ok((c, has_base))
        }
        None => Ok((CursorState::default(), false)),
    }
}

fn persist_cursor(cfg: &WaitConfig, cursor: &CursorState) -> Result<()> {
    let Some(path) = &cfg.cursor_path else {
        return Ok(());
    };
    let key = cfg.cursor_key.as_deref().unwrap_or("default");
    let _lock = lock_cursor(path, key)?;
    save_cursor(path, cursor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wait::clock::FakeClock;
    use crate::wait::cond::{compile_regex, StreamSelect};
    use std::collections::BTreeMap;
    use tempfile::TempDir;

    fn mk_res(stdout: &str, exit_code: i32) -> ExecResult {
        ExecResult {
            stdout: stdout.to_string(),
            stderr: String::new(),
            exit_code,
            cwd: "/workspace/home".to_string(),
            env: BTreeMap::new(),
        }
    }

    #[test]
    fn waits_for_record_across_two_invocations_without_rereporting() {
        let dir = TempDir::new().unwrap();
        let cursor_path = dir.path().join("t-1.json");
        let cfg = WaitConfig {
            interval: Duration::from_secs(10),
            timeout: Some(Duration::from_secs(60)),
            jitter_pct: 0,
            emit: EmitMode::First,
            count: None,
            verbose: false,
            cursor_key: Some("t-1".to_string()),
            cursor_path: Some(cursor_path.clone()),
        };
        let conds = WaitConditions {
            until_exit: None,
            until_regex: None,
            until_jq: None,
            until_change: false,
            new_lines: false,
            records_header: Some(
                compile_regex(r"^  \d{4}-\d\d-\d\dT[\d:.]+Z  ", "--records").unwrap(),
            ),
            filter_match: Some(compile_regex(r"(?m)^  \S+  \S+  message$", "--match").unwrap()),
            filter_exclude: Some(compile_regex(r"(?m)^  \S+  mcp:", "--exclude").unwrap()),
            stream: StreamSelect::Stdout,
        };

        let p1 = "events:\n  2026-12-05T11:00:00.000Z  mcp:alice  message\n      hi\n";
        let p2 = "events:\n  2026-12-05T11:00:00.000Z  mcp:alice  message\n      hi\n";
        let p3 = "events:\n  2026-12-05T11:00:00.000Z  mcp:alice  message\n      hi\n  2026-12-05T11:00:05.000Z  host/t-1/1  message\n      Reply one.\n";

        let polls_run1 = [p1, p2, p3];
        let mut idx = 0usize;
        let mut clock = FakeClock::new();
        let interrupted = AtomicBool::new(false);
        let mut emitted = Vec::new();

        let outcome = run_wait_loop(
            &cfg,
            &conds,
            &mut clock,
            &interrupted,
            |_| {
                let s = polls_run1[idx.min(polls_run1.len() - 1)];
                idx += 1;
                Ok(mk_res(s, 0))
            },
            |ev, _| {
                emitted.extend(ev.new.clone());
                Ok(())
            },
        )
        .unwrap();

        match outcome {
            WaitOutcome::Matched(json) => {
                assert!(json.matched);
                assert_eq!(json.polls, 3);
                assert_eq!(emitted.len(), 1);
                assert!(emitted[0].contains("Reply one."));
            }
            _ => panic!("expected match"),
        }

        // Second invocation with same cursor: p3 is already seen, p4 has Reply two.
        let p4 = "events:\n  2026-12-05T11:00:00.000Z  mcp:alice  message\n      hi\n  2026-12-05T11:00:05.000Z  host/t-1/1  message\n      Reply one.\n  2026-12-05T11:00:20.000Z  host/t-1/1  message\n      Reply one.\n";
        let polls_run2 = [p3, p4];
        let mut idx2 = 0usize;
        let mut clock2 = FakeClock::new();
        let mut emitted2 = Vec::new();

        let outcome2 = run_wait_loop(
            &cfg,
            &conds,
            &mut clock2,
            &interrupted,
            |_| {
                let s = polls_run2[idx2.min(polls_run2.len() - 1)];
                idx2 += 1;
                Ok(mk_res(s, 0))
            },
            |ev, _| {
                emitted2.extend(ev.new.clone());
                Ok(())
            },
        )
        .unwrap();

        match outcome2 {
            WaitOutcome::Matched(json) => {
                assert_eq!(json.polls, 2);
                assert_eq!(emitted2.len(), 1);
                assert!(emitted2[0].contains("11:00:20.000Z"));
            }
            _ => panic!("expected match on second invocation"),
        }
    }

    #[test]
    fn exits_immediately_on_auth_error_and_after_5_transient_errors() {
        let cfg = WaitConfig {
            interval: Duration::from_secs(2),
            timeout: Some(Duration::from_secs(60)),
            jitter_pct: 0,
            emit: EmitMode::First,
            count: None,
            verbose: false,
            cursor_key: None,
            cursor_path: None,
        };
        let conds = WaitConditions {
            until_exit: Some(0),
            until_regex: None,
            until_jq: None,
            until_change: false,
            new_lines: false,
            records_header: None,
            filter_match: None,
            filter_exclude: None,
            stream: StreamSelect::Stdout,
        };

        let mut clock = FakeClock::new();
        let interrupted = AtomicBool::new(false);
        let mut calls = 0;
        let err = run_wait_loop(
            &cfg,
            &conds,
            &mut clock,
            &interrupted,
            |_| {
                calls += 1;
                Err(HzxError::auth_invalid("401"))
            },
            |_, _| Ok(()),
        )
        .err()
        .unwrap();
        assert_eq!(err.exit_code(), 77);
        assert_eq!(calls, 1);

        let mut clock2 = FakeClock::new();
        let mut calls2 = 0;
        let err2 = run_wait_loop(
            &cfg,
            &conds,
            &mut clock2,
            &interrupted,
            |_| {
                calls2 += 1;
                Err(HzxError::server_unavailable("503"))
            },
            |_, _| Ok(()),
        )
        .err()
        .unwrap();
        assert_eq!(err2.exit_code(), 69);
        assert_eq!(calls2, 5);
    }
}
