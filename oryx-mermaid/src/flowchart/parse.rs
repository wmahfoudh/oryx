//! The parser of a flowchart.
//!
//! The grammar is Mermaid's:
//!
//! ```text
//! flowchart [direction]
//! statement
//! ...
//! ```
//!
//! A statement ends at the end of its line or at a `;`. It is a chain of
//! boxes and lines (`a[Text] --> b & c`), a group (`subgraph` to `end`),
//! or one of `direction`, `style`, `classDef`, `class`, `linkStyle`,
//! `click`, `accTitle` and `accDescr`.
//!
//! What Mermaid refuses is a fault here too, but for a few sources that
//! read one way only: a label between quotes with nothing in it, a color
//! with its `;` (`style a fill:#fff;`), `rgb()` in a style.

use std::collections::HashMap;

use super::model::{Curve, Draft, DraftBox, DraftGroup, DraftLine};
use super::scan::{uncomment, Link, Opening, Scan};
use crate::ends::Head;
use crate::error::{Error, Limit};
use crate::graph::Dir;
use crate::limits::Limits;
use crate::shapes::Shape;
use crate::style::Style;

/// The longest line, in ranks.
const LONGEST: usize = 10;

pub(crate) fn read(input: &str, limits: &Limits) -> Result<Draft, Error> {
    let (text, lines) = uncomment(input);
    let mut parser = Parser {
        scan: Scan::new(&text, lines),
        limits,
        draft: Draft::default(),
        boxes: HashMap::new(),
        named: HashMap::new(),
        groups: HashMap::new(),
        classes: HashMap::new(),
        members: HashMap::new(),
        open: Vec::new(),
        closed: 0,
    };
    parser.header()?;
    while parser.statement()? {}
    if let Some(open) = parser.open.last() {
        return Err(Error::unclosed(
            open.line,
            "the group is not closed: 'end' is missing",
        ));
    }
    Ok(parser.draft)
}

/// A line as it is written between two boxes: its name, its marks and its
/// words.
struct Written {
    name: Option<String>,
    link: Link,
    label: Option<String>,
}

/// A group that is open, with what it has so far.
struct Open {
    line: usize,
    /// Its name, unless its title has blanks and is no name.
    name: Option<String>,
    title: String,
    members: Vec<String>,
    dir: Option<Dir>,
}

struct Parser<'a> {
    scan: Scan<'a>,
    limits: &'a Limits,
    draft: Draft,
    /// The places in the draft of the boxes, of the lines that have a
    /// name, of the groups and of the classes.
    boxes: HashMap<String, usize>,
    named: HashMap<String, usize>,
    groups: HashMap<String, usize>,
    classes: HashMap<String, usize>,
    /// The names that a group has, each with the place of the group.
    members: HashMap<String, usize>,
    open: Vec<Open>,
    /// How many groups are closed: the number of one with no name.
    closed: usize,
}

