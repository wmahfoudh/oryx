//! The splice ledger: every edit as a replacement over the baseline.
//!
//! Entering edit mode fixes the baseline, the text the file had at open
//! or last save. Every edit is one entry in an ordered splice list,
//! replace this baseline range with these bytes; adjacent entries merge
//! as typing proceeds. Saving walks the baseline emitting untouched
//! bytes verbatim and replacements where splices sit, so the covenant
//! holds by construction and a zero-splice save is the baseline itself.
//!
//! The ledger speaks the normalized source the page displays. Line
//! endings are bytes of the file, not of the source: the positions
//! where the load normalized CRLF away are recorded, untouched line
//! endings emit exactly as they were, and a newline typed into the
//! document adopts the file's dominant ending. A byte order mark is
//! the same kind of byte: on record, never in the text, written first.

use std::ops::Range;
use std::sync::Arc;

/// One replacement: `range` in baseline coordinates, `text` the bytes
/// now standing there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Splice {
    pub range: Range<usize>,
    pub text: String,
}

/// An edit as the ledger and the history replay it: the range of the
/// current text and its new text, the form the page takes, and for a
/// unit of several pieces (Replace All) those pieces, ordered and apart,
/// which the ledger takes as edits of their own so that the text between
/// them stays the baseline's. No pieces is a single edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay {
    pub range: Range<usize>,
    pub text: String,
    pub pieces: Vec<(Range<usize>, String)>,
}

impl Replay {
    /// A single edit: `range` of the current text replaced by `text`.
    pub fn single(range: Range<usize>, text: &str) -> Replay {
        Replay {
            range,
            text: text.to_string(),
            pieces: Vec::new(),
        }
    }
}

/// A rewrite of whole lines as pieces inside the lines, the form a line
/// command reaches the ledger in: for each line that changed, the part
/// between what its old and new forms share at the start and at the
/// end. No piece holds a line break, so each line keeps its ending. `at`
/// is where `old` stands in the current text. `None` when the rewrite
/// changes the number of lines, which no line command does.
pub fn line_pieces(old: &str, new: &str, at: usize) -> Option<Vec<(Range<usize>, String)>> {
    if old.matches('\n').count() != new.matches('\n').count() {
        return None;
    }
    let mut pieces = Vec::new();
    let mut start = at;
    for (was, now) in old.split('\n').zip(new.split('\n')) {
        if was != now {
            let head = shared_head(was, now);
            let tail = shared_tail(&was[head..], &now[head..]);
            pieces.push((
                start + head..start + was.len() - tail,
                now[head..now.len() - tail].to_string(),
            ));
        }
        start += was.len() + 1;
    }
    Some(pieces)
}

/// The bytes two texts share at their start, in whole characters.
fn shared_head(a: &str, b: &str) -> usize {
    a.chars()
        .zip(b.chars())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum()
}

/// The bytes two texts share at their end, in whole characters.
fn shared_tail(a: &str, b: &str) -> usize {
    a.chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum()
}

/// The baseline offset of a current offset that no splice covers, with
/// `shift` the length the splices before it added.
fn base_of(current: usize, shift: isize) -> usize {
    (current as isize - shift) as usize
}

/// Combines ordered, non-overlapping per-match edits into one region:
/// the covering range and its replacement text, built in one pass over
/// the source, the form the page and the history take. `None` for no
/// edits, or for edits out of order or overlapping, which a caller
/// treats as a refused burst.
pub fn combine(source: &str, edits: &[(Range<usize>, String)]) -> Option<(Range<usize>, String)> {
    let first = edits.first()?;
    let last = edits.last()?;
    let region = first.0.start..last.0.end;
    let mut text = String::with_capacity(region.len());
    let mut at = region.start;
    for (range, replacement) in edits {
        if range.start < at || range.end < range.start {
            return None;
        }
        text.push_str(&source[at..range.start]);
        text.push_str(replacement);
        at = range.end;
    }
    Some((region, text))
}

/// Where a baseline offset stands in the current text (`place_of`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    /// Outside every replaced range: the offset moved by the edits
    /// before it.
    Exact(usize),
    /// Inside a replaced range, whose current start this is.
    Replaced(usize),
}

pub struct Ledger {
    /// The normalized text fixed at edit entry; splice ranges index it.
    base: Arc<str>,
    /// Baseline-text offsets of the newlines the load stripped returns
    /// before, one entry per return: a Windows line break lists its
    /// newline once, a damaged CR CR LF twice.
    crlf: Vec<u32>,
    /// The file breaks its lines with CR alone: every newline of the
    /// text, untouched or new, is written as CR. Never set beside
    /// `crlf`, since such a file has no LF for a return to precede.
    cr: bool,
    /// The file opened with a UTF-8 byte order mark; the emission
    /// writes it back first. Never part of the text, so no offset
    /// counts it.
    bom: bool,
    /// Ordered by start, non-overlapping.
    splices: Vec<Splice>,
}

impl Ledger {
    pub fn new(base: Arc<str>, crlf: Vec<u32>) -> Ledger {
        Ledger {
            base,
            crlf,
            cr: false,
            bom: false,
            splices: Vec::new(),
        }
    }

