//! The drawing of a flowchart.
//!
//! The boxes take their size from their text and their shape, the layout
//! of graphs places them, and the lines go on to the outlines. The lines
//! are drawn under the boxes, so that the end of one is covered by the
//! outline that it comes to.

use std::collections::HashMap;

use crate::ends::{Head, Mark};
use crate::error::Error;
use crate::graph::{lay_out, Boxed, Dir, Graph, Group, Item, Line as Joined, Routing};
use crate::limits::Limits;
use crate::measure::{Measure, BOLD, REGULAR};
use crate::route::{Bend, Course, Gap};
use crate::shape::{
    rect, Across, Block, Canvas, Color, Down, Drawing, Ink, Joint, Line, Outline, TextStyle,
};
use crate::shapes::{Form, Frame, Shape};
use crate::style::Style;
use crate::{Kind, KindPart};

use super::model::{Curve, Draft, DraftLine, Stroke};
use super::{Config, Flowchart};

pub(crate) const PARTS: &[KindPart] = &[
    KindPart::of("box").fill().line().text(),
    // The fill is the one of its arrowhead, and the text is on it.
    KindPart::of("line").fill().line().text(),
    KindPart::of("group").fill().line().text(),
    KindPart::of("title").text(),
];
const BOX: u16 = 0;
const LINE: u16 = 1;
const GROUP: u16 = 2;
const TITLE: u16 = 3;

/// The sizes of the texts.
const TEXT: f64 = 14.0;
const SMALL: f64 = 13.0;
const LARGE: f64 = 18.0;
/// The weight of the name of a box.
const MEDIUM: u16 = 500;
/// The widths of the lines.
const OUTLINE: f64 = 1.5;
const HAIRLINE: f64 = 1.0;
const PLAIN: f64 = 2.0;
const THICK: f64 = 3.0;
/// A dot and the gap after it, and the same for a line that moves.
const DOTS: [f64; 2] = [1.0, 7.0];
const MOVES: [f64; 2] = [5.0, 6.0];
/// The radius of the corners of a line, and of a group.
const TURN: f64 = 10.0;
const GROUP_CORNER: f64 = 8.0;
/// The width at which the title of a group is cut, and the one of the
/// drawing.
const TITLE_WIDTH: f64 = 240.0;
/// The room between a text and the line that is cut for it.
const GAP: (f64, f64) = (8.0, 4.0);
const MARGIN: f64 = 8.0;
/// The least part of a line that shows between its two heads.
const LEAST_LINE: f64 = 12.0;
/// Under the title of the drawing.
const UNDER_TITLE: f64 = 20.0;

/// A box, or a group with nothing in it, which is drawn as one.
struct Node<'a> {
    shape: Shape,
    text: Block,
    style: Style,
    group: Option<usize>,
    /// The size that its shape asks for, and where its lines meet it.
    boxed: Boxed,
    name: &'a str,
}

struct Area<'a> {
    text: Option<Block>,
    style: Style,
    group: Option<usize>,
    dir: Option<Dir>,
    name: &'a str,
}

/// A line with what it joins.
struct Link<'a> {
    draft: &'a DraftLine,
    from: Item,
    to: Item,
    text: Option<Block>,
    style: Style,
    width: f64,
}

/// What a name of the source is in the drawing.
type Names<'a> = HashMap<&'a str, Item>;

/// A flowchart with its texts measured, before its layout.
struct Parts<'a> {
    nodes: Vec<Node<'a>>,
    areas: Vec<Area<'a>>,
    links: Vec<Link<'a>>,
}

/// A line that is laid out.
pub(super) struct Drawn {
    /// Its place in the source.
    pub line: usize,
    /// From head to head.
    pub course: Course,
    pub ends: [End; 2],
    pub text: Option<(f64, f64)>,
}

/// An end of a line: where it meets the outline of its box, its
/// direction, and its head.
pub(super) struct End {
    #[cfg(test)]
    pub at: (f64, f64),
    pub way: (f64, f64),
    /// How far the line stops from the outline.
    pub back: f64,
    head: Option<Mark>,
}

/// A flowchart that is laid out: what the drawing and the tests read.
pub(super) struct Placed<'a> {
    parts: Parts<'a>,
    pub forms: Vec<Form>,
    /// The rectangles around the boxes.
    #[cfg(test)]
    pub frames: Vec<Frame>,
    pub areas: Vec<Frame>,
    titles: Vec<Option<(f64, f64)>>,
    pub lines: Vec<Drawn>,
    width: f64,
}

