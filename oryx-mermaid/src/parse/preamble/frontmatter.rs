//! The front matter of a source, between two `---` lines, read into the
//! title and the config.

use super::Meta;

/// Reads the front matter that opens the source, when it has one: its
/// `title` and the values under `config`. Answers the index of the
/// first line after it and after the blank lines that follow it, or 0
/// with no front matter.
pub(super) fn strip_frontmatter(lines: &[&str], meta: &mut Meta) -> usize {
    let first = lines.iter().position(|l| !l.trim().is_empty());
    let Some(start) = first else { return 0 };
    if lines[start].trim() != "---" {
        return 0;
    }
    let Some(end) = lines[start + 1..].iter().position(|l| l.trim() == "---") else {
        return 0;
    };
    let end = start + 1 + end;

    for (dotted, value) in flatten_yaml(&lines[start + 1..end]) {
        if dotted == "title" {
            meta.title = Some(value);
        } else if let Some(key) = dotted.strip_prefix("config.") {
            meta.config.insert(key.to_string(), value);
        }
    }

    let mut next = end + 1;
    while next < lines.len() && lines[next].trim().is_empty() {
        next += 1;
    }
    next
}

/// Reads a small part of YAML, maps of plain values nested by their
/// indent, into pairs of a dotted key and a value. A line is `key:
/// value` or `key:`, which opens a map. A config has no list and no
/// block of text. A value loses the quotes around it and keeps a colon
/// of its own, as an address has.
fn flatten_yaml(lines: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let (key, value) = match trimmed.split_once(':') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => continue,
        };
        if key.is_empty() {
            continue;
        }
        while stack.last().is_some_and(|(ind, _)| *ind >= indent) {
            stack.pop();
        }
        if value.is_empty() {
            stack.push((indent, key.to_string()));
        } else {
            let mut dotted = String::new();
            for (_, k) in &stack {
                dotted.push_str(k);
                dotted.push('.');
            }
            dotted.push_str(key);
            out.push((dotted, unquote_any(value).to_string()));
        }
    }
    out
}

/// The text without the pair of quotes around it, double or single.
fn unquote_any(s: &str) -> &str {
    let s = s.trim();
    let mut chars = s.chars();
    if let (Some(first), Some(last)) = (chars.next(), chars.next_back()) {
        if first == last && (first == '"' || first == '\'') {
            return &s[1..s.len() - 1];
        }
    }
    s
}