    /// Marks the ledger's file as opened with a byte order mark.
    pub fn with_cr(mut self, cr: bool) -> Ledger {
        self.cr = cr;
        self
    }

    pub fn with_bom(mut self, bom: bool) -> Ledger {
        self.bom = bom;
        self
    }

    pub fn is_dirty(&self) -> bool {
        !self.splices.is_empty()
    }

    pub fn splice_count(&self) -> usize {
        self.splices.len()
    }

    /// The current-text span of each splice and the cumulative length
    /// delta standing before each; one extra delta entry closes the sum
    /// over all of them.
    fn spans(&self) -> (Vec<Range<usize>>, Vec<isize>) {
        let mut spans = Vec::with_capacity(self.splices.len());
        let mut deltas = Vec::with_capacity(self.splices.len() + 1);
        let mut delta = 0isize;
        for s in &self.splices {
            deltas.push(delta);
            let start = (s.range.start as isize + delta) as usize;
            spans.push(start..start + s.text.len());
            delta += s.text.len() as isize - s.range.len() as isize;
        }
        deltas.push(delta);
        (spans, deltas)
    }

    /// Newlines in the current text before `cur_pos`, counted over the
    /// pieces without materializing the text.
    fn newlines_before(&self, cur_pos: usize) -> usize {
        let mut count = 0;
        let mut cur = 0;
        let mut base = 0;
        let mut take = |bytes: &str, cur: &mut usize| {
            let keep = bytes.len().min(cur_pos.saturating_sub(*cur));
            // The byte of a line break is in no other character of
            // UTF-8. memchr counts it many bytes at a time, where
            // `str::matches` goes one match at a time, milliseconds
            // a key far down a big file.
            count += memchr::memchr_iter(b'\n', &bytes.as_bytes()[..keep]).count();
            *cur += bytes.len();
        };
        for s in &self.splices {
            take(&self.base[base..s.range.start], &mut cur);
            take(&s.text, &mut cur);
            base = s.range.end;
        }
        take(&self.base[base..], &mut cur);
        count
    }

    /// Replaces `range` of the current text with `text`: an insertion
    /// (empty range), a deletion (empty text), or both at once. Merges
    /// with the splices it touches; an edit undone back to the baseline
    /// leaves no entry. Returns the range of current-text line indices
    /// the edit dirtied, for the incremental relayout.
    pub fn edit(&mut self, range: Range<usize>, text: &str) -> Range<usize> {
        let start_line = self.newlines_before(range.start);
        let touched = start_line..start_line + text.matches('\n').count() + 1;
        self.splice(range, text);
        touched
    }

    /// Replaces several ranges of the current text at once, each an edit
    /// of its own: `pieces` ordered and apart, in current coordinates;
    /// `range` and `text` the same edit seen whole, which give the lines
    /// touched, as `edit` returns them. The bytes between the pieces stay
    /// the baseline's, so their line endings are written back as they
    /// were. A piece merges with the pieces and the splices it touches, as
    /// one edit at a time would, in one pass over both lists.
    pub fn edit_each(
        &mut self,
        range: Range<usize>,
        text: &str,
        pieces: &[(Range<usize>, String)],
    ) -> Range<usize> {
        if pieces.is_empty() {
            return self.edit(range, text);
        }
        debug_assert!(
            pieces.windows(2).all(|w| w[0].0.end <= w[1].0.start),
            "the pieces are ordered and apart"
        );
        debug_assert!(
            pieces[0].0.start == range.start && pieces[pieces.len() - 1].0.end == range.end,
            "the range covers the pieces"
        );
        let start_line = self.newlines_before(range.start);
        let touched = start_line..start_line + text.matches('\n').count() + 1;
        let (spans, deltas) = self.spans();
        let mut standing = std::mem::take(&mut self.splices).into_iter();
        let mut merged = Vec::with_capacity(spans.len() + pieces.len());
        let (mut k, mut p) = (0, 0);
        while p < pieces.len() {
            let first = pieces[p].0.start;
            // The splices ending before the piece stay as they are.
            while k < spans.len() && spans[k].end < first {
                merged.extend(standing.next());
                k += 1;
            }
            // The group: the piece, the splices and the pieces it touches,
            // and those touching them in turn, boundaries included.
            let (k0, p0) = (k, p);
            let mut end = pieces[p].0.end;
            p += 1;
            loop {
                if k < spans.len() && spans[k].start <= end {
                    end = end.max(spans[k].end);
                    k += 1;
                } else if p < pieces.len() && pieces[p].0.start <= end {
                    end = end.max(pieces[p].0.end);
                    p += 1;
                } else {
                    break;
                }
            }
            let start = if k > k0 {
                first.min(spans[k0].start)
            } else {
                first
            };
            // The group's current text, the splices' own and the
            // baseline between them, then the pieces applied to it.
            let mut current = String::new();
            let mut at = start;
            for (i, splice) in standing.by_ref().take(k - k0).enumerate() {
                let (span, shift) = (&spans[k0 + i], deltas[k0 + i]);
                current.push_str(&self.base[base_of(at, shift)..base_of(span.start, shift)]);
                current.push_str(&splice.text);
                at = span.end;
            }
            current.push_str(&self.base[base_of(at, deltas[k])..base_of(end, deltas[k])]);
            let mut new = String::with_capacity(current.len());
            let mut at = start;
            for (piece, replacement) in &pieces[p0..p] {
                new.push_str(&current[at - start..piece.start - start]);
                new.push_str(replacement);
                at = piece.end;
            }
            new.push_str(&current[at - start..]);
            let base = base_of(start, deltas[k0])..base_of(end, deltas[k]);
            // As in `splice`: a group back to the baseline is no edit.
            if new != self.base[base.clone()] {
                merged.push(Splice {
                    range: base,
                    text: new,
                });
            }
        }
        merged.extend(standing);
        debug_assert!(
            merged
                .windows(2)
                .all(|w| w[0].range.end <= w[1].range.start),
            "the splices stay ordered and do not overlap"
        );
        self.splices = merged;
        touched
    }