/// The style of a class list, then of the item itself.
fn styled(draft: &Draft, first: Option<usize>, classes: &[usize], own: &Style) -> Style {
    let mut style = Style::default();
    for class in first.iter().chain(classes) {
        style.put(&draft.classes[*class].1);
    }
    style.put(own);
    style
}

fn opacity(shares: [Option<f64>; 2]) -> u8 {
    let share: f64 = shares.iter().map(|share| share.unwrap_or(1.0)).product();
    (share * 255.0).round() as u8
}

/// The ink of a fill, of a line or of a text: the author's color when
/// there is one, with the author's opacity.
fn ink(part: u16, author: Option<Color>, shares: [Option<f64>; 2]) -> Ink {
    Ink {
        author,
        opacity: opacity(shares),
        ..Ink::of(part)
    }
}

fn fill_of(part: u16, style: &Style) -> Ink {
    ink(part, style.fill, [style.opacity, style.fill_opacity])
}

fn line_of(part: u16, style: &Style, width: f64) -> Line {
    Line {
        ink: ink(part, style.line, [style.opacity, style.line_opacity]),
        dash: style.dash.map(|dash| dash.map(|part| part as f32)),
        ..Line::of(part, style.width.unwrap_or(width))
    }
}

/// How a text of a part is written, with the author's style.
fn text_of(part: u16, size: f64, weight: u16, style: &Style) -> TextStyle {
    TextStyle {
        weight: match style.bold {
            Some(true) => BOLD,
            Some(false) => REGULAR,
            None => weight,
        },
        italic: style.italic.unwrap_or(part == LINE),
        underline: style.underline == Some(true),
        ink: ink(part, style.text, [style.opacity, None]),
        ..TextStyle::of(part, size)
    }
}

/// The fill that shows under a text: of its own box, or of the nearest
/// group around it that the author filled.
fn under(style: Option<&Style>, areas: &[Area], group: Option<usize>) -> Option<Color> {
    let seen = |style: &Style| {
        let whole = fill_of(0, style).opacity > 127;
        style.fill.filter(|color| whole && color[3] > 127)
    };
    if let Some(style) = style {
        // A fill of the theme covers the group.
        if style.fill.map_or(true, |color| color[3] > 127) {
            return seen(style);
        }
    }
    let mut at = group;
    while let Some(area) = at.map(|group| &areas[group]) {
        if area.style.fill.is_some() {
            return seen(&area.style);
        }
        at = area.group;
    }
    None
}

