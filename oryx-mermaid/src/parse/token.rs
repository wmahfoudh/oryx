//! Reading a line of a source around its quotes.
//!
//! A label can hold the marks of the grammar (a colon, a comma, `%%`)
//! between double quotes, where they are text.

/// The text without the pair of double quotes around it, trimmed. A
/// text with no such pair is trimmed and nothing more.
pub(crate) fn unquote(s: &str) -> &str {
    let s = s.trim();
    let mut chars = s.chars();
    if let (Some('"'), Some('"')) = (chars.next(), chars.next_back()) {
        return &s[1..s.len() - 1];
    }
    s
}

/// The first byte of `needle` in `haystack` outside double quotes.
pub(crate) fn find_unquoted(haystack: &str, needle: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let nb = needle.as_bytes();
    let mut in_quote = false;
    let mut i = 0;
    while i + nb.len() <= bytes.len() {
        if bytes[i] == b'"' {
            in_quote = !in_quote;
            i += 1;
            continue;
        }
        if !in_quote && &bytes[i..i + nb.len()] == nb {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unquote_strips_double_quotes() {
        assert_eq!(unquote("  \"hi\" "), "hi");
        assert_eq!(unquote("plain"), "plain");
        assert_eq!(unquote("'x'"), "'x'");
        // A lone quote is no pair.
        assert_eq!(unquote("\""), "\"");
        assert_eq!(unquote("\"漢\""), "漢");
    }

    #[test]
    fn find_unquoted_skips_quoted_run() {
        assert_eq!(find_unquoted("a\"..\"..b", ".."), Some(5));
        assert_eq!(find_unquoted("\"..\"", ".."), None);
    }
}
