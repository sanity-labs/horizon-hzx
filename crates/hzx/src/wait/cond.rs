use crate::error::{HzxError, Result};
use crate::horizon::exec::ExecResult;
use crate::state::cursor::{sha256_hex, CursorState};
use crate::wait::lines::diff_new_lines;
use crate::wait::records::diff_new_records;
use jaq_core::load::{Arena, File, Loader};
use jaq_core::{data, unwrap_valr, Compiler, Ctx, Native, Vars};
use jaq_json::{read, Val};
use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamSelect {
    Stdout,
    Stderr,
    Both,
}

impl StreamSelect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
            Self::Both => "both",
        }
    }

    pub fn extract(self, res: &ExecResult) -> String {
        match self {
            Self::Stdout => res.stdout.clone(),
            Self::Stderr => res.stderr.clone(),
            Self::Both => {
                if res.stderr.is_empty() {
                    res.stdout.clone()
                } else if res.stdout.is_empty() {
                    res.stderr.clone()
                } else {
                    format!("{}{}", res.stdout, res.stderr)
                }
            }
        }
    }
}

pub struct CompiledJq {
    filter: jaq_core::compile::Filter<Native<data::JustLut<Val>>>,
}

impl CompiledJq {
    pub fn compile(expr: &str) -> Result<Self> {
        let program = File {
            code: expr,
            path: (),
        };
        let defs = jaq_core::defs()
            .chain(jaq_std::defs())
            .chain(jaq_json::defs());
        let funs = jaq_core::funs()
            .chain(jaq_std::funs())
            .chain(jaq_json::funs());
        let loader = Loader::new(defs);
        let arena = Arena::default();
        let modules = loader.load(&arena, program).map_err(|errs| {
            let msg = errs
                .into_iter()
                .map(|(_, e)| format!("{e:?}"))
                .collect::<Vec<_>>()
                .join("; ");
            HzxError::bad_data(format!("invalid --until-jq expression '{expr}': {msg}"))
        })?;
        let filter = Compiler::default()
            .with_funs(funs)
            .compile(modules)
            .map_err(|errs| {
                let msg = errs
                    .into_iter()
                    .map(|(_, e)| format!("{e:?}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                HzxError::bad_data(format!("failed compiling --until-jq '{expr}': {msg}"))
            })?;
        Ok(Self { filter })
    }

    pub fn is_truthy(&self, stdout: &str) -> bool {
        let Ok(val) = read::parse_single(stdout.as_bytes()) else {
            return false;
        };
        let ctx = Ctx::<data::JustLut<Val>>::new(&self.filter.lut, Vars::new([]));
        let mut out = self.filter.id.run((ctx, val)).map(unwrap_valr);
        while let Some(Ok(v)) = out.next() {
            if is_jaq_truthy(&v) {
                return true;
            }
        }
        false
    }
}

fn is_jaq_truthy(v: &Val) -> bool {
    !matches!(v, Val::Null | Val::Bool(false))
}

pub struct WaitConditions {
    pub until_exit: Option<i32>,
    pub until_regex: Option<Regex>,
    pub until_jq: Option<CompiledJq>,
    pub until_change: bool,
    pub new_lines: bool,
    pub records_header: Option<Regex>,
    pub filter_match: Option<Regex>,
    pub filter_exclude: Option<Regex>,
    pub stream: StreamSelect,
}

impl WaitConditions {
    pub fn uses_cursor_baseline(&self) -> bool {
        self.until_change || self.new_lines || self.records_header.is_some()
    }

    pub fn is_incremental(&self) -> bool {
        self.new_lines || self.records_header.is_some()
    }
}

#[derive(Debug)]
pub struct PollEvaluation {
    pub matched: bool,
    pub emitted_items: Option<Vec<String>>,
    pub new_baseline_hash: Option<String>,
    pub new_seen_ids: Vec<String>,
    pub established_initial_baseline: bool,
}

pub fn evaluate_poll(
    conds: &WaitConditions,
    res: &ExecResult,
    cursor: &CursorState,
    has_baseline: bool,
) -> PollEvaluation {
    let text = conds.stream.extract(res);
    let current_hash = sha256_hex(text.as_bytes());

    // First poll with no persisted cursor establishes the baseline without reporting existing items.
    if conds.uses_cursor_baseline() && !has_baseline {
        let mut init_ids = Vec::new();
        if conds.new_lines {
            let (_, ids) = diff_new_lines(&text, &cursor.seen_set());
            init_ids.extend(ids);
        }
        if let Some(header_re) = &conds.records_header {
            let (_, ids) = diff_new_records(&text, header_re, &cursor.seen_set());
            init_ids.extend(ids);
        }
        return PollEvaluation {
            matched: false,
            emitted_items: None,
            new_baseline_hash: Some(current_hash),
            new_seen_ids: init_ids,
            established_initial_baseline: true,
        };
    }

    let mut matched = true;
    let mut emitted_items: Option<Vec<String>> = None;
    let mut new_seen_ids = Vec::new();

    if let Some(expected) = conds.until_exit {
        if res.exit_code != expected {
            matched = false;
        }
    }

    if let Some(re) = &conds.until_regex {
        if !re.is_match(&text) {
            matched = false;
        }
    }

    if let Some(jq) = &conds.until_jq {
        if !jq.is_truthy(&res.stdout) {
            matched = false;
        }
    }

    if conds.until_change {
        let changed = cursor.baseline_hash.as_deref() != Some(current_hash.as_str());
        if !changed {
            matched = false;
        }
    }

    let seen = cursor.seen_set();

    if conds.new_lines {
        let (new_lines, all_ids) = diff_new_lines(&text, &seen);
        new_seen_ids.extend(all_ids);
        let filtered: Vec<String> = new_lines
            .into_iter()
            .map(|l| l.text)
            .filter(|line| {
                let m_ok = conds
                    .filter_match
                    .as_ref()
                    .is_none_or(|re| re.is_match(line));
                let e_ok = conds
                    .filter_exclude
                    .as_ref()
                    .is_none_or(|re| !re.is_match(line));
                m_ok && e_ok
            })
            .collect();
        if filtered.is_empty() {
            matched = false;
        } else {
            emitted_items = Some(filtered);
        }
    }

    if let Some(header_re) = &conds.records_header {
        let (new_records, all_ids) = diff_new_records(&text, header_re, &seen);
        new_seen_ids.extend(all_ids);
        let filtered: Vec<String> = new_records
            .into_iter()
            .map(|r| r.text)
            .filter(|rec| {
                let m_ok = conds
                    .filter_match
                    .as_ref()
                    .is_none_or(|re| re.is_match(rec));
                let e_ok = conds
                    .filter_exclude
                    .as_ref()
                    .is_none_or(|re| !re.is_match(rec));
                m_ok && e_ok
            })
            .collect();
        if filtered.is_empty() {
            matched = false;
        } else {
            emitted_items = Some(filtered);
        }
    }

    PollEvaluation {
        matched,
        emitted_items,
        new_baseline_hash: Some(current_hash),
        new_seen_ids,
        established_initial_baseline: false,
    }
}

pub fn compile_regex(pattern: &str, flag_name: &str) -> Result<Regex> {
    Regex::new(pattern)
        .map_err(|e| HzxError::bad_data(format!("invalid regex for {flag_name}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn exec_out(stdout: &str, exit_code: i32) -> ExecResult {
        ExecResult {
            stdout: stdout.to_string(),
            stderr: String::new(),
            exit_code,
            cwd: "/workspace/home".to_string(),
            env: BTreeMap::new(),
        }
    }

    #[test]
    fn jq_condition_evaluates_truthiness() {
        let jq = CompiledJq::compile(r#".status == "done" and .count > 2"#).unwrap();
        assert!(jq.is_truthy(r#"{"status":"done","count":3}"#));
        assert!(!jq.is_truthy(r#"{"status":"done","count":1}"#));
        assert!(!jq.is_truthy("not json"));
    }

    #[test]
    fn until_change_baselines_first_poll_then_matches_on_change() {
        let conds = WaitConditions {
            until_exit: None,
            until_regex: None,
            until_jq: None,
            until_change: true,
            new_lines: false,
            records_header: None,
            filter_match: None,
            filter_exclude: None,
            stream: StreamSelect::Stdout,
        };
        let mut cursor = CursorState::default();
        let ev1 = evaluate_poll(&conds, &exec_out("v1\n", 0), &cursor, false);
        assert!(!ev1.matched);
        assert!(ev1.established_initial_baseline);
        cursor.set_baseline_hash(ev1.new_baseline_hash.unwrap());

        let ev2 = evaluate_poll(&conds, &exec_out("v1\n", 0), &cursor, true);
        assert!(!ev2.matched);

        let ev3 = evaluate_poll(&conds, &exec_out("v2\n", 0), &cursor, true);
        assert!(ev3.matched);
    }
}
