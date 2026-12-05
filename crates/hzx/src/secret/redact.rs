use regex::Regex;
use std::sync::OnceLock;

fn token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"persona_(pat|oat|ort|oac|run|job)_[A-Za-z0-9_-]+")
            .expect("valid redaction regex")
    })
}

/// Replace any Horizon token (`persona_(pat|oat|ort|oac|run|job)_...`) with `[REDACTED]`.
pub fn redact(input: &str) -> String {
    token_regex().replace_all(input, "[REDACTED]").into_owned()
}

/// Return the first 8 random characters of a token (after the `persona_<kind>_` prefix)
/// followed by an ellipsis, safe for display without exposing the secret or tripping redaction.
pub fn token_random_prefix(token: &str) -> String {
    let body = if let Some(rest) = token.strip_prefix("persona_") {
        if let Some((_, after)) = rest.split_once('_') {
            after
        } else {
            rest
        }
    } else {
        token
    };
    let prefix: String = body.chars().take(8).collect();
    if prefix.is_empty() {
        "…".to_string()
    } else {
        format!("{prefix}…")
    }
}

/// Install a panic hook that redacts tokens before writing panic messages to stderr.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let msg = redact(&info.to_string());
        eprintln!("hzx: internal: panic: {msg}");
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn redacts_all_known_prefixes() {
        for kind in ["pat", "oat", "ort", "oac", "run", "job"] {
            let tok = format!("persona_{kind}_AbCdEf123456_-xyz");
            let input = format!("Authorization: Bearer {tok} failed");
            let out = redact(&input);
            assert_eq!(out, "Authorization: Bearer [REDACTED] failed");
            assert!(!out.contains(&tok));
        }
    }

    #[test]
    fn random_prefix_omits_marker_and_is_not_redacted() {
        let tok = "persona_pat_12345678abcdefgh";
        let pref = token_random_prefix(tok);
        assert_eq!(pref, "12345678…");
        assert_eq!(redact(&pref), pref);
    }

    proptest! {
        #[test]
        fn proptest_redacts_arbitrary_tokens(
            before in "[^a-zA-Z0-9_-]{0,20}",
            kind in prop_oneof!["pat", "oat", "ort", "oac", "run", "job"],
            body in "[A-Za-z0-9_-]{4,48}",
            after in "[^a-zA-Z0-9_-]{0,20}",
        ) {
            let token = format!("persona_{kind}_{body}");
            let text = format!("{before}{token}{after}");
            let redacted = redact(&text);
            prop_assert!(!redacted.contains(&token));
            prop_assert!(redacted.contains("[REDACTED]"));
            prop_assert!(!token_regex().is_match(&redacted));
        }
    }
}