impl<'a> Parts<'a> {
    fn of(chart: &'a Flowchart, canvas: &Canvas) -> Parts<'a> {
        let (draft, config) = (&chart.draft, &chart.config);
        // A style can be written on the name of a group, as on the one of
        // a box.
        let written = draft.boxes.iter();
        let written = written.map(|own| (own.name.as_str(), own.style));
        let written: HashMap<&str, Style> = written.collect();
        let (names, areas) = Self::groups(draft, config, canvas, &written);
        let mut parts = Parts {
            nodes: Vec::new(),
            areas,
            links: Vec::new(),
        };
        parts.add_nodes(draft, config, canvas, &names, &written);
        parts.add_links(draft, config, canvas);
        parts
    }

    /// The groups that have something in them, and what each name of the
    /// source is: a box has its place after the groups with nothing.
    fn groups(
        draft: &'a Draft,
        config: &Config,
        canvas: &Canvas,
        written: &HashMap<&str, Style>,
    ) -> (Names<'a>, Vec<Area<'a>>) {
        let own: HashMap<&str, usize> = draft
            .groups
            .iter()
            .enumerate()
            .map(|(at, group)| (group.name.as_str(), at))
            .collect();
        // The group around each group. Two groups of a broken source can
        // be in each other: the second one is then in none.
        let mut around: Vec<Option<usize>> = vec![None; draft.groups.len()];
        for (at, group) in draft.groups.iter().enumerate() {
            for member in &group.members {
                let Some(&inner) = own.get(member.as_str()) else {
                    continue;
                };
                let mut above = Some(at);
                while let Some(group) = above.filter(|group| *group != inner) {
                    above = around[group];
                }
                if above.is_none() {
                    around[inner] = Some(at);
                }
            }
        }
        // A group has something when it has a box, or a group: one with
        // nothing is a box.
        let mut filled = vec![false; draft.groups.len()];
        for (at, group) in draft.groups.iter().enumerate() {
            let is_box = |member: &String| !own.contains_key(member.as_str());
            filled[at] |= group.members.iter().any(is_box);
            if let Some(around) = around[at] {
                filled[around] = true;
            }
        }
        let mut names = Names::new();
        let mut areas: Vec<Area> = Vec::new();
        let mut places = vec![None; draft.groups.len()];
        for (at, group) in draft.groups.iter().enumerate() {
            let item = if filled[at] {
                places[at] = Some(areas.len());
                areas.push(Area {
                    text: None,
                    style: Style::default(),
                    group: around[at],
                    dir: group.dir.or(config.inherit_dir.then_some(draft.dir)),
                    name: &group.name,
                });
                Item::Group(areas.len() - 1)
            } else {
                Item::Box(names.len() - areas.len())
            };
            names.insert(group.name.as_str(), item);
        }
        for area in &mut areas {
            area.group = area.group.and_then(|group| places[group]);
        }
        for (at, group) in draft.groups.iter().enumerate() {
            let Some(place) = places[at] else { continue };
            let by_name = written.get(group.name.as_str()).copied();
            let style = styled(draft, None, &group.classes, &by_name.unwrap_or_default());
            let text = text_of(GROUP, SMALL, REGULAR, &style);
            areas[place].style = style;
            areas[place].text =
                (!group.title.is_empty()).then(|| canvas.wrapped(&group.title, &text, TITLE_WIDTH));
        }
        (names, areas)
    }

    fn add_nodes(
        &mut self,
        draft: &'a Draft,
        config: &Config,
        canvas: &Canvas,
        names: &Names,
        written: &HashMap<&str, Style>,
    ) {
        let first = draft.classes.iter().position(|class| class.0 == "default");
        // The group around each box.
        let mut inside: HashMap<&str, usize> = HashMap::new();
        for group in &draft.groups {
            if let Some(Item::Group(at)) = names.get(group.name.as_str()) {
                inside.extend(group.members.iter().map(|member| (member.as_str(), *at)));
            }
        }
        let mut node = |name: &'a str, label: &str, shape: Shape, style: Style| {
            let text = text_of(BOX, TEXT, MEDIUM, &style);
            let text = canvas.wrapped(label, &text, config.wrap);
            let size = if label.is_empty() {
                (0.0, 0.0)
            } else {
                (text.width, text.height)
            };
            let room = shape.room((size.0.max(config.least), size.1));
            let group = inside.get(name).copied();
            self.nodes.push(Node {
                shape,
                text,
                style,
                group,
                boxed: Boxed {
                    width: room.width,
                    height: room.height,
                    group,
                    clear: room.clear,
                    grows: room.grows,
                    decision: room.points,
                },
                name,
            });
        };
        for group in &draft.groups {
            if let Some(Item::Box(_)) = names.get(group.name.as_str()) {
                let by_name = written.get(group.name.as_str()).copied();
                let style = styled(draft, None, &group.classes, &by_name.unwrap_or_default());
                node(&group.name, &group.title, Shape::Rect, style);
            }
        }
        for own in &draft.boxes {
            if names.contains_key(own.name.as_str()) {
                continue;
            }
            let label = own.label.as_deref().unwrap_or(&own.name);
            let style = styled(draft, first, &own.classes, &own.style);
            node(&own.name, label, own.shape.unwrap_or(Shape::Rect), style);
        }
    }

    fn add_links(&mut self, draft: &'a Draft, config: &Config, canvas: &Canvas) {
        let mut items = Names::new();
        for (at, node) in self.nodes.iter().enumerate() {
            items.insert(node.name, Item::Box(at));
        }
        for (at, area) in self.areas.iter().enumerate() {
            items.insert(area.name, Item::Group(at));
        }
        for own in &draft.lines {
            let item = |place: usize| items.get(draft.boxes[place].name.as_str()).copied();
            // Each name of a box is a box or a group.
            let (Some(from), Some(to)) = (item(own.from), item(own.to)) else {
                continue;
            };
            let mut style = draft.default_style;
            style.put(&styled(draft, None, &own.classes, &own.style));
            let text = text_of(LINE, SMALL, REGULAR, &style);
            let words = own.words.map(|words| draft.words[words].as_str());
            let width = match own.stroke {
                Stroke::Thick => THICK,
                _ => PLAIN,
            };
            self.links.push(Link {
                draft: own,
                from,
                to,
                text: words.map(|words| canvas.wrapped(words, &text, config.wrap)),
                width: style.width.unwrap_or(width),
                style,
            });
        }
    }