    /// Applies an edit of the history: its pieces when it has some, or
    /// its one range. Returns the lines touched, as `edit` does.
    pub fn replay(&mut self, step: &Replay) -> Range<usize> {
        self.edit_each(step.range.clone(), &step.text, &step.pieces)
    }

    /// The edit alone, without the line count: what a park's ledger
    /// records at each key, where only the places matter.
    pub fn splice(&mut self, range: Range<usize>, text: &str) {
        let (a, b) = (range.start, range.end);
        let (spans, deltas) = self.spans();
        // The splices the edit touches, boundaries inclusive so typing
        // at a replacement's edge extends it instead of siding with it.
        let i0 = spans.partition_point(|sp| sp.end < a);
        let j = spans.partition_point(|sp| sp.start <= b);
        let (new_start, prefix) = if i0 < j && a >= spans[i0].start {
            let cut = a - spans[i0].start;
            (self.splices[i0].range.start, &self.splices[i0].text[..cut])
        } else {
            ((a as isize - deltas[i0]) as usize, "")
        };
        let (new_end, suffix) = if i0 < j && b <= spans[j - 1].end {
            let cut = b - spans[j - 1].start;
            (
                self.splices[j - 1].range.end,
                &self.splices[j - 1].text[cut..],
            )
        } else {
            ((b as isize - deltas[j]) as usize, "")
        };
        let merged = Splice {
            range: new_start..new_end,
            text: format!("{prefix}{text}{suffix}"),
        };
        // A splice whose text is the baseline's own is no edit: undo
        // lands these, and keeping one would read dirty and emit its
        // newlines in the dominant ending instead of their own bytes.
        let keep = merged.text != self.base[merged.range.clone()];
        self.splices.splice(i0..j, keep.then_some(merged));
    }

    /// The current text: the baseline with every splice applied.
    pub fn current(&self) -> String {
        let mut out = String::with_capacity(self.base.len());
        let mut base = 0;
        for s in &self.splices {
            out.push_str(&self.base[base..s.range.start]);
            out.push_str(&s.text);
            base = s.range.end;
        }
        out.push_str(&self.base[base..]);
        out
    }

    /// Maps a baseline offset to current coordinates, so ranges
    /// recorded against the baseline stay resolvable after edits. The
    /// bias is left: an offset at an insertion point stays before the
    /// inserted text.
    pub fn to_current(&self, base_offset: usize) -> usize {
        let mut delta = 0isize;
        for s in &self.splices {
            let past =
                s.range.end < base_offset || (s.range.end == base_offset && !s.range.is_empty());
            if !past {
                break;
            }
            delta += s.text.len() as isize - s.range.len() as isize;
        }
        (base_offset as isize + delta) as usize
    }

    /// The current place of a baseline offset, for the outline of a
    /// parked page: an edit at or before it moves it, exactly. An edit
    /// around it replaced its region, whose current start is answered:
    /// what stood at the offset may be gone, or stand inside the new
    /// text, which the splices cannot tell once they merged. `to_current`
    /// keeps an offset before text inserted at it; here the inserted
    /// text goes before the place, since the place is a heading's and
    /// the text was typed above it.
    pub fn place_of(&self, base_offset: usize) -> Placed {
        let mut delta = 0isize;
        for s in &self.splices {
            if base_offset >= s.range.end {
                delta += s.text.len() as isize - s.range.len() as isize;
            } else if base_offset >= s.range.start {
                // At the start of a non-empty range too: what stood at the
                // offset was replaced, and may stand inside the new text.
                return Placed::Replaced((s.range.start as isize + delta) as usize);
            } else {
                break;
            }
        }
        Placed::Exact((base_offset as isize + delta) as usize)
    }

    /// The text the edits began from and its line ending record, for a
    /// discard: the file as last read or written.
    pub fn into_base(self) -> (Arc<str>, Vec<u32>) {
        (self.base, self.crlf)
    }

    /// Lines of the current text the splices touch, the save notice's
    /// figure: the union of each splice's line span, so splices sharing
    /// a line never count it twice.
    pub fn touched_lines(&self) -> usize {
        let mut count = 0;
        let mut last: Option<usize> = None;
        // The line breaks of the current text before the walk's place,
        // counted once over the pieces: a line command leaves a splice
        // per line, and a count from the start for each cost the square
        // of their number.
        let mut line = 0;
        let mut base = 0;
        for splice in &self.splices {
            line += self.base[base..splice.range.start].matches('\n').count();
            let start = line;
            line += splice.text.matches('\n').count();
            let end = line;
            base = splice.range.end;
            let from = match last {
                Some(l) if l >= start => l + 1,
                _ => start,
            };
            count += (end + 1).saturating_sub(from);
            last = Some(end.max(last.unwrap_or(0)));
        }
        count
    }