impl Parser<'_> {
    fn header(&mut self) -> Result<(), Error> {
        let scan = &mut self.scan;
        scan.spaces();
        if scan.rest().is_empty() {
            return Err(Error::Empty);
        }
        let words = ["flowchart-elk", "flowchart", "graph"];
        let Some(word) = words.into_iter().find(|word| scan.at_word(word)) else {
            let message = "a flowchart starts with 'flowchart' or 'graph'";
            return Err(Error::header(scan.line(), message));
        };
        scan.mark(word);
        scan.blanks();
        if scan.mark("\n") {
            return Ok(());
        }
        let line = scan.line();
        let found = scan.rest_of_line();
        self.draft.dir = self.direction().ok_or_else(|| {
            let word = found.split([' ', ';']).next().unwrap_or("");
            let message = format!("a direction is TB, TD, BT, LR or RL, not '{word}'");
            Error::header(line, message)
        })?;
        self.end_of_statement()
    }

    /// The direction at the cursor: one of the words, or an arrow.
    fn direction(&mut self) -> Option<Dir> {
        let words = [
            ("TB", Dir::TB),
            ("TD", Dir::TB),
            ("BT", Dir::BT),
            ("LR", Dir::LR),
            ("RL", Dir::RL),
            ("v", Dir::TB),
        ];
        for (word, dir) in words {
            if self.scan.at_word(word) {
                self.scan.mark(word);
                return Some(dir);
            }
        }
        let arrows = [(">", Dir::LR), ("<", Dir::RL), ("^", Dir::BT)];
        let found = arrows.into_iter().find(|(mark, _)| self.scan.mark(mark));
        found.map(|(_, dir)| dir)
    }

    /// Passes over the end of a statement.
    fn end_of_statement(&mut self) -> Result<(), Error> {
        self.scan.blanks();
        if self.scan.rest().is_empty() || self.scan.mark("\n") || self.scan.mark(";") {
            return Ok(());
        }
        let found = self.scan.rest_of_line();
        Err(Error::unknown(
            self.scan.line(),
            format!("each statement goes on its own line: unexpected '{found}'"),
        ))
    }

    /// Reads a statement. Answers false at the end of the source.
    fn statement(&mut self) -> Result<bool, Error> {
        while self.scan.spaces() || self.scan.mark(";") {}
        if self.scan.rest().is_empty() {
            return Ok(false);
        }
        if self.scan.at_word("end") {
            self.close()?;
            return Ok(true);
        }
        if self.scan.at_word("subgraph") {
            self.group()?;
            return Ok(true);
        }
        let line = self.scan.line();
        match self.scan.keyword() {
            Some("style") => self.style()?,
            Some("linkStyle") => self.line_style(line)?,
            Some("classDef") => self.class_def()?,
            Some("class") => self.class()?,
            Some("click") => self.click()?,
            _ if self.description(line)? || self.own_direction() => {}
            _ if self.block() => {
                let message = "a diagram inside a box is not drawn";
                return Err(Error::unknown(line, message));
            }
            _ => self.chain()?,
        }
        self.end_of_statement()?;
        Ok(true)
    }

    // The boxes and the lines.

    /// Reads boxes joined by lines: `a & b --> c --> d`.
    fn chain(&mut self) -> Result<(), Error> {
        let mut from = self.nodes()?;
        while let Some(line) = self.link()? {
            let to = self.nodes()?;
            self.join(&from, &to, line)?;
            from = to;
        }
        Ok(())
    }

    /// Reads the boxes on one side of a line, `a & b`, each with what is
    /// written on it. Answers their places in the draft.
    fn nodes(&mut self) -> Result<Vec<usize>, Error> {
        let mut places = Vec::new();
        loop {
            let (name, place) = self.node()?;
            places.extend(place);
            let mut after = self.scan.at();
            self.scan.blanks();
            while self.scan.mark("@{") {
                self.data(&name)?;
                after = self.scan.at();
                self.scan.blanks();
            }
            let apart = self.scan.at() > after;
            if !(apart && self.scan.mark("&")) {
                self.scan.go_to(after);
                return Ok(places);
            }
            if !self.scan.blanks() {
                let message = "'&' between two boxes has a blank on each side";
                return Err(Error::malformed(self.scan.line(), message));
            }
        }
    }

    /// Reads a box: its name, its label between the marks of its shape,
    /// and its class. The name of a line, before `@{`, is no box.
    fn node(&mut self) -> Result<(String, Option<usize>), Error> {
        let name = self.name("a box")?;
        let place = if self.named.contains_key(&name) && !self.boxes.contains_key(&name) {
            None
        } else {
            Some(self.place_of(&name)?)
        };
        if let Some(group) = self.open.last_mut() {
            group.members.push(name.clone());
        }
        let shaped = self.shape()?;
        if let (Some(place), Some((shape, label))) = (place, shaped) {
            let node = &mut self.draft.boxes[place];
            node.shape = Some(shape);
            node.label = Some(label.trim().to_string());
        }
        if self.scan.mark(":::") {
            let class = self.name("a class")?;
            let class = self.class_of(&class);
            if let Some(place) = place {
                self.draft.boxes[place].classes.push(class);
            }
        }
        Ok((name, place))
    }

    /// The name at the cursor. `of` says what it names, for the message.
    fn name(&mut self, of: &str) -> Result<String, Error> {
        if let Some(name) = self.scan.name() {
            return Ok(name.to_string());
        }
        let line = self.scan.line();
        if let Some(word) = self.scan.keyword() {
            let message = format!("'{word}' is a word of the language, not the name of {of}");
            return Err(Error::malformed(line, message));
        }
        let found = self.scan.rest_of_line();
        Err(if found.is_empty() {
            Error::malformed(line, format!("the name of {of} is missing"))
        } else {
            Error::malformed(line, format!("expected the name of {of}, found '{found}'"))
        })
    }

    /// The place of a box in the draft. A new name is a new box.
    fn place_of(&mut self, name: &str) -> Result<usize, Error> {
        if let Some(place) = self.boxes.get(name) {
            return Ok(*place);
        }
        let place = self.draft.boxes.len();
        if place >= self.limits.nodes {
            return Err(Error::Limit(Limit::Nodes {
                name: "boxes",
                count: place + 1,
                most: self.limits.nodes,
            }));
        }
        self.draft.boxes.push(DraftBox {
            name: name.to_string(),
            ..DraftBox::default()
        });
        self.boxes.insert(name.to_string(), place);
        Ok(place)
    }

    /// The place of a class in the draft. A box can have a class that is
    /// defined after it, or nowhere.
    fn class_of(&mut self, name: &str) -> usize {
        if let Some(place) = self.classes.get(name) {
            return *place;
        }
        let place = self.draft.classes.len();
        self.draft
            .classes
            .push((name.to_string(), Style::default()));
        self.classes.insert(name.to_string(), place);
        place
    }

    /// Reads the marks of a shape with the label between them.
    fn shape(&mut self) -> Result<Option<(Shape, String)>, Error> {
        let line = self.scan.line();
        // A mark that starts with another one is before it.
        const SHAPES: [(&str, &str, Shape); 12] = [
            ("(((", ")))", Shape::DoubleCircle),
            ("((", "))", Shape::Circle),
            ("([", "])", Shape::Stadium),
            ("(-", "-)", Shape::Ellipse),
            ("(", ")", Shape::Rounded),
            ("[[", "]]", Shape::Subroutine),
            ("[(", ")]", Shape::Cylinder),
            ("[|", "]", Shape::Rect),
            ("{{", "}}", Shape::Hexagon),
            ("{", "}", Shape::Diamond),
            (">", "]", Shape::Odd),
            ("[", "]", Shape::Rect),
        ];
        let slants = [
            ("[/", Shape::LeanRight, Shape::Trapezoid),
            ("[\\", Shape::InvTrapezoid, Shape::LeanLeft),
        ];
        for (open, slash, backslash) in slants {
            if self.scan.mark(open) {
                let (label, close) = self.scan.label(line, &["/]", "\\]"], true)?;
                let shape = if close == "/]" { slash } else { backslash };
                return Ok(Some((shape, label)));
            }
        }
        for (open, close, shape) in SHAPES {
            if self.scan.mark(open) {
                if open == "[|" {
                    self.field(line)?;
                }
                let bar = shape == Shape::Ellipse;
                let (label, _) = self.scan.label(line, &[close], bar)?;
                return Ok(Some((shape, label)));
            }
        }
        Ok(None)
    }

    /// Passes over the field of `[|field:value|label]`, which nothing
    /// draws.
    fn field(&mut self, line: usize) -> Result<(), Error> {
        let (field, _) = self.scan.label(line, &["|"], false)?;
        if field.contains(':') {
            return Ok(());
        }
        let message = "a field is written [|field:value|label]";
        Err(Error::malformed(line, message))
    }

    /// Reads a line with its name and its words, when one is there.
    fn link(&mut self) -> Result<Option<Written>, Error> {
        let before = self.scan.at();
        self.scan.blanks();
        let name = self.scan.line_name().map(str::to_string);
        if name.is_none() {
            self.scan.go_to(before);
        }
        let opened = self.scan.line();
        match self.scan.link() {
            None if name.is_some() => {
                let message = "a line such as --> is missing after its name";
                Err(Error::malformed(opened, message))
            }
            None => Ok(None),
            Some(Opening::Whole(mut link)) => {
                // `<-->` has two heads, and `<---` has none.
                if link.start != link.end {
                    link.start = Head::None;
                }
                let mut label = None;
                if self.scan.mark("|") {
                    let line = self.scan.line();
                    label = Some(self.scan.label(line, &["|"], false)?.0);
                    self.scan.blanks();
                }
                Ok(Some(Written { name, link, label }))
            }
            Some(Opening::Words(stroke, start)) => {
                let (words, mut link) = self.scan.words(stroke)?;
                if start != Head::None {
                    link.start = start;
                }
                let label = Some(words);
                Ok(Some(Written { name, link, label }))
            }
        }
    }

    /// Joins each box of `from` to each box of `to`.
    fn join(&mut self, from: &[usize], to: &[usize], line: Written) -> Result<(), Error> {
        let Written { name, link, label } = line;
        // Counted before they are made: `a & b & ... --> c & d & ...` can
        // ask for millions of lines.
        let new = from.len().saturating_mul(to.len());
        let count = self.draft.lines.len().saturating_add(new);
        if count > self.limits.lines {
            let most = self.limits.lines;
            return Err(Error::Limit(Limit::Lines { count, most }));
        }
        let label = label.map(|label| label.trim().to_string());
        let words = label.filter(|label| !label.is_empty()).map(|label| {
            self.draft.words.push(label);
            self.draft.words.len() - 1
        });
        let mut name = name.filter(|name| !self.named.contains_key(name));
        for (row, &from_box) in from.iter().enumerate() {
            for (column, &to_box) in to.iter().enumerate() {
                // The name is the one of the line between the two boxes
                // it is written between.
                let own = row + 1 == from.len() && column == 0;
                let name = if own { name.take() } else { None };
                let place = self.draft.lines.len();
                if let Some(name) = &name {
                    self.named.insert(name.clone(), place);
                }
                self.draft.lines.push(DraftLine {
                    name,
                    from: from_box,
                    to: to_box,
                    stroke: link.stroke,
                    heads: (link.start, link.end),
                    length: link.length.min(LONGEST),
                    words,
                    classes: Vec::new(),
                    style: Style::default(),
                    curve: self.draft.default_curve,
                    moves: false,
                });
            }
        }
        Ok(())
    }

    /// Reads what is between `@{` and `}`, and gives it to the box or to
    /// the line of that name.
    fn data(&mut self, name: &str) -> Result<(), Error> {
        let line = self.scan.line();
        let rest = self.scan.rest();
        let mut quoted = false;
        let end = rest.find(|c| {
            quoted ^= c == '"';
            c == '}' && !quoted
        });
        let Some(end) = end else {
            let message = "'@{' is not closed: '}' is missing";
            return Err(Error::unclosed(line, message));
        };
        self.scan.go_to(self.scan.at() + end + 1);
        let data = pairs(&rest[..end]);
        let value = |key: &str| {
            let found = data.iter().rev().find(|(known, _)| known == key);
            found.map(|(_, value)| value.as_str())
        };
        // A group is drawn open, and has its title from its statement.
        if self.groups.contains_key(name) {
            return Ok(());
        }
        if let Some(place) = self.named.get(name) {
            let own = &mut self.draft.lines[*place];
            own.curve = value("curve").and_then(Curve::named).or(own.curve);
            match value("animate") {
                Some("true") => own.moves = true,
                Some("false") => own.moves = false,
                _ => {}
            }
            own.moves |= matches!(value("animation"), Some("fast" | "slow"));
            return Ok(());
        }
        let Some(place) = self.boxes.get(name) else {
            return Ok(());
        };
        let node = &mut self.draft.boxes[*place];
        if let Some(shape) = value("shape").filter(|shape| !shape.is_empty()) {
            node.shape = Some(Shape::named(shape).ok_or_else(|| {
                let message = format!("no shape has the name '{shape}'");
                Error::malformed(line, message)
            })?);
        }
        let label = value("label").map(str::trim);
        if let Some(label) = label.filter(|label| !label.is_empty()) {
            node.label = Some(label.to_string());
        } else if node.label.is_none() && (value("icon").is_some() || value("img").is_some()) {
            // A picture with no label does not show its name.
            node.label = Some(String::new());
        }
        Ok(())
    }

    // The groups.

    fn group(&mut self) -> Result<(), Error> {
        let line = self.scan.line();
        self.scan.mark("subgraph");
        let (mut name, mut title) = (None, String::new());
        if self.scan.blanks() && !self.scan.at_end() {
            let quoted = self.scan.starts("\"");
            let text = if quoted {
                self.scan.quoted()?
            } else {
                self.title_or_name()
            };
            self.scan.blanks();
            let text = text.trim();
            if self.scan.mark("[") {
                title = self.scan.label(line, &["]"], false)?.0.trim().to_string();
                name = Some(text.to_string());
            } else {
                title = text.to_string();
                // A title of several words is no name.
                let plain = text.trim_matches('`');
                name = Some(plain.to_string()).filter(|name| !name.contains(char::is_whitespace));
            }
        }
        if !self.scan.at_end() {
            let found = self.scan.rest_of_line();
            return Err(Error::malformed(
                self.scan.line(),
                format!("a group is written 'subgraph name [Title]': unexpected '{found}'"),
            ));
        }
        self.open.push(Open {
            line,
            name,
            title,
            members: Vec::new(),
            dir: None,
        });
        let depth = self.open.len();
        if depth > self.limits.depth {
            let most = self.limits.depth;
            return Err(Error::Limit(Limit::Depth { depth, most }));
        }
        Ok(())
    }

    /// The text after `subgraph`: a name, or a title with no quotes.
    fn title_or_name(&mut self) -> String {
        let rest = self.scan.rest();
        let length = rest.find(|c| "\n;[](){}|<>\",".contains(c));
        let length = length.unwrap_or(rest.len());
        self.scan.go_to(self.scan.at() + length);
        rest[..length].to_string()
    }

    /// Closes the last open group, at its `end`.
    fn close(&mut self) -> Result<(), Error> {
        let line = self.scan.line();
        self.scan.mark("end");
        let Some(open) = self.open.pop() else {
            let message = "'end' closes no group: a 'subgraph' is missing before it";
            return Err(Error::unknown(line, message));
        };
        let number = self.closed;
        self.closed += 1;
        let name = open.name.unwrap_or_else(|| format!("subGraph{number}"));
        if let Some(around) = self.open.last_mut() {
            around.members.push(name.clone());
        }
        // A group that is written twice is one group, with the title of
        // the first.
        let place = *self.groups.entry(name.clone()).or_insert_with(|| {
            self.draft.groups.push(DraftGroup {
                name: name.clone(),
                title: open.title,
                dir: open.dir,
                ..DraftGroup::default()
            });
            self.draft.groups.len() - 1
        });
        for member in open.members {
            if member != name && !self.members.contains_key(&member) {
                self.members.insert(member.clone(), place);
                self.draft.groups[place].members.push(member);
            }
        }
        Ok(())
    }

    /// Reads `direction LR`, which is for the group around it. Outside a
    /// group it says nothing, as in Mermaid.
    fn own_direction(&mut self) -> bool {
        let before = self.scan.at();
        if self.scan.at_word("direction") && self.scan.mark("direction") && self.scan.blanks() {
            if let Some(dir) = self.direction() {
                self.scan.statement();
                if let Some(group) = self.open.last_mut() {
                    group.dir = Some(dir);
                }
                return true;
            }
        }
        self.scan.go_to(before);
        false
    }

    // The styles.

    /// Passes over a word and the blank after it.
    fn word(&mut self, word: &str, written: &str) -> Result<(), Error> {
        self.scan.mark(word);
        if self.scan.blanks() {
            return Ok(());
        }
        let message = format!("write it as '{written}'");
        Err(Error::malformed(self.scan.line(), message))
    }

    /// The styles up to the end of the statement.
    fn styles(&mut self, written: &str) -> Result<Style, Error> {
        let line = self.scan.line();
        self.scan.blanks();
        let text = self.scan.statement();
        if text.is_empty() {
            let message = format!("write it as '{written}'");
            return Err(Error::malformed(line, message));
        }
        Ok(Style::read(text))
    }

    fn style(&mut self) -> Result<(), Error> {
        const WRITTEN: &str = "style box fill:#f9f,stroke:#333";
        self.word("style", WRITTEN)?;
        let name = self.name("a box")?;
        let style = self.styles(WRITTEN)?;
        let place = self.place_of(&name)?;
        self.draft.boxes[place].style.put(&style);
        Ok(())
    }

    fn class_def(&mut self) -> Result<(), Error> {
        const WRITTEN: &str = "classDef name fill:#f96";
        self.word("classDef", WRITTEN)?;
        let names = self.name("a class")?;
        let style = self.styles(WRITTEN)?;
        for name in names.split(',') {
            let place = self.class_of(name);
            self.draft.classes[place].1.put(&style);
        }
        Ok(())
    }

    fn class(&mut self) -> Result<(), Error> {
        const WRITTEN: &str = "class box,box name";
        self.word("class", WRITTEN)?;
        let names = self.name("a box")?;
        if !self.scan.blanks() {
            let message = format!("write it as '{WRITTEN}'");
            return Err(Error::malformed(self.scan.line(), message));
        }
        let class = self.name("a class")?;
        let class = self.class_of(&class);
        for name in names.split(',') {
            if let Some(place) = self.boxes.get(name) {
                self.draft.boxes[*place].classes.push(class);
            }
            if let Some(place) = self.named.get(name) {
                self.draft.lines[*place].classes.push(class);
            }
            if let Some(place) = self.groups.get(name) {
                self.draft.groups[*place].classes.push(class);
            }
        }
        Ok(())
    }

    /// Reads `linkStyle 0,1 stroke:red`, `linkStyle default ...`, and
    /// the curve of `linkStyle 0 interpolate basis`.
    fn line_style(&mut self, line: usize) -> Result<(), Error> {
        const WRITTEN: &str = "linkStyle 0,1 stroke:red";
        self.word("linkStyle", WRITTEN)?;
        let rest = self.scan.rest();
        let length = rest.find(|c: char| c.is_whitespace() || c == ';');
        let numbers = &rest[..length.unwrap_or(rest.len())];
        self.scan.go_to(self.scan.at() + numbers.len());
        let mut places = Vec::new();
        for number in numbers.split(',').filter(|_| numbers != "default") {
            let digits = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
            let place = number.parse::<usize>().ok().filter(|_| digits);
            let count = self.draft.lines.len();
            places.push(place.filter(|place| *place < count).ok_or_else(|| {
                let message = match count {
                    _ if !digits => format!("a line has a number or 'default', not '{number}'"),
                    0 => "no line is written above 'linkStyle'".to_string(),
                    _ => format!("no line has the number {number}: the last is {}", count - 1),
                };
                Error::number(line, message)
            })?);
        }
        self.scan.blanks();
        if self.scan.at_word("interpolate") {
            self.word("interpolate", "linkStyle 0 interpolate basis")?;
            let curve = Curve::named(&self.name("a curve")?);
            for place in &places {
                self.draft.lines[*place].curve = curve;
            }
            if numbers == "default" {
                self.draft.default_curve = curve;
            }
            self.scan.blanks();
            if self.scan.at_end() {
                return Ok(());
            }
        }
        let style = self.styles(WRITTEN)?;
        for place in places {
            self.draft.lines[place].style = style;
        }
        if numbers == "default" {
            self.draft.default_style = style;
        }
        Ok(())
    }

    // What is read and not drawn.

    /// Passes over `click`, whose address nothing opens here. An address
    /// between quotes can have a `;`, and so can what a call is given,
    /// between brackets.
    fn click(&mut self) -> Result<(), Error> {
        // A bracket that the line does not close is a character of the
        // text, and so are the ones after it.
        let mut closes = true;
        while !self.scan.at_end() {
            let rest = self.scan.rest();
            let given = if closes && rest.starts_with('(') {
                let end = rest.find([')', '\n']);
                let end = end.filter(|end| rest[*end..].starts_with(')'));
                closes = end.is_some();
                end
            } else {
                None
            };
            if self.scan.starts("\"") {
                self.scan.quoted()?;
            } else if let Some(length) = given {
                self.scan.go_to(self.scan.at() + length + 1);
            } else {
                let length = rest.chars().next().map_or(0, char::len_utf8);
                self.scan.go_to(self.scan.at() + length);
            }
        }
        Ok(())
    }

    /// Passes over `accTitle: ...`, `accDescr: ...` and `accDescr { ... }`.
    fn description(&mut self, line: usize) -> Result<bool, Error> {
        let before = self.scan.at();
        let long = self.scan.at_word("accDescr");
        if long && self.scan.mark("accDescr") || self.scan.mark("accTitle") {
            self.scan.spaces();
            if self.scan.mark(":") {
                let rest = self.scan.rest();
                let length = rest.find('\n').unwrap_or(rest.len());
                self.scan.go_to(self.scan.at() + length);
                return Ok(true);
            }
            if long && self.scan.mark("{") {
                let Some(end) = self.scan.rest().find('}') else {
                    let message = "the description is not closed: '}' is missing";
                    return Err(Error::unclosed(line, message));
                };
                self.scan.go_to(self.scan.at() + end + 1);
                return Ok(true);
            }
        }
        self.scan.go_to(before);
        Ok(false)
    }

    /// Whether the line opens a diagram in a box: `mermaid name {`.
    fn block(&self) -> bool {
        // The line is read after its first word alone: a source can have
        // its statements on one long line.
        let after = self.scan.rest().strip_prefix("mermaid");
        after.is_some_and(|after| after.starts_with([' ', '\t']))
            && self.scan.rest_of_line().ends_with('{')
    }
}