    /// The width of the outline of an item.
    fn outline_of(&self, item: Item) -> f64 {
        match item {
            Item::Box(at) => self.nodes[at].style.width.unwrap_or(OUTLINE),
            Item::Group(at) => self.areas[at].style.width.unwrap_or(HAIRLINE),
        }
    }

    /// How far a line stops from the outline of an item for its head,
    /// which stops where the line of the outline starts. A line with no
    /// head goes under it.
    fn back(&self, head: Head, link: &Link, item: Item) -> f64 {
        match head {
            Head::None => 0.0,
            _ => self.outline_of(item) / 2.0 + head.cuts(link.width),
        }
    }

    /// Lays the flowchart out.
    fn place(self, chart: &Flowchart, limits: &Limits) -> Result<Placed<'a>, Error> {
        let (draft, config) = (&chart.draft, &chart.config);
        let size = |text: &Option<Block>| text.as_ref().map(|text| (text.width, text.height));
        let curve = draft.default_curve.or(config.curve);
        // The room that the two heads of a line take, with half of the
        // outlines they stop at.
        let heads = self.links.iter().map(|link| {
            let (start, end) = link.draft.heads;
            [(start, link.from), (end, link.to)].map(|(head, item)| self.back(head, link, item))
        });
        let (longest, both) = heads.fold((0.0, 0.0), |(longest, both): (f64, f64), [a, b]| {
            (longest.max(a).max(b), both.max(a + b))
        });
        let rank_gap = config.rank_gap.unwrap_or(Graph::default().rank_gap);
        let graph = Graph {
            dir: draft.dir,
            routing: match curve {
                Some(Curve::Curved) => Routing::Curved,
                Some(Curve::Straight) => Routing::Straight,
                _ => Routing::Square,
            },
            box_gap: config.box_gap.unwrap_or(Graph::default().box_gap),
            rank_gap: rank_gap.max(both + LEAST_LINE),
            head: longest.max(Head::Arrow.length(PLAIN)),
            boxes: self.nodes.iter().map(|node| node.boxed.clone()).collect(),
            lines: self
                .links
                .iter()
                .map(|link| Joined {
                    from: link.from,
                    to: link.to,
                    length: link.draft.length,
                    label: size(&link.text),
                    arrows: (
                        link.draft.heads.0 != Head::None,
                        link.draft.heads.1 != Head::None,
                    ),
                })
                .collect(),
            groups: self
                .areas
                .iter()
                .map(|area| Group {
                    group: area.group,
                    title: size(&area.text),
                    dir: area.dir,
                })
                .collect(),
        };
        let layout = lay_out(&graph, limits)?;
        let frame = |place: &crate::graph::Place| Frame {
            x: f64::from(place.x) + f64::from(place.width) / 2.0,
            y: f64::from(place.y) + f64::from(place.height) / 2.0,
            width: f64::from(place.width),
            height: f64::from(place.height),
        };
        let point = |(x, y): (f32, f32)| (f64::from(x), f64::from(y));
        let frames: Vec<Frame> = layout.boxes.iter().map(frame).collect();
        let areas: Vec<Frame> = layout.groups.iter().map(frame).collect();
        let borders: Vec<Outline> = areas.iter().map(border).collect();
        let nodes = self.nodes.iter().zip(&frames);
        let forms: Vec<Form> = nodes.map(|(node, at)| node.shape.form(*at)).collect();
        let mut lines = Vec::new();
        for (at, (link, route)) in self.links.iter().zip(&layout.lines).enumerate() {
            let bend = match link.draft.curve.or(curve) {
                None | Some(Curve::Rounded) => Bend::Round(TURN),
                Some(Curve::Curved) => Bend::Curved,
                Some(Curve::Step | Curve::Straight) => Bend::Sharp,
            };
            let Some(mut course) = Course::of(route, bend) else {
                continue;
            };
            for (first, item) in [(true, link.from), (false, link.to)] {
                let (outline, at) = match item {
                    Item::Box(at) => (&forms[at].outline, &frames[at]),
                    Item::Group(at) => (&borders[at], &areas[at]),
                };
                course.meet(first, outline, (at.x, at.y));
            }
            let (start, end) = link.draft.heads;
            let ends = [(true, start, link.from), (false, end, link.to)];
            let ends = ends.map(|(first, head, item)| {
                let (at, way) = course.end(first);
                let half = self.outline_of(item) / 2.0;
                let tip = (at.0 - way.0 * half, at.1 - way.1 * half);
                End {
                    #[cfg(test)]
                    at,
                    way,
                    back: self.back(head, link, item),
                    head: head.mark(tip, way, link.width),
                }
            });
            course.shorten(ends[0].back, ends[1].back);
            lines.push(Drawn {
                line: at,
                course,
                ends,
                text: route.label.map(point),
            });
        }
        Ok(Placed {
            forms,
            #[cfg(test)]
            frames,
            areas,
            titles: layout.titles.iter().map(|at| at.map(point)).collect(),
            lines,
            width: f64::from(layout.width),
            parts: self,
        })
    }
}

