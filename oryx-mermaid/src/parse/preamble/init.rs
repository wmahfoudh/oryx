//! The object of an `%%{init: {…}}%%` directive, read into pairs of a
//! dotted key and a value.

use super::KEY_MOST;

/// The deepest nesting of objects that is read: a deeper one is left
/// out with what it holds.
const DEEPEST: usize = 16;

/// Reads the object of an `%%{init: {…}}%%` into pairs of a dotted key
/// and a value. The text is nearly JSON: single or double quotes, bare
/// keys and values, and nested objects, whose keys are joined with a
/// dot. The read starts at the first `{`, after the word `init:`.
///
/// A key is kept while its dotted form is at most `KEY_MOST` bytes:
/// what is under a longer one is read and left out, so that a long key
/// is not copied for each value under it.
pub(super) fn parse_init_object(inner: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = inner.chars().collect();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < chars.len() && chars[pos] != '{' {
        pos += 1;
    }
    parse_object(&chars, &mut pos, Some(""), 0, &mut out);
    out
}

/// Reads the object that opens at `chars[*pos]`, a `{`, and adds its
/// values under `prefix`. With no prefix the object is under a key
/// that is too long: it is read to its end and nothing is added.
fn parse_object(
    chars: &[char],
    pos: &mut usize,
    prefix: Option<&str>,
    depth: usize,
    out: &mut Vec<(String, String)>,
) {
    if *pos >= chars.len() || chars[*pos] != '{' {
        return;
    }
    *pos += 1;
    loop {
        skip_sep(chars, pos);
        if *pos >= chars.len() || chars[*pos] == '}' {
            *pos += 1;
            return;
        }
        let Some(key) = parse_token(chars, pos, true) else {
            return;
        };
        skip_ws(chars, pos);
        if *pos >= chars.len() || chars[*pos] != ':' {
            return;
        }
        *pos += 1;
        skip_ws(chars, pos);
        if *pos < chars.len() && chars[*pos] == '{' {
            if depth >= DEEPEST {
                return;
            }
            let nested = prefix
                .filter(|prefix| prefix.len() + key.len() < KEY_MOST)
                .map(|prefix| format!("{prefix}{key}."));
            parse_object(chars, pos, nested.as_deref(), depth + 1, out);
        } else if let Some(value) = parse_token(chars, pos, false) {
            if let Some(prefix) = prefix.filter(|prefix| prefix.len() + key.len() <= KEY_MOST) {
                out.push((format!("{prefix}{key}"), value));
            }
        }
    }
}

/// Reads a token, between quotes or bare. A bare key ends at `:`, `,`,
/// `}` or a space. A bare value ends at `,` or `}`, so that a value of
/// several words is whole.
fn parse_token(chars: &[char], pos: &mut usize, is_key: bool) -> Option<String> {
    skip_ws(chars, pos);
    if *pos >= chars.len() {
        return None;
    }
    let c = chars[*pos];
    if c == '"' || c == '\'' {
        *pos += 1;
        let start = *pos;
        while *pos < chars.len() && chars[*pos] != c {
            *pos += 1;
        }
        let s: String = chars[start..*pos].iter().collect();
        if *pos < chars.len() {
            *pos += 1;
        }
        return Some(s);
    }
    let start = *pos;
    while *pos < chars.len() {
        let c = chars[*pos];
        if c == ',' || c == '}' || (is_key && (c == ':' || c.is_whitespace())) {
            break;
        }
        *pos += 1;
    }
    let s: String = chars[start..*pos].iter().collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn skip_ws(chars: &[char], pos: &mut usize) {
    while *pos < chars.len() && chars[*pos].is_whitespace() {
        *pos += 1;
    }
}

/// Skips the spaces and the commas between two entries of an object.
fn skip_sep(chars: &[char], pos: &mut usize) {
    while *pos < chars.len() && (chars[*pos].is_whitespace() || chars[*pos] == ',') {
        *pos += 1;
    }
}