/// The keys and the values between `@{` and `}`: a small part of YAML.
/// On one line a comma parts them, and on several lines each has its
/// own. A value is plain, between quotes, or a text after `|` or `>` on
/// the lines under its key.
fn pairs(text: &str) -> Vec<(String, String)> {
    let several = text.contains('\n');
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        let Some((key, after)) = rest.split_once(':') else {
            return out;
        };
        let key = key.trim().trim_matches(['"', '\'']).to_string();
        let value = after.trim_start_matches([' ', '\t']);
        let end_of_line = value.find('\n').unwrap_or(value.len());
        let first = value.chars().next();
        if let Some(quote) = first.filter(|c| *c == '"' || *c == '\'') {
            let inside = &value[1..];
            let length = inside.find(quote).unwrap_or(inside.len());
            out.push((key, one_line(&inside[..length])));
            rest = inside.get(length + 1..).unwrap_or("");
        } else if several && matches!(first, Some('|' | '>')) {
            // The text has the indent of its first line, and ends at the
            // first line with less.
            let under = value.get(end_of_line + 1..).unwrap_or("");
            let indent = |line: &str| line.len() - line.trim_start().len();
            let least = under.lines().next().map_or(0, indent);
            let (mut block, mut length) = (Vec::new(), 0);
            for line in under.split_inclusive('\n') {
                if !line.trim().is_empty() && indent(line) < least {
                    break;
                }
                block.push(line.trim());
                length += line.len();
            }
            let joint = if first == Some('>') { " " } else { "\n" };
            out.push((key, block.join(joint).trim().to_string()));
            rest = &under[length..];
        } else {
            let stop = if several { None } else { value.find(',') };
            let length = stop.unwrap_or(end_of_line).min(end_of_line);
            let plain = value[..length].trim().trim_end_matches(',');
            out.push((key, plain.to_string()));
            rest = &value[length..];
        }
    }
}