    /// Saves: the file bytes as `emit`, with the ledger re-fixed on the
    /// written state, so the current text becomes the baseline, the
    /// splices clear, and the new CRLF positions are exactly where the
    /// emission wrote them.
    pub fn commit(&mut self) -> Vec<u8> {
        let (out, crlf) = self.render();
        self.base = Arc::from(self.current());
        self.crlf = crlf;
        self.splices.clear();
        out
    }

    /// The file bytes the current text saves as: untouched baseline
    /// bytes verbatim, normalized line endings restored where they
    /// stood with every return they had, and every newline inside a
    /// replacement written in the file's usual ending.
    pub fn emit(&self) -> Vec<u8> {
        self.render().0
    }

    /// The emission and, beside it, the current-text offsets of every
    /// return written before a newline: the commit's new recording.
    fn render(&self) -> (Vec<u8>, Vec<u32>) {
        let newlines = self.base.matches('\n').count();
        // The usual ending is the one most line breaks had; a break
        // counts once whatever the run of returns before it.
        let with_returns = self
            .crlf
            .iter()
            .enumerate()
            .filter(|&(i, p)| i == 0 || self.crlf[i - 1] != *p)
            .count();
        let dominant_crlf = with_returns * 2 > newlines;
        let mut out = Vec::with_capacity(self.base.len() + self.crlf.len() + 3);
        if self.bom {
            out.extend_from_slice(b"\xEF\xBB\xBF");
        }
        let newline = if self.cr { b'\r' } else { b'\n' };
        let mut written = Vec::with_capacity(self.crlf.len());
        // The normalized position of the next byte, walked alongside
        // the emission so the positions record in current coordinates.
        let mut cur = 0;
        let mut crlf = self.crlf.iter().map(|&p| p as usize).peekable();
        let mut push_base =
            |range: Range<usize>, out: &mut Vec<u8>, written: &mut Vec<u32>, cur: &mut usize| {
                let mut at = range.start;
                while let Some(&p) = crlf.peek() {
                    if p >= range.end {
                        break;
                    }
                    if p >= at {
                        out.extend_from_slice(self.base[at..p].as_bytes());
                        // Every entry at this newline is one return
                        // before it.
                        while crlf.next_if_eq(&p).is_some() {
                            out.push(b'\r');
                            written.push((*cur + p - at) as u32);
                        }
                        out.push(newline);
                        *cur += p - at + 1;
                        at = p + 1;
                        continue;
                    }
                    crlf.next();
                }
                if self.cr {
                    // A CR file has no record: every one of its
                    // newlines is written as CR.
                    for byte in self.base[at..range.end].bytes() {
                        out.push(if byte == b'\n' { b'\r' } else { byte });
                    }
                } else {
                    out.extend_from_slice(self.base[at..range.end].as_bytes());
                }
                *cur += range.end - at;
            };
        let mut base = 0;
        for s in &self.splices {
            push_base(base..s.range.start, &mut out, &mut written, &mut cur);
            // Skip the replaced range's own normalized newlines.
            for line in s.text.split_inclusive('\n') {
                if let Some(head) = line.strip_suffix('\n') {
                    out.extend_from_slice(head.as_bytes());
                    cur += head.len();
                    if dominant_crlf {
                        out.extend_from_slice(b"\r\n");
                        written.push(cur as u32);
                    } else {
                        out.push(newline);
                    }
                    cur += 1;
                } else {
                    out.extend_from_slice(line.as_bytes());
                    cur += line.len();
                }
            }
            base = s.range.end;
        }
        push_base(base..self.base.len(), &mut out, &mut written, &mut cur);
        (out, written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger(base: &str) -> Ledger {
        Ledger::new(Arc::from(base), Vec::new())
    }

    /// Replace All in a file of mixed endings: each match is its own
    /// edit, so the line between the two matches keeps its own ending,
    /// and the save notice counts the lines with a match only.
    #[test]
    fn replace_all_keeps_the_endings_between_its_matches() {
        // `x1\r\nmid\nx2\r\n`, normalized with its two returns on record.
        let mut led = Ledger::new(Arc::from("x1\nmid\nx2\n"), vec![2, 9]);
        let pieces = vec![(0..1, "y".to_string()), (7..8, "y".to_string())];
        led.edit_each(0..8, "y1\nmid\ny", &pieces);
        assert_eq!(led.current(), "y1\nmid\ny2\n");
        assert_eq!(led.emit(), b"y1\r\nmid\ny2\r\n");
        assert_eq!(led.splice_count(), 2);
        assert_eq!(led.touched_lines(), 2);
    }

    /// A line command's rewrite as pieces inside the lines: a prefix, a
    /// mark taken off, a line wrapped in marks, a box flipped, characters of
    /// several bytes and a right-to-left line. No piece holds a line
    /// break, and an unchanged line has none; a rewrite that changes the
    /// number of lines has no line pieces.
    #[test]
    fn the_line_pieces_hold_the_changes_inside_the_lines() {
        let owned = |list: &[(Range<usize>, &str)]| -> Vec<(Range<usize>, String)> {
            list.iter()
                .map(|(range, text)| (range.clone(), text.to_string()))
                .collect()
        };
        assert_eq!(
            line_pieces("a\nb\nc", "- a\n- b\n- c", 10),
            Some(owned(&[(10..10, "- "), (12..12, "- "), (14..14, "- ")]))
        );
        assert_eq!(
            line_pieces("> a\n\n> b", "a\n\nb", 0),
            Some(owned(&[(0..2, ""), (5..7, "")]))
        );
        assert_eq!(
            line_pieces("x\ny", "/* x */\n/* y */", 0),
            Some(owned(&[(0..1, "/* x */"), (2..3, "/* y */")]))
        );
        assert_eq!(
            line_pieces("- [ ] a\n- [x] b", "- [x] a\n- [ ] b", 0),
            Some(owned(&[(3..4, "x"), (11..12, " ")]))
        );
        assert_eq!(
            line_pieces("été\nשלום", "  été\n- שלום", 0),
            Some(owned(&[(0..0, "  "), (6..6, "- ")]))
        );
        assert_eq!(line_pieces("a\nb", "a\nb\nc", 0), None);
    }

    /// The pieces merge with the splices they touch and with each other,
    /// as one edit at a time would, and a piece that brings the text back
    /// to the baseline leaves no entry.
    #[test]
    fn the_pieces_merge_as_single_edits_would() {
        let pieces = |list: &[(Range<usize>, &str)]| -> Vec<(Range<usize>, String)> {
            list.iter()
                .map(|(range, text)| (range.clone(), text.to_string()))
                .collect()
        };
        // Apart from a standing splice: four entries.
        let mut led = ledger("aa bb aa\ncc aa\n");
        led.edit(3..5, "BB");
        led.edit_each(
            0..14,
            "x BB x\ncc x",
            &pieces(&[(0..2, "x"), (6..8, "x"), (12..14, "x")]),
        );
        assert_eq!(led.current(), "x BB x\ncc x\n");
        assert_eq!(led.splice_count(), 4);
        // Touching a standing splice on both sides: one entry.
        let mut led = ledger("abc");
        led.edit(1..2, "X");
        led.edit_each(0..3, "1X3", &pieces(&[(0..1, "1"), (2..3, "3")]));
        assert_eq!(led.current(), "1X3");
        assert_eq!(led.splice_count(), 1);
        // Back to the baseline: no entry.
        let mut led = ledger("abc");
        led.edit(1..2, "X");
        led.edit_each(1..2, "b", &pieces(&[(1..2, "b")]));
        assert_eq!(led.current(), "abc");
        assert!(!led.is_dirty());
    }

    #[test]
    fn a_marked_file_emits_its_mark_first_and_keeps_it_through_a_save() {
        let mut led = Ledger::new(Arc::from("one\ntwo\n"), Vec::new()).with_bom(true);
        assert_eq!(led.emit(), b"\xEF\xBB\xBFone\ntwo\n");
        led.edit(0..0, "x");
        assert_eq!(
            led.emit(),
            b"\xEF\xBB\xBFxone\ntwo\n",
            "an edit on the first line keeps the mark ahead of it"
        );
        let saved = led.commit();
        assert_eq!(saved, b"\xEF\xBB\xBFxone\ntwo\n");
        assert_eq!(led.emit(), saved, "the mark survives the commit");
        assert_eq!(
            ledger("one\n").emit(),
            b"one\n",
            "no mark where none was read"
        );
    }

    #[test]
    fn the_mark_shifts_no_crlf_offset() {
        let mut led = Ledger::new(Arc::from("a\nb\n"), vec![1, 3]).with_bom(true);
        assert_eq!(led.emit(), b"\xEF\xBB\xBFa\r\nb\r\n");
        led.commit();
        assert_eq!(led.crlf, vec![1, 3], "offsets stay in text coordinates");
        assert_eq!(led.emit(), b"\xEF\xBB\xBFa\r\nb\r\n");
    }

    #[test]
    fn a_run_of_returns_writes_back_on_untouched_lines_and_one_on_new_ones() {
        let mut led = Ledger::new(Arc::from("a\nb\nc\n"), vec![1, 1, 3]);
        assert_eq!(led.emit(), b"a\r\r\nb\r\nc\n");
        // A line typed before c: its own break takes the file's usual
        // ending, one return; the lines around keep theirs.
        led.edit(4..4, "x\ny");
        assert_eq!(led.current(), "a\nb\nx\nyc\n");
        assert_eq!(led.emit(), b"a\r\r\nb\r\nx\r\nyc\n");
        led.commit();
        assert_eq!(
            led.crlf,
            vec![1, 1, 3, 5],
            "the record follows the saved text, the run kept"
        );
        assert_eq!(led.emit(), b"a\r\r\nb\r\nx\r\nyc\n");
    }

    #[test]
    fn the_usual_ending_counts_line_breaks_not_returns() {
        // Two damaged lines among five plain ones: LF stays the usual
        // ending, however many returns the two carry.
        let mut led = Ledger::new(Arc::from("a\nb\nc\nd\ne\nf\ng\n"), vec![1, 1, 3, 3]);
        led.edit(8..8, "x\n");
        assert_eq!(led.emit(), b"a\r\r\nb\r\r\nc\nd\nx\ne\nf\ng\n");
    }

    #[test]
    fn a_cr_file_writes_every_line_break_as_cr_the_new_ones_too() {
        let mut led = Ledger::new(Arc::from("a\nb\n"), Vec::new()).with_cr(true);
        assert_eq!(led.emit(), b"a\rb\r");
        led.edit(2..2, "x\ny");
        assert_eq!(led.current(), "a\nx\nyb\n");
        assert_eq!(led.emit(), b"a\rx\ryb\r");
        led.commit();
        assert_eq!(led.emit(), b"a\rx\ryb\r", "the mark survives the commit");
    }

    #[test]
    fn typing_in_sequence_merges_into_one_splice() {
        let mut led = ledger("abc");
        led.edit(1..1, "x");
        led.edit(2..2, "y");
        led.edit(3..3, "z");
        assert_eq!(led.current(), "axyzbc");
        assert_eq!(led.splice_count(), 1, "adjacent typing is one entry");
    }

    #[test]
    fn distant_edits_stay_separate_entries() {
        let mut led = ledger("alpha beta gamma");
        led.edit(0..0, "x");
        led.edit(12..12, "y");
        assert_eq!(led.current(), "xalpha beta ygamma");
        assert_eq!(led.splice_count(), 2);
    }

    #[test]
    fn a_deletion_bridging_two_splices_coalesces_them() {
        let mut led = ledger("aaa bbb ccc");
        led.edit(2..2, "x");
        led.edit(6..6, "y");
        assert_eq!(led.current(), "aaxa bybb ccc");
        led.edit(1..8, "");
        assert_eq!(led.current(), "ab ccc");
        assert_eq!(led.splice_count(), 1);
    }

    #[test]
    fn reconstruction_tracks_interleaved_edits() {
        let mut led = ledger("the quick brown fox\n");
        led.edit(4..9, "slow");
        assert_eq!(led.current(), "the slow brown fox\n");
        led.edit(9..15, "");
        assert_eq!(led.current(), "the slow fox\n");
        led.edit(12..12, " jumps");
        assert_eq!(led.current(), "the slow fox jumps\n");
    }

    #[test]
    fn an_edit_undone_back_to_the_baseline_leaves_no_entry() {
        let mut led = ledger("abc");
        led.edit(1..1, "x");
        assert!(led.is_dirty());
        led.edit(1..2, "");
        assert_eq!(led.current(), "abc");
        assert!(!led.is_dirty(), "a vanished edit leaves a clean ledger");
        assert_eq!(led.splice_count(), 0);
    }

    #[test]
    fn a_replacement_restored_to_the_baseline_leaves_no_entry() {
        // Undo applies inverses as ordinary edits, so a replacement
        // undone lands a splice whose text is the baseline's own; it
        // must vanish, or the file reads dirty and emit rewrites its
        // newlines in the dominant ending.
        let mut led = Ledger::new(Arc::from("alpha\nbeta\ngamma\n"), vec![5]);
        led.edit(3..8, "XX");
        assert_eq!(led.current(), "alpXXta\ngamma\n");
        led.edit(3..5, "ha\nbe");
        assert_eq!(led.current(), "alpha\nbeta\ngamma\n");
        assert!(!led.is_dirty(), "the restored text is the baseline");
        assert_eq!(
            led.emit(),
            b"alpha\r\nbeta\ngamma\n",
            "the restored newline emits as the byte it was"
        );
    }

    #[test]
    fn baseline_offsets_resolve_through_the_deltas() {
        let mut led = ledger("aaa bbb ccc");
        led.edit(4..4, "xx");
        assert_eq!(led.to_current(0), 0, "before the splice nothing moves");
        assert_eq!(
            led.to_current(4),
            4,
            "at the splice start nothing moved yet"
        );
        assert_eq!(led.to_current(7), 9, "past the splice the delta applies");
        led.edit(10..11, "");
        assert_eq!(led.to_current(9), 10, "a deletion pulls later offsets back");
        assert_eq!(led.to_current(11), 12);
    }

    #[test]
    fn a_zero_splice_save_is_the_original_bytes() {
        let led = Ledger::new(Arc::from("alpha\nbeta\ngamma\n"), vec![5, 16]);
        assert_eq!(
            led.emit(),
            b"alpha\r\nbeta\ngamma\r\n",
            "normalized endings return exactly where they stood"
        );
    }

    #[test]
    fn an_edit_keeps_every_untouched_line_ending() {
        let mut led = Ledger::new(Arc::from("alpha\nbeta\ngamma\n"), vec![5, 16]);
        led.edit(6..10, "BETA");
        assert_eq!(
            led.emit(),
            b"alpha\r\nBETA\ngamma\r\n",
            "only the touched line's bytes change"
        );
    }

    #[test]
    fn a_new_line_adopts_the_dominant_ending() {
        // Two of three endings are CRLF, so the file is a CRLF file.
        let mut led = Ledger::new(Arc::from("alpha\nbeta\ngamma\n"), vec![5, 10]);
        led.edit(8..8, "\n");
        assert_eq!(
            led.emit(),
            b"alpha\r\nbe\r\nta\r\ngamma\n",
            "the typed newline is CRLF, the untouched LF stays LF"
        );
        // One of three is CRLF, so the file is an LF file.
        let mut led = Ledger::new(Arc::from("alpha\nbeta\ngamma\n"), vec![5]);
        led.edit(8..8, "\n");
        assert_eq!(
            led.emit(),
            b"alpha\r\nbe\nta\ngamma\n",
            "the typed newline is LF, the untouched CRLF stays CRLF"
        );
    }

    #[test]
    fn touched_lines_counts_the_save_notice_figure() {
        let mut led = ledger("aaa\nbbb\nccc\nddd\n");
        assert_eq!(led.touched_lines(), 0, "a clean ledger touches nothing");
        led.edit(1..1, "x");
        assert_eq!(led.touched_lines(), 1);
        led.edit(9..9, "y");
        assert_eq!(led.touched_lines(), 2, "distant edits count their lines");
        led.edit(5..5, "one\ntwo");
        assert_eq!(
            led.touched_lines(),
            4,
            "a splice spans its start line through its last"
        );
    }

    #[test]
    fn commit_rebases_the_ledger_on_the_written_bytes() {
        // A CRLF-dominant file: the untouched ending stays LF, typed
        // newlines adopt CRLF.
        let mut led = Ledger::new(Arc::from("alpha\nbeta\ngamma\n"), vec![5, 10]);
        led.edit(6..10, "BETA");
        led.edit(8..8, "\n");
        let bytes = led.commit();
        assert_eq!(bytes, led.emit(), "commit writes what emit describes");
        assert_eq!(bytes, b"alpha\r\nBE\r\nTA\r\ngamma\n");
        assert!(!led.is_dirty(), "the written state is the baseline");
        assert_eq!(led.current(), "alpha\nBE\nTA\ngamma\n");
        // The re-fixed baseline: untouched endings emit as written,
        // and a new edit's newline still adopts the dominant ending.
        led.edit(3..3, "\n");
        assert_eq!(
            led.emit(),
            b"alp\r\nha\r\nBE\r\nTA\r\ngamma\n",
            "the committed endings are the new baseline's own"
        );
    }

    #[test]
    fn a_clean_commit_is_the_original_bytes() {
        let mut led = Ledger::new(Arc::from("alpha\nbeta\n"), vec![5]);
        assert_eq!(led.commit(), b"alpha\r\nbeta\n");
        assert_eq!(
            led.commit(),
            b"alpha\r\nbeta\n",
            "committing twice is stable"
        );
    }

    #[test]
    fn combine_builds_one_region_over_ordered_edits() {
        let source = "one two three two one";
        let edits = vec![(4..7, "TWO".to_string()), (14..17, "2".to_string())];
        let (region, text) = combine(source, &edits).expect("ordered edits");
        assert_eq!(region, 4..17);
        assert_eq!(text, "TWO three 2");
        let mut whole = source.to_string();
        whole.replace_range(region, &text);
        assert_eq!(whole, "one TWO three 2 one");
    }

    #[test]
    fn combine_takes_one_edit_as_it_is() {
        let (region, text) = combine("abc", &[(1..2, "B".to_string())]).expect("one edit");
        assert_eq!(region, 1..2);
        assert_eq!(text, "B");
    }

    #[test]
    fn combine_refuses_empty_and_disordered_edits() {
        assert!(combine("abc", &[]).is_none());
        let disordered = vec![(2..3, String::new()), (0..1, String::new())];
        assert!(combine("abc", &disordered).is_none());
        let overlapping = vec![(0..2, String::new()), (1..3, String::new())];
        assert!(combine("abc", &overlapping).is_none());
    }

    #[test]
    fn the_touched_line_range_follows_the_edit() {
        let mut led = ledger("aaa\nbbb\nccc\n");
        assert_eq!(
            led.edit(5..5, "x"),
            1..2,
            "a mid-line insertion dirties its line"
        );
        assert_eq!(
            led.edit(6..6, "\n"),
            1..3,
            "a split dirties both resulting lines"
        );
        let mut led = ledger("aaa\nbbb\nccc\n");
        assert_eq!(led.edit(3..4, ""), 0..1, "a join dirties the joined line");
    }

    /// The lines before an offset, counted over the pieces, are the
    /// line breaks of the current text before it: at each offset of a
    /// text whose splices add a line break, remove one and stand
    /// beside characters of several bytes.
    #[test]
    fn the_lines_before_an_offset_are_the_line_breaks_of_the_text_before_it() {
        let mut led = ledger("a\u{e9}\nbbb\n\nccc\nd\u{20ac}d\n\n");
        let at = led.current().find("bbb").expect("the second line");
        led.splice(at..at, "x\ny");
        let at = led.current().find("\n\nccc").expect("the empty line");
        led.splice(at..at + 1, "");
        let at = led.current().find('\u{20ac}').expect("the euro sign");
        led.splice(at..at + 3, "\u{20ac}\n\u{20ac}");
        let text = led.current();
        assert_eq!(text, "a\u{e9}\nx\nybbb\nccc\nd\u{20ac}\n\u{20ac}d\n\n");
        assert_eq!(led.splice_count(), 3, "three splices stand");
        for at in (0..=text.len()).filter(|&at| text.is_char_boundary(at)) {
            assert_eq!(
                led.newlines_before(at),
                text[..at].matches('\n').count(),
                "at byte {at}"
            );
        }
        let at = text.find("ccc").expect("the fourth line") + 1;
        assert_eq!(led.edit(at..at, "z"), 3..4, "a letter in the fourth line");
    }

    /// The ledger a park keeps over its page's text, the heading of the
    /// hunt's claim 1: the line above it deleted, then the heading
    /// clicked. An edit at or before the heading moves it, an edit
    /// around it puts it at the edit's start, and a deletion undone
    /// leaves no splice and places it exactly.
    #[test]
    fn a_park_ledger_places_a_heading_after_the_edits_since_the_park() {
        let page = "# One\n\nSome text here.\n\n## End\n";
        let heading = 27;
        assert_eq!(&page[heading..heading + 3], "End");
        let mut led = ledger(page);
        led.splice(7..23, "");
        assert_eq!(
            led.place_of(heading),
            Placed::Exact(11),
            "the line above deleted"
        );
        assert_eq!(&led.current()[11..14], "End");
        led.splice(0..0, "## Zero\n\n");
        assert_eq!(
            led.place_of(heading),
            Placed::Exact(20),
            "text inserted above"
        );
        led.splice(23..24, "");
        assert_eq!(led.place_of(heading), Placed::Exact(20), "an edit after it");
        let mut led = ledger(page);
        led.splice(20..30, "x");
        assert_eq!(
            led.place_of(heading),
            Placed::Replaced(20),
            "inside a replaced range: its start, and no more is known"
        );
        let mut led = ledger(page);
        led.splice(27..30, "Fin");
        assert_eq!(
            led.place_of(heading),
            Placed::Replaced(27),
            "the heading's own text replaced: not known to stand"
        );
        let mut led = ledger(page);
        led.splice(27..27, "x");
        assert_eq!(
            led.place_of(heading),
            Placed::Exact(28),
            "typed at the heading: it moves"
        );
        let mut led = ledger(page);
        led.splice(7..23, "");
        led.splice(7..7, "Some text here.\n");
        assert_eq!(
            led.place_of(heading),
            Placed::Exact(heading),
            "a deletion undone"
        );
        assert!(!led.is_dirty(), "the undone edit leaves no splice");
        // The region deleted with text typed into it first, then the
        // deletion undone: one splice stands, the heading inside it.
        let mut led = ledger(page);
        led.splice(0..0, " ");
        led.splice(1..31, "");
        led.splice(1..1, &page[1..31].replace("One", "One "));
        assert_eq!(led.place_of(heading), Placed::Replaced(0));
    }

    /// Discard goes back to the text the edits began from, with the
    /// line ending record of that text: the file's at the open, the
    /// saved one after a save.
    #[test]
    fn into_base_gives_the_text_and_the_record_the_edits_began_from() {
        let mut led = Ledger::new(Arc::from("ab\ncd\n"), vec![2, 5]);
        led.edit(0..0, "x");
        led.edit(4..5, "");
        let (base, crlf) = led.into_base();
        assert_eq!(&*base, "ab\ncd\n");
        assert_eq!(crlf, vec![2, 5]);
        let mut led = Ledger::new(Arc::from("ab\ncd\n"), vec![2, 5]);
        led.edit(0..0, "x\n");
        led.commit();
        led.edit(0..1, "");
        let (base, crlf) = led.into_base();
        assert_eq!(&*base, "x\nab\ncd\n", "after a save, the saved text");
        assert_eq!(crlf, vec![1, 4, 7], "with the record the save wrote");
    }

    #[test]
    fn the_touched_lines_of_many_splices_cost_their_count() {
        let old = "let v = 1;\n".repeat(20_000);
        let new = "// let v = 1;\n".repeat(20_000);
        let mut led = ledger(&old);
        let pieces = line_pieces(&old, &new, 0).expect("the same line count");
        assert_eq!(pieces.len(), 20_000);
        let (range, joined) = combine(&old, &pieces).expect("some pieces");
        led.edit_each(range, &joined, &pieces);
        let slow: usize = {
            // The count as it was, a walk from the start per splice.
            let (spans, _) = led.spans();
            let mut count = 0;
            let mut last: Option<usize> = None;
            for (splice, span) in led.splices.iter().zip(spans).take(200) {
                let start = led.newlines_before(span.start);
                let end = start + splice.text.matches('\n').count();
                let from = match last {
                    Some(l) if l >= start => l + 1,
                    _ => start,
                };
                count += (end + 1).saturating_sub(from);
                last = Some(end.max(last.unwrap_or(0)));
            }
            count
        };
        assert_eq!(slow, 200, "the first 200 splices, counted the old way");
        let start = std::time::Instant::now();
        assert_eq!(led.touched_lines(), 20_000);
        let took = start.elapsed();
        println!("the touched lines of 20,000 splices: {took:?}");
        assert!(took < std::time::Duration::from_secs(1), "{took:?}");
    }
}
