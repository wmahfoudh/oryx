//! The object of an `%%{init: {…}}%%` directive, read into pairs of a
//! dotted key and a value.

use super::KEY_MOST;

/// Reads the first object of `text` into pairs of a dotted key and a
/// value. The object is nearly JSON: its quotes are single or double,
/// and a key or a value can have none. The keys of an object in another
/// are joined with a dot.
///
/// A dotted key of more than `KEY_MOST` bytes is left out with what is
/// under it, so a long key is not copied for each value under it.
pub(super) fn parse_init_object(text: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let Some((_, mut rest)) = text.split_once('{') else {
        return pairs;
    };
    // The dotted key that leads to the open object, its last dot
    // included, and those of the objects around it. None is a key that
    // is too long. The objects are in a list and not in calls of this
    // function, since a source can open a hundred thousand.
    let mut path = Some(String::new());
    let mut around: Vec<Option<String>> = Vec::new();
    loop {
        rest = rest.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
        let key = match rest.strip_prefix('}') {
            Some(after) => {
                rest = after;
                None
            }
            None => take_key(&mut rest),
        };
        // An object ends at its `}`, at the end of the text, and at an
        // entry that is no `key:`.
        let Some(key) = key else {
            match around.pop() {
                Some(outer) => path = outer,
                None => return pairs,
            }
            continue;
        };
        let dotted = path
            .as_ref()
            .filter(|path| path.len() + key.len() <= KEY_MOST)
            .map(|path| format!("{path}{key}"));
        rest = rest.trim_start();
        if let Some(inside) = rest.strip_prefix('{') {
            rest = inside;
            around.push(path);
            path = dotted.map(|key| key + ".");
        } else if let Some(value) = take_text(&mut rest, |c| matches!(c, ',' | '}')) {
            pairs.extend(dotted.map(|key| (key, value.to_string())));
        }
    }
}

/// Takes a key and the `:` after it off the start of `rest`.
fn take_key<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let key = take_text(rest, |c| matches!(c, ':' | ',' | '}') || c.is_whitespace())?;
    *rest = rest.trim_start().strip_prefix(':')?;
    Some(key)
}

/// Takes a text off the start of `rest`: what is between two quotes, or
/// what comes before a character that `ends` a text with no quotes. None
/// when a text with no quotes is empty.
fn take_text<'a>(rest: &mut &'a str, ends: fn(char) -> bool) -> Option<&'a str> {
    if let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        let inside = &rest[1..];
        let (text, after) = inside.split_once(quote).unwrap_or((inside, ""));
        *rest = after;
        return Some(text);
    }
    let (text, after) = rest.split_at(rest.find(ends).unwrap_or(rest.len()));
    *rest = after;
    Some(text.trim_end()).filter(|text| !text.is_empty())
}