/// A quoted value with each line end in it, and the blanks after it, as
/// a break of the label.
fn one_line(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let first = lines[0].to_string();
    lines[1..].iter().fold(first, |mut out, line| {
        out.push_str("<br/>");
        out.push_str(line.trim_start());
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SyntaxKind;
    use crate::flowchart::model::Stroke;

    fn draft(source: &str) -> Draft {
        read(source, &Limits::default()).unwrap_or_else(|fault| panic!("{source:?}: {fault}"))
    }

    /// The line and the kind of the fault of a source.
    fn fault(source: &str) -> (usize, SyntaxKind) {
        match read(source, &Limits::default()) {
            Err(Error::Syntax { line, kind, .. }) => (line, kind),
            other => panic!("{source:?}: {other:?}"),
        }
    }

    /// The boxes as `name[text]`, where the text is not the name.
    fn boxes(draft: &Draft) -> String {
        let told = draft.boxes.iter().map(|b| match &b.label {
            Some(label) => format!("{}[{label}]", b.name),
            None => b.name.clone(),
        });
        told.collect::<Vec<_>>().join(" ")
    }

    /// The lines as `a>b`.
    fn lines(draft: &Draft) -> String {
        let name = |place: usize| draft.boxes[place].name.as_str();
        let told = draft
            .lines
            .iter()
            .map(|l| format!("{}>{}", name(l.from), name(l.to)));
        told.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn the_first_line_says_the_direction() {
        for (head, dir) in [
            ("flowchart LR\n", Dir::LR),
            ("flowchart RL;", Dir::RL),
            ("graph TD\n", Dir::TB),
            ("graph BT\n", Dir::BT),
            ("graph >\n", Dir::LR),
            ("\n\n  graph  v  \n", Dir::TB),
            ("flowchart\n", Dir::TB),
            ("flowchart-elk LR\n", Dir::LR),
        ] {
            let draft = draft(&format!("{head}a --> b"));
            assert_eq!(
                (draft.dir, lines(&draft).as_str()),
                (dir, "a>b"),
                "{head:?}"
            );
        }
        let wrong = SyntaxKind::MissingHeader;
        assert_eq!(fault("graph sideways\na --> b"), (1, wrong));
        assert_eq!(fault("a --> b"), (1, wrong));
    }

    #[test]
    fn boxes_are_joined_in_chains_and_in_sets() {
        let draft = draft("graph TD\na --> b --> c\na & b --> c & d\n  d\n  --> e; f");
        assert_eq!(boxes(&draft), "a b c d e f");
        assert_eq!(lines(&draft), "a>b b>c a>c a>d b>c b>d d>e");
    }

    #[test]
    fn a_name_has_letters_digits_and_some_marks() {
        for name in [
            "a-b",
            "node_1",
            "1st",
            "a.b/c",
            "a&b",
            "ending",
            "graphs",
            "v",
            "x",
            "ox",
            "default",
            "caf\u{e9}",
            "\u{4e2d}\u{6587}",
            "\u{645}\u{631}\u{62d}\u{628}\u{627}",
            "B%%x",
        ] {
            let draft = draft(&format!("graph TD\n{name} --> b"));
            assert_eq!(draft.boxes[0].name, name);
            assert_eq!(draft.boxes.len(), 2, "{name}");
        }
        // An `x` or an `o` right after a line is its head.
        let draft = draft("graph TD\na---oB");
        assert_eq!(lines(&draft), "a>B");
        assert_eq!(draft.lines[0].heads, (Head::None, Head::Circle));
        for name in ["end", "style", "graph", "subgraph.a", "_self"] {
            let source = format!("graph TD\na --> {name}");
            assert_eq!(fault(&source), (2, SyntaxKind::Malformed), "{name}");
        }
    }

    #[test]
    fn the_marks_around_a_label_are_its_shape() {
        for (written, shape) in [
            ("[T]", Shape::Rect),
            ("(T)", Shape::Rounded),
            ("([T])", Shape::Stadium),
            ("[[T]]", Shape::Subroutine),
            ("[(T)]", Shape::Cylinder),
            ("((T))", Shape::Circle),
            ("(((T)))", Shape::DoubleCircle),
            ("{T}", Shape::Diamond),
            ("{{T}}", Shape::Hexagon),
            ("(-T-)", Shape::Ellipse),
            (">T]", Shape::Odd),
            ("[/T/]", Shape::LeanRight),
            ("[\\T\\]", Shape::LeanLeft),
            ("[/T\\]", Shape::Trapezoid),
            ("[\\T/]", Shape::InvTrapezoid),
            ("[|size:small|T]", Shape::Rect),
            ("@{ shape: diam, label: T }", Shape::Diamond),
            (" @{ shape: cyl, label: 'T' }", Shape::Cylinder),
            ("@{\n  shape: hex\n  label: \"T\"\n}", Shape::Hexagon),
        ] {
            let draft = draft(&format!("graph TD\na{written} --> b"));
            assert_eq!(draft.boxes[0].shape, Some(shape), "{written}");
            assert_eq!(boxes(&draft), "a[T] b", "{written}");
        }
        assert_eq!(
            fault("graph TD\na@{ shape: blob }"),
            (2, SyntaxKind::Malformed)
        );
    }

    #[test]
    fn a_label_between_quotes_has_any_mark() {
        let label = |written: &str| {
            let draft = draft(&format!("graph TD\na[{written}]"));
            draft.boxes[0].label.clone().unwrap()
        };
        assert_eq!(label("\"a (b) [c] | d; e\""), "a (b) [c] | d; e");
        assert_eq!(label("two words"), "two words");
        assert_eq!(label("\"two\nlines\""), "two\nlines");
        assert_eq!(label("\"`**bold**`\""), "`**bold**`");
        assert_eq!(label("\"\""), "");
        assert_eq!(label("a \\n b"), "a \\n b");
        let block = draft("graph TD\na@{\n  label: |\n    one: 1\n    two\n  shape: rect\n}");
        assert_eq!(boxes(&block), "a[one: 1\ntwo]");
    }

    #[test]
    fn a_line_has_a_stroke_heads_a_length_and_words() {
        use Head::{Arrow, Circle, Cross, None as Bare};
        for (written, stroke, heads, length, words) in [
            ("-->", Stroke::Normal, (Bare, Arrow), 1, None),
            ("---", Stroke::Normal, (Bare, Bare), 1, None),
            ("---->", Stroke::Normal, (Bare, Arrow), 3, None),
            ("<-->", Stroke::Normal, (Arrow, Arrow), 1, None),
            ("x--x", Stroke::Normal, (Cross, Cross), 1, None),
            ("--o", Stroke::Normal, (Bare, Circle), 1, None),
            ("==>", Stroke::Thick, (Bare, Arrow), 1, None),
            ("====", Stroke::Thick, (Bare, Bare), 2, None),
            ("-.->", Stroke::Dotted, (Bare, Arrow), 1, None),
            ("-..-", Stroke::Dotted, (Bare, Bare), 2, None),
            ("~~~", Stroke::Invisible, (Bare, Bare), 1, None),
            (
                "-->|yes or no|",
                Stroke::Normal,
                (Bare, Arrow),
                1,
                Some("yes or no"),
            ),
            ("-- yes -->", Stroke::Normal, (Bare, Arrow), 1, Some("yes")),
            (
                "-- \"a --> b\" -->",
                Stroke::Normal,
                (Bare, Arrow),
                1,
                Some("a --> b"),
            ),
            ("== so ===>", Stroke::Thick, (Bare, Arrow), 2, Some("so")),
            (
                "-. maybe .->",
                Stroke::Dotted,
                (Bare, Arrow),
                1,
                Some("maybe"),
            ),
            (
                "<-- both -->",
                Stroke::Normal,
                (Arrow, Arrow),
                1,
                Some("both"),
            ),
            (
                "-- well-known x-ray -->",
                Stroke::Normal,
                (Bare, Arrow),
                1,
                Some("well-known x-ray"),
            ),
        ] {
            let draft = draft(&format!("graph TD\na {written} b"));
            let line = &draft.lines[0];
            assert_eq!(lines(&draft), "a>b", "{written}");
            assert_eq!(
                (line.stroke, line.heads, line.length),
                (stroke, heads, length),
                "{written}"
            );
            let given = line.words.map(|place| draft.words[place].as_str());
            assert_eq!(given, words, "{written}");
        }
        let draft = draft(&format!("graph TD\na {}> b", "-".repeat(90)));
        assert_eq!(draft.lines[0].length, LONGEST);
    }

    #[test]
    fn a_group_has_the_boxes_it_names_first() {
        let draft = draft(
            "graph TD\nsubgraph one [The first]\n  direction LR\n  a --> b\n  \
             subgraph two\n    c\n  end\nend\nsubgraph \"Two words\"\n  b --> d\nend\none --> two",
        );
        let told: Vec<String> = draft
            .groups
            .iter()
            .map(|g| {
                format!(
                    "{} '{}' {:?} {}",
                    g.name,
                    g.title,
                    g.dir,
                    g.members.join(" ")
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                "two 'two' None c",
                "one 'The first' Some(LR) a b two",
                "subGraph2 'Two words' None d",
            ]
        );
        assert_eq!(fault("graph TD\nsubgraph a\nb"), (2, SyntaxKind::Unclosed));
        assert_eq!(fault("graph TD\na\nend"), (3, SyntaxKind::UnknownStatement));
    }

    #[test]
    fn styles_classes_and_curves_go_to_what_they_name() {
        let draft = draft(
            "graph TD\na:::hot e1@--> b\nb --> c\nclassDef hot,cold fill:#f00;\nclass b,e1 cold\n\
             style a stroke:#0f0,stroke-width:3px\nlinkStyle 1 stroke:#00f\n\
             linkStyle default interpolate basis\nc --> a\ne1@{ animate: true, curve: linear }",
        );
        let red = Style::read("fill:#f00");
        assert_eq!(
            draft.classes,
            [("hot".to_string(), red), ("cold".to_string(), red)]
        );
        assert_eq!(
            (&draft.boxes[0].classes[..], &draft.boxes[1].classes[..]),
            (&[0][..], &[1][..])
        );
        assert_eq!(
            draft.boxes[0].style,
            Style::read("stroke:#0f0,stroke-width:3px")
        );
        let [first, second, third] = &draft.lines[..] else {
            panic!("three lines: {:?}", draft.lines);
        };
        assert_eq!(
            (first.name.as_deref(), &first.classes[..]),
            (Some("e1"), &[1][..])
        );
        assert_eq!((first.moves, first.curve), (true, Some(Curve::Straight)));
        assert_eq!(
            (second.style, second.curve),
            (Style::read("stroke:#00f"), None)
        );
        assert_eq!(third.curve, Some(Curve::Curved));
        assert_eq!(boxes(&draft), "a b c", "the name of a line is no box");
        assert_eq!(
            fault("graph TD\na --> b\nlinkStyle 1 stroke:red"),
            (3, SyntaxKind::InvalidNumber)
        );
    }

    #[test]
    fn what_is_not_drawn_is_passed() {
        let draft = draft(
            "graph TD\naccTitle: A title\naccDescr {\n  A text\n  --> b\n}\n%% a comment --> c\n\
             a[\"100%% sure\"]\nclick a \"https://example.com/?a;b\" \"A tip\" _blank\nclick a call go(1; 2)",
        );
        assert_eq!(boxes(&draft), "a[100%% sure]");
        let inside = "graph TD\na\nmermaid b {\npie\n}";
        assert_eq!(fault(inside), (3, SyntaxKind::UnknownStatement));
    }

    #[test]
    fn a_fault_names_its_line() {
        for (source, line, kind) in [
            (
                "graph TD\n%% one\n\na --> b\nb -->\n",
                5,
                SyntaxKind::Malformed,
            ),
            (
                "graph TD\na[never closed\nb --> c\n",
                2,
                SyntaxKind::Unclosed,
            ),
            ("graph TD\na\nb[\"never closed]\nc", 3, SyntaxKind::Unclosed),
            ("graph TD\na -- words\nb", 2, SyntaxKind::Unclosed),
            ("graph TD\na@{ shape: rect\nb", 2, SyntaxKind::Unclosed),
            ("graph TD\na[f(x)]", 2, SyntaxKind::Malformed),
            (
                "graph TD\na --> b %% a note",
                2,
                SyntaxKind::UnknownStatement,
            ),
            ("graph TD\na b", 2, SyntaxKind::UnknownStatement),
            ("graph TD\na & --> b", 2, SyntaxKind::Malformed),
            ("graph TD\nstyle a", 2, SyntaxKind::Malformed),
        ] {
            assert_eq!(fault(source), (line, kind), "{source:?}");
        }
    }

    #[test]
    fn the_lines_are_counted_before_they_are_made() {
        let side = |letter: char| {
            let names: Vec<String> = (0..20_000).map(|n| format!("{letter}{n}")).collect();
            names.join(" & ")
        };
        let limits = Limits {
            nodes: 100_000,
            source: usize::MAX,
            ..Limits::default()
        };
        let source = format!("graph TD\n{} --> {}", side('a'), side('b'));
        let most = limits.lines;
        let count = 400_000_000;
        assert_eq!(
            read(&source, &limits),
            Err(Error::Limit(Limit::Lines { count, most }))
        );
        let most = Limits::default().nodes;
        let source = format!("graph TD\n{}", side('a'));
        assert_eq!(
            read(&source, &Limits::default()),
            Err(Error::Limit(Limit::Nodes {
                name: "boxes",
                count: most + 1,
                most
            }))
        );
        let deep = "subgraph a\n".repeat(101);
        let limit = Limit::Depth {
            depth: 101,
            most: 100,
        };
        assert_eq!(
            read(&format!("graph TD\n{deep}"), &Limits::default()),
            Err(Error::Limit(limit))
        );
    }
}
