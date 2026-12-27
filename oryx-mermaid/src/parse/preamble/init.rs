//! An `%%{init: {…}}%%` line, and its object read into pairs of a
//! dotted key and a value.

/// Collects the `%%{init: … }%%` that opens at line `i`, which can go
/// on over several lines. Answers what is inside it and the index of
/// the line after its closing `}%%`.
pub(super) fn collect_init(lines: &[&str], i: usize) -> Option<(String, usize)> {
    let mut joined = String::new();
    let mut j = i;
    while j < lines.len() {
        if !joined.is_empty() {
            joined.push('\n');
        }
        joined.push_str(lines[j]);
        j += 1;
        // The closing mark is on one line: the line just added is the
        // one to look at, not the whole text again.
        if lines[j - 1].contains("}%%") {
            return Some((init_inner(joined.trim())?.to_string(), j));
        }
    }
    None
}

fn init_inner(line: &str) -> Option<&str> {
    let inner = line.strip_prefix("%%{")?;
    let inner = inner.strip_suffix("%%").unwrap_or(inner);
    let inner = inner.strip_suffix("}").unwrap_or(inner);
    Some(inner)
}

/// The deepest nesting of objects that is read: a deeper one is left
/// out with what it holds.
const DEEPEST: usize = 16;

/// Reads the object of an `%%{init: {…}}%%` into pairs of a dotted key
/// and a value. The text is nearly JSON: single or double quotes, bare
/// keys and values, and nested objects, whose keys are joined with a
/// dot. The read starts at the first `{`, after the word `init:`.
pub(super) fn parse_init_object(inner: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = inner.chars().collect();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < chars.len() && chars[pos] != '{' {
        pos += 1;
    }
    parse_object(&chars, &mut pos, "", 0, &mut out);
    out
}

/// Reads the object that opens at `chars[*pos]`, a `{`, and adds its
/// values under `prefix`.
fn parse_object(
    chars: &[char],
    pos: &mut usize,
    prefix: &str,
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
            let nested = format!("{prefix}{key}.");
            parse_object(chars, pos, &nested, depth + 1, out);
        } else if let Some(value) = parse_token(chars, pos, false) {
            out.push((format!("{prefix}{key}"), value));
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