/// The border of a group.
fn border(at: &Frame) -> Outline {
    rect(
        at.x - at.width / 2.0,
        at.y - at.height / 2.0,
        at.width,
        at.height,
        GROUP_CORNER.min(at.width / 2.0).min(at.height / 2.0),
    )
}

pub(super) fn place<'a>(
    chart: &'a Flowchart,
    canvas: &Canvas,
    limits: &Limits,
) -> Result<Placed<'a>, Error> {
    Parts::of(chart, canvas).place(chart, limits)
}

pub(crate) fn draw(
    chart: &Flowchart,
    measure: &dyn Measure,
    limits: &Limits,
) -> Result<Drawing, Error> {
    let mut canvas = Canvas::new(measure, limits);
    let placed = place(chart, &canvas, limits)?;
    if let Some(title) = &chart.title {
        let style = text_of(TITLE, LARGE, BOLD, &Style::default());
        let text = canvas.wrapped(title, &style, placed.width.max(TITLE_WIDTH));
        let at = (placed.width / 2.0, -UNDER_TITLE);
        canvas.place(&text, at, Across::Middle, Down::Bottom)?;
    }
    placed.draw_areas(&mut canvas)?;
    placed.draw_lines(&mut canvas)?;
    placed.draw_nodes(&mut canvas)?;
    placed.draw_words(&mut canvas)?;
    canvas.finish(Kind::Flowchart, MARGIN)
}

/// What the tests read.
#[cfg(test)]
impl Placed<'_> {
    /// The words on the lines, each with its line and its rectangle.
    pub(super) fn words(&self) -> Vec<(usize, Frame)> {
        let words = self.lines.iter().filter_map(|drawn| {
            let ((x, y), text) = drawn.text.zip(self.parts.links[drawn.line].text.as_ref())?;
            let (width, height) = (text.width, text.height);
            let frame = Frame {
                x,
                y,
                width,
                height,
            };
            Some((drawn.line, frame))
        });
        words.collect()
    }

    /// The titles of the groups, each with its group and its rectangle.
    pub(super) fn titles(&self) -> Vec<(usize, Frame)> {
        let titles = self.titles.iter().zip(&self.parts.areas).enumerate();
        let titles = titles.filter_map(|(at, (place, area))| {
            let ((x, y), text) = place.zip(area.text.as_ref())?;
            let (width, height) = (text.width, text.height);
            let frame = Frame {
                x,
                y,
                width,
                height,
            };
            Some((at, frame))
        });
        titles.collect()
    }

    /// The outlines that a line goes from and to.
    pub(super) fn outlines(&self, line: usize) -> [Outline; 2] {
        let link = &self.parts.links[line];
        [link.from, link.to].map(|item| match item {
            Item::Box(at) => self.forms[at].outline.clone(),
            Item::Group(at) => border(&self.areas[at]),
        })
    }

    /// The boxes that a line joins.
    pub(super) fn joins(&self, line: usize) -> Vec<usize> {
        let link = &self.parts.links[line];
        let boxes = [link.from, link.to]
            .into_iter()
            .filter_map(|item| match item {
                Item::Box(at) => Some(at),
                Item::Group(_) => None,
            });
        boxes.collect()
    }
}

