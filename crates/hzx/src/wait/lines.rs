use crate::state::cursor::sha256_hex;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedLine {
    pub id: String,
    pub text: String,
}

/// Convert stream lines into occurrence-indexed line IDs so repeated identical lines
/// are detected whenever their occurrence count increases.
pub fn index_lines(text: &str) -> Vec<IndexedLine> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut out = Vec::new();
    for line in text.lines() {
        let idx = counts.entry(line).or_insert(0);
        let id = sha256_hex(format!("L\0{idx}\0{line}").as_bytes());
        *idx += 1;
        out.push(IndexedLine {
            id,
            text: line.to_string(),
        });
    }
    out
}

/// Return lines whose occurrence-indexed ID is not in `seen`.
pub fn diff_new_lines(text: &str, seen: &HashSet<String>) -> (Vec<IndexedLine>, Vec<String>) {
    let indexed = index_lines(text);
    let all_ids: Vec<String> = indexed.iter().map(|l| l.id.clone()).collect();
    let new_lines = indexed
        .into_iter()
        .filter(|l| !seen.contains(&l.id))
        .collect();
    (new_lines, all_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_repeated_identical_lines_via_multiset_diff() {
        let baseline = "ok\nok\n";
        let (_, base_ids) = diff_new_lines(baseline, &HashSet::new());
        let seen: HashSet<String> = base_ids.into_iter().collect();

        // Same 2 lines -> nothing new
        let (new1, _) = diff_new_lines("ok\nok\n", &seen);
        assert!(new1.is_empty());

        // 3rd identical line -> detected once!
        let (new2, _) = diff_new_lines("ok\nok\nok\n", &seen);
        assert_eq!(new2.len(), 1);
        assert_eq!(new2[0].text, "ok");
    }
}
