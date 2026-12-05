use crate::state::cursor::sha256_hex;
use regex::Regex;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub id: String,
    pub header: String,
    pub text: String,
}

/// Split `input` into records starting at each line matching `header_re` and continuing until
/// the next matching line (or end of input). Lines before the first matching header are ignored.
/// Record identity is `sha256("R\0<occurrence_idx>\0<header_line>")`.
pub fn split_records(input: &str, header_re: &Regex) -> Vec<Record> {
    let mut records: Vec<(String, Vec<&str>)> = Vec::new();
    for line in input.lines() {
        if header_re.is_match(line) {
            records.push((line.to_string(), vec![line]));
        } else if let Some((_, lines)) = records.last_mut() {
            lines.push(line);
        }
    }

    let mut header_counts: HashMap<String, usize> = HashMap::new();
    records
        .into_iter()
        .map(|(header, lines)| {
            let idx = header_counts.entry(header.clone()).or_insert(0);
            let id = sha256_hex(format!("R\0{idx}\0{header}").as_bytes());
            *idx += 1;
            Record {
                id,
                header,
                text: lines.join("\n"),
            }
        })
        .collect()
}

pub fn diff_new_records(
    input: &str,
    header_re: &Regex,
    seen: &HashSet<String>,
) -> (Vec<Record>, Vec<String>) {
    let all = split_records(input, header_re);
    let all_ids: Vec<String> = all.iter().map(|r| r.id.clone()).collect();
    let new_records = all.into_iter().filter(|r| !seen.contains(&r.id)).collect();
    (new_records, all_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_horizon_thread_events_and_distinguishes_identical_bodies() {
        let sample = "\
t-0lpmzm  Live polling verification
  status:    open

events:
  2026-12-05T11:29:26.185Z  mcp:odayq8pa  message
      Hello Host!
  2026-12-05T11:29:26.305Z  host/t-0lpmzm/1  message
      Inert model fixture response.
  2026-12-05T11:29:28.922Z  mcp:904m435f  message
      Hi from Bob!
  2026-12-05T11:29:28.938Z  host/t-0lpmzm/1  message
      Inert model fixture response.
";
        let header_re = Regex::new(r"^  \d{4}-\d\d-\d\dT[\d:.]+Z  ").unwrap();
        let recs = split_records(sample, &header_re);
        assert_eq!(recs.len(), 4);
        assert_ne!(recs[1].id, recs[3].id);
        assert!(recs[1].text.contains("Inert model fixture response."));
        assert!(recs[3].text.contains("Inert model fixture response."));

        // Filter like the design doc recipe
        let match_re = Regex::new(r"(?m)^  \S+  \S+  message$").unwrap();
        let exclude_re = Regex::new(r"(?m)^  \S+  mcp:").unwrap();
        let persona_replies: Vec<_> = recs
            .iter()
            .filter(|r| match_re.is_match(&r.text) && !exclude_re.is_match(&r.text))
            .collect();
        assert_eq!(persona_replies.len(), 2);
        assert!(persona_replies[0].header.contains("host/t-0lpmzm/1"));
        assert!(persona_replies[1].header.contains("host/t-0lpmzm/1"));
    }
}