impl Placed<'_> {
    /// Draws the groups, each after the one around it.
    fn draw_areas(&self, canvas: &mut Canvas) -> Result<(), Error> {
        let areas = &self.parts.areas;
        let depth = |mut at: usize| {
            let mut depth = 0;
            while let Some(around) = areas[at].group {
                at = around;
                depth += 1;
            }
            depth
        };
        let mut order: Vec<usize> = (0..areas.len()).collect();
        order.sort_by_key(|at| depth(*at));
        for at in order {
            let style = &areas[at].style;
            let line = line_of(GROUP, style, HAIRLINE);
            canvas.figure(
                border(&self.areas[at]),
                Some(fill_of(GROUP, style)),
                Some(line),
            )?;
        }
        Ok(())
    }

    fn draw_lines(&self, canvas: &mut Canvas) -> Result<(), Error> {
        for drawn in &self.lines {
            let link = &self.parts.links[drawn.line];
            if link.draft.stroke == Stroke::Invisible {
                continue;
            }
            let mut line = line_of(LINE, &link.style, link.width);
            if line.dash.is_none() {
                let dash = match link.draft.stroke {
                    _ if link.draft.moves => Some(MOVES),
                    Stroke::Dotted => Some(DOTS),
                    _ => None,
                };
                line.round = dash.is_some();
                line.dash = dash.map(|dash| dash.map(|part| part as f32));
            }
            let words = drawn.text.zip(link.text.as_ref());
            // A text beside its line has no gap to make.
            let gap = words.map(|(at, text)| Gap {
                at,
                size: (text.width + GAP.0, text.height + GAP.1),
            });
            canvas.figure(drawn.course.outline(gap), None, Some(line))?;
            for (end, first) in drawn.ends.iter().zip([true, false]) {
                let Some(mark) = end.head.clone() else {
                    continue;
                };
                let (((x, y), _), way) = (drawn.course.end(first), end.way);
                // A level or an upright line is moved to a whole pixel,
                // with its head.
                let square = way.0.abs() < 1e-6 || way.1.abs() < 1e-6;
                let joint = square.then_some(Joint {
                    x: x as f32,
                    y: y as f32,
                    width: line.width,
                });
                match mark {
                    Mark::Filled(outline) => {
                        canvas.joined(outline, Some(line.ink), None, joint)?;
                    }
                    Mark::Crossed(strokes) => {
                        for stroke in strokes {
                            let line = Line {
                                dash: None,
                                round: false,
                                ..line
                            };
                            canvas.joined(stroke, None, Some(line), joint)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn draw_nodes(&self, canvas: &mut Canvas) -> Result<(), Error> {
        for (node, form) in self.parts.nodes.iter().zip(&self.forms) {
            let style = &node.style;
            let line = line_of(BOX, style, OUTLINE);
            canvas.figure(form.outline.clone(), Some(fill_of(BOX, style)), Some(line))?;
            for inner in &form.inner {
                canvas.figure(inner.clone(), None, Some(line))?;
            }
            let over = under(Some(style), &self.parts.areas, node.group);
            let text = node.text.over(over);
            canvas.place(&text, form.text, Across::Middle, Down::Middle)?;
        }
        Ok(())
    }

    /// Draws the words on the lines and the titles of the groups.
    fn draw_words(&self, canvas: &mut Canvas) -> Result<(), Error> {
        let areas = &self.parts.areas;
        for drawn in &self.lines {
            let link = &self.parts.links[drawn.line];
            if let Some((at, text)) = drawn.text.zip(link.text.as_ref()) {
                let text = text.over(under(None, areas, self.group_at(at)));
                canvas.place(&text, at, Across::Middle, Down::Middle)?;
            }
        }
        for ((area, at), title) in areas.iter().zip(0..).zip(&self.titles) {
            if let Some((place, text)) = title.zip(area.text.as_ref()) {
                let text = text.over(under(None, areas, Some(at)));
                canvas.place(&text, place, Across::Middle, Down::Middle)?;
            }
        }
        Ok(())
    }

    /// The smallest group that a point is in.
    fn group_at(&self, (x, y): (f64, f64)) -> Option<usize> {
        let has =
            |at: &Frame| (x - at.x).abs() < at.width / 2.0 && (y - at.y).abs() < at.height / 2.0;
        let size = |at: &Frame| at.width * at.height;
        let around = self.areas.iter().enumerate().filter(|(_, at)| has(at));
        around
            .min_by(|(_, a), (_, b)| size(a).total_cmp(&size(b)))
            .map(|(at, _)| at)
    }
}
