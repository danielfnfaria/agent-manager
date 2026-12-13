//! One-line summary for prompts and tool results (finding 9).
//! The full body never leaves here: the screen may end up in a recording.

/// Maximum characters of the original text that the summary preserves.
pub const CHAR_LIMIT: usize = 80;

/// Reduces `text` to a single line of at most [`CHAR_LIMIT`] characters of the
/// original, indicating how many characters were omitted.
pub fn summarize(text: &str) -> String {
    let normalized = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let total = normalized.chars().count();
    if total <= CHAR_LIMIT {
        return normalized;
    }
    let kept: String = normalized.chars().take(CHAR_LIMIT).collect();
    let omitted = total - CHAR_LIMIT;
    format!(
        "{}{CUT}{OMITTED_OPEN}{omitted}{OMITTED_CLOSE}",
        kept.trim_end()
    )
}

const CUT: &str = "…";
const OMITTED_OPEN: &str = " [";
const OMITTED_CLOSE: &str = " characters omitted]";

/// Inverse of [`summarize`] as far as the screen cares: splits the summarized
/// body (with the cut ellipsis) from the omitted size, in characters. Without
/// the indicator, returns the whole text and `None`. Whoever produces and
/// whoever reads the indicator use the same constants, so the format cannot diverge.
pub fn split_omitted(text: &str) -> (&str, Option<u64>) {
    let Some(without_end) = text.strip_suffix(OMITTED_CLOSE) else {
        return (text, None);
    };
    let mark = format!("{CUT}{OMITTED_OPEN}");
    let Some(start) = without_end.rfind(&mark) else {
        return (text, None);
    };
    match without_end[start + mark.len()..].parse::<u64>() {
        Ok(n) => (&text[..start + CUT.len()], Some(n)),
        Err(_) => (text, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_omitted_is_the_inverse_of_summarize() {
        let summary = summarize(&"x".repeat(5_000));
        let (body, n) = split_omitted(&summary);
        assert_eq!(n, Some(4_920));
        assert_eq!(body.chars().count(), CHAR_LIMIT + 1);
        assert!(body.ends_with('…'));
        assert_eq!(split_omitted("short"), ("short", None));
        assert_eq!(split_omitted("a… [x characters omitted]").1, None);
    }

    #[test]
    fn five_thousand_character_prompt_becomes_one_bounded_line() {
        let body = format!("{}\n{}", "a".repeat(2_500), "b ".repeat(1_250));
        let summary = summarize(&body);
        assert!(!summary.contains('\n'));
        assert!(summary.chars().count() <= CHAR_LIMIT + 40);
        assert!(summary.contains("omitted"));
        let normalized = body.split_whitespace().collect::<Vec<_>>().join(" ");
        let expected = normalized.chars().count() - CHAR_LIMIT;
        assert!(summary.contains(&format!("{expected} characters omitted")));
        assert!(!summary.contains(&body));
    }

    #[test]
    fn short_text_passes_whole_on_one_line() {
        assert_eq!(summarize("hello\n\tworld  \r\n"), "hello world");
        assert!(!summarize("hello").contains("omitted"));
    }

    #[test]
    fn empty_text_becomes_empty() {
        assert_eq!(summarize(""), "");
    }
}
