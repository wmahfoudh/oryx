//! The checks of a whole layout: graphs written as text, the rules each
//! drawing follows, and random graphs that are held to them.

use std::collections::HashMap;
use std::fmt::Write;

use super::sides::{Plan, Uses};
use super::{
    lay_out, places, Boxed, Dir, Graph, Group, Item, Layout, Line, Place, Route, Routing, Work,
};
use crate::error::{Error, Limit};
use crate::graph::CORNER;
use crate::limits::Limits;

/// Reads a graph, a line of text for each of its parts:
///
/// ```text
/// TB
/// box a 100 40 in g
/// choice d 110 60
/// group g 80 LR
/// a -> b 30
/// ```
///
/// A group has the width of its title and its direction, a line the width
/// of its label.
fn graph(text: &str) -> Graph {
    let mut graph = Graph::default();
    let mut names: HashMap<String, Item> = HashMap::new();
    let mut inside: Vec<(Item, String)> = Vec::new();
    for row in text.lines() {
        let mut words: Vec<&str> = row.split_whitespace().collect();
        let mut parent = None;
        if let [.., "in", group] = words[..] {
            parent = Some(group.to_string());
            words.truncate(words.len() - 2);
        }
        let dir = words.last().and_then(|word| direction(word));
        let number = |k: usize| words.get(k).and_then(|word| word.parse::<f64>().ok());
        let item = match words[..] {
            [] => continue,
            ["curved"] => {
                graph.routing = Routing::Curved;
                continue;
            }
            ["straight"] => {
                graph.routing = Routing::Straight;
                continue;
            }
            [_] if dir.is_some() => {
                graph.dir = dir.unwrap();
                continue;
            }
            [kind @ ("box" | "choice"), ..] => {
                graph.boxes.push(Boxed {
                    width: number(2).unwrap_or(100.0),
                    height: number(3).unwrap_or(40.0),
                    group: None,
                    clear: (CORNER, CORNER),
                    grows: (true, true),
                    decision: kind == "choice",
                });
                Item::Box(graph.boxes.len() - 1)
            }
            ["group", ..] => {
                graph.groups.push(Group {
                    group: None,
                    title: number(2).map(|width| (width, 17.0)),
                    dir,
                });
                Item::Group(graph.groups.len() - 1)
            }
            [from, arrow, to, ..] => {
                graph.lines.push(Line {
                    from: names[from],
                    to: names[to],
                    length: arrow.len() - 1,
                    label: number(3).map(|width| (width, 17.0)),
                    arrows: (arrow.starts_with('<'), arrow.ends_with('>')),
                });
                continue;
            }
            _ => panic!("cannot read: {row}"),
        };
        names.insert(words[1].to_string(), item);
        inside.extend(parent.map(|group| (item, group)));
    }
    for (item, group) in inside {
        let Item::Group(group) = names[&group] else {
            panic!("{group} is no group");
        };
        match item {
            Item::Box(i) => graph.boxes[i].group = Some(group),
            Item::Group(g) => graph.groups[g].group = Some(group),
        }
    }
    graph
}

fn direction(word: &str) -> Option<Dir> {
    Some(match word {
        "TB" => Dir::TB,
        "BT" => Dir::BT,
        "LR" => Dir::LR,
        "RL" => Dir::RL,
        _ => return None,
    })
}

/// A graph as `graph` reads it.
fn text_of(graph: &Graph) -> String {
    let mut out = format!("{:?}\n", graph.dir);
    match graph.routing {
        Routing::Square => {}
        Routing::Curved => out.push_str("curved\n"),
        Routing::Straight => out.push_str("straight\n"),
    }
    let name = |item: Item| match item {
        Item::Box(i) => format!("b{i}"),
        Item::Group(g) => format!("g{g}"),
    };
    let inside = |group: Option<usize>| group.map_or(String::new(), |g| format!(" in g{g}"));
    for (i, b) in graph.boxes.iter().enumerate() {
        let kind = if b.decision { "choice" } else { "box" };
        let (w, h) = (b.width, b.height);
        writeln!(out, "{kind} b{i} {w} {h}{}", inside(b.group)).unwrap();
    }
    for (i, g) in graph.groups.iter().enumerate() {
        let title = g.title.map_or(String::new(), |(w, _)| format!(" {w}"));
        let dir = g.dir.map_or(String::new(), |dir| format!(" {dir:?}"));
        writeln!(out, "group g{i}{title}{dir}{}", inside(g.group)).unwrap();
    }
    for l in &graph.lines {
        let start = if l.arrows.0 { "<" } else { "-" };
        let end = if l.arrows.1 { ">" } else { "-" };
        let label = l.label.map_or(String::new(), |(w, _)| format!(" {w}"));
        let arrow = format!("{start}{}{end}", "-".repeat(l.length.saturating_sub(1)));
        writeln!(out, "{} {arrow} {}{label}", name(l.from), name(l.to)).unwrap();
    }
    out
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Rect {
    fn of(place: &Place) -> Rect {
        Rect {
            left: place.x,
            top: place.y,
            right: place.x + place.width,
            bottom: place.y + place.height,
        }
    }

    fn middle(at: (f32, f32), size: (f64, f64)) -> Rect {
        let (w, h) = (size.0 as f32 / 2.0, size.1 as f32 / 2.0);
        Rect {
            left: at.0 - w,
            top: at.1 - h,
            right: at.0 + w,
            bottom: at.1 + h,
        }
    }

    fn leg(a: (f32, f32), b: (f32, f32)) -> Rect {
        Rect {
            left: a.0.min(b.0),
            top: a.1.min(b.1),
            right: a.0.max(b.0),
            bottom: a.1.max(b.1),
        }
    }

    /// Whether two of them overlap by more than a hair.
    fn meets(&self, other: &Rect) -> bool {
        const HAIR: f32 = 0.1;
        self.left + HAIR < other.right
            && other.left + HAIR < self.right
            && self.top + HAIR < other.bottom
            && other.top + HAIR < self.bottom
    }

    /// Whether a leg goes through it, and not only along its border.
    fn is_cut(&self, leg: &Rect) -> bool {
        const HAIR: f32 = 0.1;
        leg.left < self.right - HAIR
            && leg.right > self.left + HAIR
            && leg.top < self.bottom - HAIR
            && leg.bottom > self.top + HAIR
    }

    fn has(&self, other: &Rect) -> bool {
        const HAIR: f32 = 0.1;
        other.left > self.left - HAIR
            && other.top > self.top - HAIR
            && other.right < self.right + HAIR
            && other.bottom < self.bottom + HAIR
    }

    /// Whether a point is on its border.
    fn has_on_border(&self, (x, y): (f32, f32)) -> bool {
        const HAIR: f32 = 0.1;
        let level = x > self.left - HAIR && x < self.right + HAIR;
        let upright = y > self.top - HAIR && y < self.bottom + HAIR;
        level && ((y - self.top).abs() < HAIR || (y - self.bottom).abs() < HAIR)
            || upright && ((x - self.left).abs() < HAIR || (x - self.right).abs() < HAIR)
    }
}

/// The groups around an item, the nearest first.
fn groups_around(graph: &Graph, item: Item) -> Vec<usize> {
    let mut at = match item {
        Item::Box(i) => graph.boxes[i].group,
        Item::Group(g) => graph.groups[g].group,
    };
    let mut out = Vec::new();
    while let Some(g) = at.filter(|g| !out.contains(g)) {
        out.push(g);
        at = graph.groups[g].group;
    }
    out
}

/// The rules that a drawing breaks, each with its name first.
fn faults(graph: &Graph, layout: &Layout) -> Vec<String> {
    let mut out = Vec::new();
    let boxes: Vec<Rect> = layout.boxes.iter().map(Rect::of).collect();
    let groups: Vec<Rect> = layout.groups.iter().map(Rect::of).collect();
    let page = Rect {
        left: 0.0,
        top: 0.0,
        right: layout.width,
        bottom: layout.height,
    };
    let numbers = |route: &Route| {
        let label = route.label.into_iter();
        route
            .points
            .iter()
            .copied()
            .chain(label)
            .collect::<Vec<_>>()
    };
    if !layout
        .lines
        .iter()
        .flat_map(numbers)
        .all(|(x, y)| x.is_finite() && y.is_finite())
    {
        out.push("finite: a point of a line".to_string());
    }
    for (i, a) in boxes.iter().enumerate() {
        if !page.has(a) {
            out.push(format!("page: box {i}"));
        }
        for (j, b) in boxes.iter().enumerate().skip(i + 1) {
            if a.meets(b) {
                out.push(format!("boxes: {i} and {j}"));
            }
        }
        let around = groups_around(graph, Item::Box(i));
        for (g, group) in groups.iter().enumerate() {
            let inside = around.contains(&g);
            if inside && !group.has(a) || !inside && group.meets(a) {
                out.push(format!("groups: box {i} and group {g}"));
            }
        }
    }
    for (i, a) in groups.iter().enumerate() {
        let around = groups_around(graph, Item::Group(i));
        for (j, b) in groups.iter().enumerate() {
            let apart = !around.contains(&j) && !groups_around(graph, Item::Group(j)).contains(&i);
            if i < j && apart && a.meets(b) || around.contains(&j) && !b.has(a) {
                out.push(format!("groups: group {i} and group {j}"));
            }
        }
    }
    let labels: Vec<Option<Rect>> = layout
        .lines
        .iter()
        .zip(&graph.lines)
        .map(|(route, line)| Some(Rect::middle(route.label?, line.label?)))
        .collect();
    for (i, label) in labels.iter().enumerate() {
        let Some(label) = label else { continue };
        if !page.has(label) {
            out.push(format!("page: label {i}"));
        }
        for (j, other) in labels.iter().enumerate().skip(i + 1) {
            if other.is_some_and(|other| other.meets(label)) {
                out.push(format!("labels: {i} and {j}"));
            }
        }
        let room = Rect {
            left: label.left - 9.5,
            top: label.top - 9.5,
            right: label.right + 9.5,
            bottom: label.bottom + 9.5,
        };
        let legs = layout.lines[i].points.windows(2);
        if !legs
            .into_iter()
            .any(|leg| room.is_cut(&Rect::leg(leg[0], leg[1])))
        {
            out.push(format!("lost: label {i} is not beside its line"));
        }
        for (j, other) in boxes.iter().enumerate() {
            if other.meets(label) {
                out.push(format!("labels: {i} and box {j}"));
            }
        }
    }
    let sizes = graph.groups.iter().map(|group| group.title);
    let titles: Vec<Option<Rect>> = sizes
        .zip(&layout.titles)
        .map(|(size, at)| Some(Rect::middle((*at)?, size?)))
        .collect();
    for (g, title) in titles.iter().enumerate() {
        if title.is_some_and(|title| !groups[g].has(&title)) {
            out.push(format!("titles: the one of group {g} is out of it"));
        }
    }
    let place = |item: Item| match item {
        Item::Box(i) => boxes[i],
        Item::Group(g) => groups[g],
    };
    for (i, (route, line)) in layout.lines.iter().zip(&graph.lines).enumerate() {
        let points = &route.points;
        let (Some(&first), Some(&last)) = (points.first(), points.last()) else {
            out.push(format!("ends: line {i} has no point"));
            continue;
        };
        if !place(line.from).has_on_border(first) || !place(line.to).has_on_border(last) {
            out.push(format!("ends: line {i}"));
        }
        let mut around = groups_around(graph, line.from);
        around.extend(groups_around(graph, line.to));
        for pair in points.windows(2) {
            let leg = Rect::leg(pair[0], pair[1]);
            let square = leg.right - leg.left < 0.02 || leg.bottom - leg.top < 0.02;
            if graph.routing == Routing::Square && !square {
                out.push(format!("square: line {i} at {:?}", pair[0]));
            }
            if !page.has(&leg) {
                out.push(format!("page: line {i}"));
            }
            if graph.routing != Routing::Square {
                continue;
            }
            for (j, rect) in boxes.iter().enumerate() {
                if rect.is_cut(&leg) {
                    out.push(format!("through: line {i} and box {j}"));
                }
            }
            for (g, rect) in groups.iter().enumerate() {
                let own = [line.from, line.to].contains(&Item::Group(g));
                if !own && !around.contains(&g) && rect.is_cut(&leg) {
                    out.push(format!("through: line {i} and group {g}"));
                }
            }
            for (j, label) in labels.iter().enumerate() {
                if label.is_some_and(|label| label.is_cut(&leg)) {
                    out.push(format!("words: line {i} and label {j}"));
                }
            }
            for (g, title) in titles.iter().enumerate() {
                // A line right under a title underlines it.
                let room = title.map(|title| Rect {
                    top: title.top - 3.5,
                    bottom: title.bottom + 3.5,
                    ..title
                });
                if room.is_some_and(|room| room.is_cut(&leg)) {
                    out.push(format!("titles: line {i} and the one of group {g}"));
                }
            }
        }
    }
    out.extend(along(graph, layout));
    out
}

/// The lines that run on each other, for more than an arrowhead. Lines
/// that meet at the point of a decision may.
fn along(graph: &Graph, layout: &Layout) -> Vec<String> {
    let points = |i: usize| {
        let ends = [graph.lines[i].from, graph.lines[i].to];
        ends.map(|item| matches!(item, Item::Box(b) if graph.boxes[b].decision).then_some(item))
    };
    let mut out = Vec::new();
    for (i, a) in layout.lines.iter().enumerate() {
        for (j, b) in layout.lines.iter().enumerate().skip(i + 1) {
            if points(i)
                .iter()
                .flatten()
                .any(|&item| points(j).contains(&Some(item)))
            {
                continue;
            }
            let mut shared = 0.0f32;
            for p in a.points.windows(2) {
                for q in b.points.windows(2) {
                    let (p, q) = (Rect::leg(p[0], p[1]), Rect::leg(q[0], q[1]));
                    let level = (p.bottom - p.top).max(q.bottom - q.top) < 0.02
                        && (p.top - q.top).abs() < 2.0;
                    let upright = (p.right - p.left).max(q.right - q.left) < 0.02
                        && (p.left - q.left).abs() < 2.0;
                    if level {
                        shared = shared.max(p.right.min(q.right) - p.left.max(q.left));
                    }
                    if upright {
                        shared = shared.max(p.bottom.min(q.bottom) - p.top.max(q.top));
                    }
                }
            }
            if shared > 12.0 {
                out.push(format!("along: line {i} and line {j} for {shared}"));
            }
        }
    }
    out
}

/// Draws a layout with plain boxes, to be looked at.
fn picture(graph: &Graph, layout: &Layout) -> String {
    let (w, h) = (layout.width + 40.0, layout.height + 40.0);
    let mut out = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{w}' height='{h}' viewBox='-20 -20 {w} {h}'>\
         <rect x='-20' y='-20' width='{w}' height='{h}' fill='#2e3440'/>\n"
    );
    for (place, title) in layout.groups.iter().zip(&layout.titles) {
        let Place {
            x,
            y,
            width,
            height,
        } = place;
        writeln!(out, "<rect x='{x}' y='{y}' width='{width}' height='{height}' rx='8' fill='#353c4a' stroke='#434c5e'/>").unwrap();
        let _ = title;
    }
    for (place, title) in graph.groups.iter().zip(&layout.titles) {
        if let (Some((w, h)), Some((x, y))) = (place.title, title) {
            let (x, y) = (f64::from(*x) - w / 2.0, f64::from(*y) - h / 2.0);
            writeln!(
                out,
                "<rect x='{x}' y='{y}' width='{w}' height='{h}' fill='#8fbcbb' opacity='0.5'/>"
            )
            .unwrap();
        }
    }
    for (place, b) in layout.boxes.iter().zip(&graph.boxes) {
        let Place {
            x,
            y,
            width: w,
            height: h,
        } = *place;
        if b.decision {
            let (mx, my) = (x + w / 2.0, y + h / 2.0);
            writeln!(out, "<path d='M{x} {my}L{mx} {y}L{} {my}L{mx} {}Z' fill='#3b4252' stroke='#81a1c1' stroke-width='1.5'/>", x + w, y + h).unwrap();
        } else {
            writeln!(out, "<rect x='{x}' y='{y}' width='{w}' height='{h}' rx='5' fill='#3b4252' stroke='#81a1c1' stroke-width='1.5'/>").unwrap();
        }
    }
    for (route, line) in layout.lines.iter().zip(&graph.lines) {
        writeln!(
            out,
            "<path d='{}' fill='none' stroke='#7b88a1' stroke-width='2'/>",
            rounded(&route.points)
        )
        .unwrap();
        if let [.., a, b] = route.points[..] {
            if line.arrows.1 {
                let size = (a.0 - b.0).hypot(a.1 - b.1).max(0.01);
                let (ux, uy) = ((a.0 - b.0) / size * 8.0, (a.1 - b.1) / size * 8.0);
                writeln!(
                    out,
                    "<path d='M{} {}L{} {}L{} {}Z' fill='#7b88a1'/>",
                    b.0,
                    b.1,
                    b.0 + ux + uy / 2.0,
                    b.1 + uy - ux / 2.0,
                    b.0 + ux - uy / 2.0,
                    b.1 + uy + ux / 2.0
                )
                .unwrap();
            }
        }
        if let (Some((x, y)), Some((w, h))) = (route.label, line.label) {
            let (x, y) = (f64::from(x) - w / 2.0, f64::from(y) - h / 2.0);
            writeln!(out, "<rect x='{x}' y='{y}' width='{w}' height='{h}' rx='3' fill='#d8dee9' opacity='0.45'/>").unwrap();
        }
    }
    out.push_str("</svg>\n");
    out
}

/// A line with round corners.
fn rounded(points: &[(f32, f32)]) -> String {
    let mut out = String::new();
    for (k, &(x, y)) in points.iter().enumerate() {
        if k == 0 {
            write!(out, "M{x} {y}").unwrap();
        } else if k + 1 == points.len() {
            write!(out, "L{x} {y}").unwrap();
        } else {
            let (a, c) = (points[k - 1], points[k + 1]);
            let (before, after) = ((x - a.0).hypot(y - a.1), (c.0 - x).hypot(c.1 - y));
            let r = 8.0f32.min(before / 2.0).min(after / 2.0);
            let (p, q) = (r / before.max(0.01), r / after.max(0.01));
            write!(
                out,
                "L{} {}Q{x} {y} {} {}",
                x + (a.0 - x) * p,
                y + (a.1 - y) * p,
                x + (c.0 - x) * q,
                y + (c.1 - y) * q
            )
            .unwrap();
        }
    }
    out
}

/// Draws the graphs of a folder: `GRAPHS` names it, and each `.txt` file
/// gets an `.svg` beside it.
#[test]
#[ignore]
fn pictures_of_a_folder() {
    let folder = std::env::var("GRAPHS").expect("GRAPHS names the folder");
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "txt") {
            let graph = graph(&std::fs::read_to_string(&path).unwrap());
            let layout = places(&graph);
            println!("{}: {:?}", path.display(), faults(&graph, &layout));
            std::fs::write(path.with_extension("svg"), picture(&graph, &layout)).unwrap();
        }
    }
}

/// Random numbers that are the same at each run.
struct Random(u64);

impl Random {
    /// A number under `n`.
    fn under(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }

    /// True `n` times out of a hundred.
    fn often(&mut self, n: usize) -> bool {
        self.under(100) < n
    }
}

/// A graph as an author could write it: a few boxes, most of them joined
/// to one that is near, in groups or not.
fn random_graph(seed: u64, most: usize) -> Graph {
    let mut r = Random(seed.wrapping_mul(0x1234_5678_9abc_def1));
    let dirs = [Dir::TB, Dir::TB, Dir::LR, Dir::BT, Dir::RL];
    let mut graph = Graph {
        dir: dirs[r.under(5)],
        routing: match seed % 10 {
            8 => Routing::Curved,
            9 => Routing::Straight,
            _ => Routing::Square,
        },
        ..Graph::default()
    };
    let groups = if r.often(60) { r.under(4) } else { 0 };
    for g in 0..groups {
        graph.groups.push(Group {
            group: (g > 0 && r.often(35)).then(|| r.under(g)),
            title: r.often(85).then(|| (20.0 + r.under(130) as f64, 17.0)),
            dir: r.often(30).then(|| dirs[r.under(5)]),
        });
    }
    let boxes = (2 + r.under(most)).max(groups);
    for b in 0..boxes {
        let decision = r.often(18);
        // Each group has a box: a flowchart draws an empty one as a box.
        let group = if b < groups {
            Some(b)
        } else {
            (groups > 0 && r.often(65)).then(|| r.under(groups))
        };
        graph.boxes.push(Boxed {
            width: 30.0 + r.under(150) as f64,
            height: if decision { 50.0 } else { 32.0 } + r.under(50) as f64,
            group,
            clear: (CORNER, CORNER),
            grows: (true, true),
            decision,
        });
    }
    let lines = boxes - 1 + r.under(boxes / 2 + 2);
    for l in 0..lines {
        let to = if l + 1 < boxes { l + 1 } else { r.under(boxes) };
        let from = if r.often(70) {
            to.saturating_sub(1 + r.under(3))
        } else {
            r.under(boxes)
        };
        let (mut from, mut to) = (Item::Box(from), Item::Box(to));
        if groups > 0 && r.often(8) {
            from = Item::Group(r.under(groups));
        }
        if groups > 0 && r.often(8) {
            to = Item::Group(r.under(groups));
        }
        if r.often(15) {
            (from, to) = (to, from);
        }
        graph.lines.push(Line {
            from,
            to,
            length: if r.often(12) { 2 + r.under(2) } else { 1 },
            label: r.often(35).then(|| (10.0 + r.under(110) as f64, 17.0)),
            arrows: (r.often(6), r.often(90)),
        });
    }
    graph
}

/// Lays out random graphs and counts the rules that are broken. `SEEDS`
/// is how many, and `OUT` a folder for the smallest graph of each fault.
#[test]
#[ignore]
fn many_random_graphs() {
    let number =
        |name: &str, usual: u64| std::env::var(name).map_or(usual, |value| value.parse().unwrap());
    let seeds = number("SEEDS", 20_000);
    let mut found: HashMap<String, (usize, usize, Graph, String)> = HashMap::new();
    for seed in number("FROM", 0)..number("FROM", 0) + seeds {
        let graph = random_graph(seed, number("BOXES", 12) as usize);
        let layout = places(&graph);
        assert_eq!(layout, places(&graph), "seed {seed} is not the same twice");
        let size = graph.boxes.len() + graph.lines.len() + 2 * graph.groups.len();
        let mut seen: Vec<String> = Vec::new();
        for fault in faults(&graph, &layout) {
            let rule = fault.split(':').next().unwrap().to_string();
            if seen.contains(&rule) {
                continue;
            }
            seen.push(rule.clone());
            let entry = found
                .entry(rule)
                .or_insert((0, usize::MAX, graph.clone(), String::new()));
            entry.0 += 1;
            if size < entry.1 {
                *entry = (
                    entry.0,
                    size,
                    graph.clone(),
                    format!("{fault} (seed {seed})"),
                );
            }
        }
    }
    let mut list: Vec<_> = found.into_iter().collect();
    list.sort_by_key(|(_, (count, ..))| usize::MAX - count);
    for (rule, (count, _, graph, fault)) in list {
        println!("{count:6} of {seeds} {fault}");
        if let Ok(folder) = std::env::var("OUT") {
            std::fs::write(format!("{folder}/{rule}.txt"), text_of(&graph)).unwrap();
        }
    }
}

/// Writes random graphs as text in a folder, to be drawn.
#[test]
#[ignore]
fn random_graphs_as_text() {
    let folder = std::env::var("GRAPHS").expect("GRAPHS names the folder");
    for seed in std::env::var("PICK").unwrap().split(',') {
        let graph = random_graph(seed.parse().unwrap(), 12);
        std::fs::write(format!("{folder}/s{seed}.txt"), text_of(&graph)).unwrap();
    }
}

/// The time of the graphs that cost the most, at the number of lines that
/// `LINES` gives.
#[test]
#[ignore]
fn time_of_the_largest() {
    let lines: usize = std::env::var("LINES").map_or(500, |value| value.parse().unwrap());
    let plain = Boxed {
        width: 100.0,
        height: 40.0,
        group: None,
        clear: (CORNER, CORNER),
        grows: (true, true),
        decision: false,
    };
    let join = |from: usize, to: usize| Line {
        from: Item::Box(from),
        to: Item::Box(to),
        length: 1,
        label: (to % 3 == 0).then_some((40.0, 17.0)),
        arrows: (false, true),
    };
    let of = |boxes: usize, pairs: Vec<(usize, usize)>| Graph {
        boxes: vec![plain.clone(); boxes],
        lines: pairs.into_iter().map(|(a, b)| join(a, b)).collect(),
        ..Graph::default()
    };
    let mut r = Random(7);
    let few = (lines / 4).max(4);
    let root = (lines as f64).sqrt() as usize + 1;
    let mut deep = of(lines + 1, (0..lines).map(|i| (i, i + 1)).collect());
    for g in 0..lines.min(200) {
        deep.groups.push(Group {
            group: g.checked_sub(1),
            title: Some((60.0, 17.0)),
            dir: None,
        });
        deep.boxes[g].group = Some(g);
    }
    let mut through = deep.clone();
    for (i, line) in through.lines.iter_mut().enumerate() {
        line.from = Item::Box(lines);
        line.to = Item::Box(i % 200.min(lines));
    }
    let mut wide = of(
        lines + 1,
        (0..lines).map(|i| (r.under(i + 1), i + 1)).collect(),
    );
    for g in 0..lines / 5 {
        wide.groups.push(Group::default());
        for b in 0..5 {
            wide.boxes[g * 5 + b].group = Some(g);
        }
    }
    let mut decisions = of(
        lines / 2 + 2,
        (0..lines).map(|i| (i / 2, i / 2 + 1 + i % 2)).collect(),
    );
    decisions.boxes.iter_mut().for_each(|b| b.decision = true);
    let back = (0..lines).map(|i| {
        if i % 2 == 0 {
            (i / 2, i / 2 + 1)
        } else {
            (i / 2 + 1, i / 4)
        }
    });
    let graphs = [
        (
            "chain",
            of(lines + 1, (0..lines).map(|i| (i, i + 1)).collect()),
        ),
        (
            "star",
            of(lines + 1, (0..lines).map(|i| (0, i + 1)).collect()),
        ),
        ("alone", of(lines, Vec::new())),
        (
            "dense",
            of(
                few,
                (0..lines).map(|_| (r.under(few), r.under(few))).collect(),
            ),
        ),
        (
            "all to all",
            of(
                2 * root,
                (0..lines).map(|i| (i / root, root + i % root)).collect(),
            ),
        ),
        (
            "tree",
            of(lines + 1, (0..lines).map(|i| (i / 2, i + 1)).collect()),
        ),
        (
            "fan of a chain",
            of(
                lines / 2 + 1,
                (0..lines)
                    .map(|i| {
                        if i % 2 == 0 {
                            (i / 2, i / 2 + 1)
                        } else {
                            (0, i / 2 + 1)
                        }
                    })
                    .collect(),
            ),
        ),
        ("back", of(lines / 2 + 2, back.collect())),
        ("decisions", decisions),
        ("deep groups", deep),
        ("through groups", through),
        ("many groups", wide),
    ];
    for (name, graph) in graphs {
        let start = std::time::Instant::now();
        let layout = places(&graph);
        let time = start.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{lines:5} {name:15} {time:8.1} ms, {} x {}",
            layout.width, layout.height
        );
    }
}

#[test]
fn a_graph_is_read_and_written() {
    let text = "LR\nbox b0 80 40 in g0\nchoice b1 90 60\ngroup g0 50 TB\nb0 -> b1 30\nb1 <-- g0\n";
    assert_eq!(text_of(&graph(text)), text);
}

/// A flowchart: a decision with a line back, one in a group, and a line
/// back from the last box.
const FLOW: &str = "\
TB
box dusk 90 34
box watch 150 40
choice ring 150 80
group g 96
choice seen 150 80 in g
box runbook 150 40 in g
box trace 150 40 in g
box fix 150 40 in g
box log 126 60
box dawn 90 34
dusk -> watch
watch -> ring
ring -> watch 14
ring -> seen 20
seen -> runbook 20
seen -> trace 14
trace -> fix
runbook -> log
fix -> log
log -> watch 62
log -> dawn 58
";

/// Some states: a loop, a small decision, a group that goes
/// across in a graph that goes down.
const STATES: &str = "\
TB
box start 14 14
box ringing 80 36
box answered 80 36
choice c 16 16
box onrun 90 36
group repair 64 LR
box s2 14 14 in repair
box tracing 56 36 in repair
box fixing 50 36 in repair
box e2 14 14 in repair
box fork 140 5
box writing 80 36
box testing 80 36
box join 140 5
box closed 80 36
box end 14 14
start -> ringing
ringing -> ringing 76
ringing -> answered 84
answered -> c
c -> onrun 54
c -> repair 20
s2 -> tracing
tracing -> fixing 58
fixing -> tracing 60
fixing -> e2
onrun -> fork
repair -> fork
fork -> writing
fork -> testing
writing -> join
testing -> join
join -> closed
closed -> end
";

/// Lays out a graph written as text, and checks that no rule is broken.
fn drawn(text: &str) -> (Graph, Layout) {
    let graph = graph(text);
    let layout = places(&graph);
    assert_eq!(faults(&graph, &layout), Vec::<String>::new(), "{text}");
    (graph, layout)
}

fn middle(place: &Place) -> (f32, f32) {
    (place.x + place.width / 2.0, place.y + place.height / 2.0)
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.6
}

/// The side of its box that a line starts at, or ends at: its place from
/// the middle of the box, as parts of the half of it.
fn side(place: &Place, (x, y): (f32, f32)) -> &'static str {
    let (mx, my) = middle(place);
    let (dx, dy) = ((x - mx) / place.width * 2.0, (y - my) / place.height * 2.0);
    match (dx, dy) {
        _ if near(dx, -1.0) && dy.abs() < 0.9 => "left",
        _ if near(dx, 1.0) && dy.abs() < 0.9 => "right",
        _ if dy < 0.0 => "top",
        _ => "bottom",
    }
}

fn start(layout: &Layout, line: usize, b: usize) -> &'static str {
    side(&layout.boxes[b], layout.lines[line].points[0])
}

fn end(layout: &Layout, line: usize, b: usize) -> &'static str {
    side(&layout.boxes[b], *layout.lines[line].points.last().unwrap())
}

/// The title of a group is at its left, and a line that goes through that
/// place moves it.
#[test]
fn a_title_is_clear_of_the_lines() {
    let (_, layout) = drawn("TB\nbox a\ngroup g 20\nbox b 120 40 in g\na -> b\n");
    assert!(near(
        layout.titles[0].unwrap().0 - layout.groups[0].x,
        20.0 + 10.0
    ));
    let text =
        "TB\nbox a 60\nbox b 60\ngroup g 50\nbox c 60 40 in g\nbox d 60 40 in g\na -> c\nb -> d\n";
    let (_, layout) = drawn(text);
    let x = layout.titles[0].unwrap().0;
    for line in &layout.lines {
        let at = line.points.last().unwrap().0;
        assert!(
            (at - x).abs() >= 25.0 + 5.9,
            "a line at {at} and a title at {x}"
        );
    }
    assert!(x > layout.groups[0].x + 46.0);
}

/// A group has room for its title beside the lines that enter it, on the
/// side where that takes the least. Without such a line its width is the
/// one of its title.
#[test]
fn a_group_has_room_for_its_title_beside_a_line() {
    let (_, alone) = drawn("TB\ngroup g 200\nbox b 60 40 in g\n");
    assert!(near(alone.groups[0].width, 240.0));
    for text in [
        "TB\nbox a\ngroup g 200\nbox b 60 40 in g\na -> b\n",
        "BT\nbox a\ngroup g 200\nbox b 60 40 in g\nb -> a\n",
        "TB\nbox a\ngroup o 150\ngroup g 200 in o\nbox b 60 40 in g\na -> b\n",
        "TB\nbox a\nbox c\ngroup g 200\nbox b 60 40 in g\nbox d 60 40 in g\na -> b\nc -> d\n",
    ] {
        let (graph, layout) = drawn(text);
        assert_eq!(faults(&graph, &layout), Vec::<String>::new(), "{text}");
        let (x, y) = layout.titles.last().unwrap().unwrap();
        let legs = layout.lines.iter().flat_map(|line| line.points.windows(2));
        let beside = legs.filter(|leg| (leg[0].1 - y) * (leg[1].1 - y) < 0.0);
        let clear: Vec<f32> = beside.map(|leg| (leg[0].0 - x).abs() - 100.0).collect();
        assert!(!clear.is_empty(), "{text}");
        assert!(clear.iter().all(|&room| room > 5.9), "{text}: {clear:?}");
        let group = layout.groups.last().unwrap();
        assert!(
            f64::from(group.width) < 200.0 + 150.0 + 2.0 * 20.0,
            "{text}"
        );
    }
}

/// A line between a group and something in it runs in the group, and so
/// does its label.
#[test]
fn a_line_from_a_group_to_its_own_box_is_in_the_group() {
    let (graph, layout) =
        drawn("TB\ngroup g 60\nbox a 80 40 in g\nbox b 80 40 in g\na -> b\ng -> b 40\n");
    let group = Rect::of(&layout.groups[0]);
    let line = &layout.lines[1];
    assert!(near(line.points[0].1, group.top));
    assert!(line
        .points
        .windows(2)
        .all(|leg| group.has(&Rect::leg(leg[0], leg[1]))));
    assert!(group.has(&Rect::middle(
        line.label.unwrap(),
        graph.lines[1].label.unwrap()
    )));
    assert_eq!(end(&layout, 1, 1), "top");
}

/// A loop takes room on its side only, and its label is outside it.
#[test]
fn a_loop_takes_the_room_of_one_side() {
    let (_, layout) = drawn("TB\nbox a\nbox b\na -> a 50\na -> b\n");
    assert_eq!((layout.boxes[0].x, layout.boxes[1].x), (0.0, 0.0));
    assert_eq!(
        (start(&layout, 0, 0), end(&layout, 0, 0)),
        ("right", "right")
    );
    assert!(near(layout.width, 100.0 + 28.0 + 8.0 + 50.0 + 8.0));
    let (_, layout) =
        drawn("TB\nbox top\nbox a\nbox b\nbox c\ntop -> a\ntop -> b\ntop -> c\nb -> b 50\n");
    let [a, b, c] = [1, 2, 3].map(|i| layout.boxes[i].x);
    assert!(near(b - a, 140.0) && near(c - b, 140.0 + 28.0 + 66.0));
    let (_, layout) = drawn("LR\nbox a 60 40\nbox b\na -> a 90\na -> b\n");
    assert_eq!(
        (start(&layout, 0, 0), end(&layout, 0, 0)),
        ("bottom", "bottom")
    );
}

/// Several loops of a box are on its two sides, and none is on another.
#[test]
fn each_loop_has_its_own_place() {
    let text = "TB\nbox a 100 60\na -> a 20\na -> a 30\na -> a 40\na -> a\n";
    let (_, layout) = drawn(text);
    let sides = [0, 1, 2, 3].map(|line| start(&layout, line, 0));
    assert_eq!(sides, ["right", "left", "right", "left"]);
    drawn("LR\nbox a 100 60\na -> a 20\na -> a 30\na -> a 40\na -> a\n");
    // A loop goes around the label of the one inside it.
    drawn("LR\nbox a 200 60\na -> a 60\na -> a 60\na -> a 60\na -> a 60\n");
}

/// What nothing leads to is first, whatever box was written first.
#[test]
fn a_cycle_is_cut_from_what_leads_to_it() {
    let (_, layout) = drawn("TB\nbox c\nbox b\nbox a\nb -> c\nc -> b\na -> b\n");
    let [c, b, a] = [0, 1, 2].map(|i| layout.boxes[i].y);
    assert!(a < b && b < c);
}

/// A label is midway along the part of its line that the arrowhead leaves.
#[test]
fn a_label_is_in_the_middle_of_the_line_that_shows() {
    for (text, shift) in [("a -> b 40", -4.0), ("a <- b 40", 4.0), ("a -- b 40", 0.0)] {
        let (_, layout) = drawn(&format!("TB\nbox a\nbox b\n{text}\n"));
        let [a, b] = [0, 1].map(|i| &layout.boxes[i]);
        let half = (a.y + a.height + b.y) / 2.0;
        assert!(
            near(layout.lines[0].label.unwrap().1, half + shift),
            "{text}"
        );
    }
}

/// The box before a group is in line with what it leads to in the group,
/// not with the middle of the group.
#[test]
fn the_bends_to_a_group_are_in_line_with_what_they_lead_to() {
    let text = "LR\nbox b0 159 73 in g\nchoice b1 177 82\ngroup g 46\nb0 -- b1\nb1 -> b0\n";
    let (_, layout) = drawn(text);
    assert_eq!(layout.lines[0].points.len(), 2);
}

/// The end of a line on the border of a group moves along it to take a
/// step away.
#[test]
fn a_line_to_a_group_has_no_step() {
    let text = "BT\nchoice b0 154 68 in g\nbox b1 150 55\nbox b2 175 68 in g\nbox b3 86 35 in g\n\
                group g 60 TB\nb1 -> g\nb0 -> b2 33\nb1 -> b3 69\n";
    let (_, layout) = drawn(text);
    assert!(layout.lines.iter().all(|line| line.points.len() == 2));
}

/// A line leaves the side of a box by a run long enough to be seen.
#[test]
fn a_line_runs_out_of_a_side_before_it_turns() {
    let text = "RL\nchoice b0 99 79 in g\nchoice b1 78 73\ngroup g TB\nb0 --> b1\nb0 -> g 61\n";
    let (_, layout) = drawn(text);
    assert_eq!(start(&layout, 0, 0), "top");
    let points = &layout.lines[0].points;
    assert!(points[0].1 - points[1].1 >= 16.0, "{points:?}");
}

/// Two lines of a box that cross right beside it are seen to cross, so the
/// sides are chosen without that crossing.
#[test]
fn a_crossing_beside_a_box_counts() {
    let text = "TB\nchoice b0 147 80 in g\nchoice b1 70 67\nbox b2 80 48\ngroup g 48\n\
                b0 --> b1\nb0 --> b2\nb0 -> b2 98\n";
    let (_, layout) = drawn(text);
    let sides = [0, 1, 2].map(|line| start(&layout, line, 0));
    assert_eq!(sides, ["left", "bottom", "right"]);
}

/// The boxes that a decision leads to are under its lines, and apart only
/// as much as that needs.
#[test]
fn the_branches_of_a_decision_go_straight_down() {
    for (dir, width, height) in [("TB", 160, 60), ("LR", 60, 160)] {
        let text = format!(
            "{dir}\nbox s\nchoice d {width} {height}\nbox a 40 40\nbox b 70 70\nbox e\n\
             s -> d\nd -> a 24\nd -> b 20\na -> e\nb -> e\n"
        );
        let (_, layout) = drawn(&text);
        assert!(
            [1, 2]
                .iter()
                .all(|&line| layout.lines[line].points.len() == 3),
            "{dir}"
        );
        let [a, b] = [2, 3].map(|i| middle(&layout.boxes[i]));
        let apart = if dir == "TB" { b.0 - a.0 } else { b.1 - a.1 };
        assert!(near(apart, 160.0 + 2.0 * 24.0), "{apart}");
    }
    // Wide boxes have the usual room.
    let (_, layout) = drawn("TB\nchoice d 60 40\nbox a 200\nbox b 200\nd -> a\nd -> b\n");
    assert!(near(layout.boxes[2].x - layout.boxes[1].x, 240.0));
}

/// Lines that turn on several levels leave the room of the arrowheads over
/// the usual one, on the side that has them.
#[test]
fn the_last_turn_is_clear_of_the_arrowhead() {
    let fan = |arrow: &str| {
        let mut text = "TB\nbox a 60\n".to_string();
        for i in 0..6 {
            text += &format!("box b{i}\na {arrow} b{i}\n");
        }
        let (_, layout) = drawn(&text);
        let ends = layout.lines.iter().map(|line| {
            let points = &line.points;
            (points[1].1 - points[0].1, points[3].1 - points[2].1)
        });
        ends.fold((f32::INFINITY, f32::INFINITY), |a, b| {
            (a.0.min(b.0), a.1.min(b.1))
        })
    };
    assert_eq!(fan("->"), (18.0, 26.0));
    assert_eq!(fan("<-"), (26.0, 18.0));
    assert_eq!(fan("<>"), (26.0, 26.0));
    assert_eq!(fan("--"), (18.0, 18.0));
}

/// A label is beside its line: on its right, or above it when the graph
/// goes across.
#[test]
fn a_label_is_beside_its_line() {
    let (_, layout) = drawn("TB\nbox a\nbox b\na -> b 40\n");
    let line = &layout.lines[0];
    assert!(near(line.label.unwrap().0 - 20.0, line.points[0].0 + 8.0));
    let (_, layout) = drawn("LR\nbox a\nbox b\na -> b 40\n");
    let line = &layout.lines[0];
    assert!(near(line.label.unwrap().1 + 8.5, line.points[0].1 - 4.0));
}

/// Of two lines between the same boxes, each has its label on the outside.
#[test]
fn two_lines_between_two_boxes_have_their_labels_outside() {
    for dir in ["TB", "LR"] {
        let (_, layout) = drawn(&format!("{dir}\nbox a\nbox b\na -> b 40\nb -> a 40\n"));
        let across = |(x, y): (f32, f32)| if dir == "TB" { x } else { y };
        let [one, two] = [0, 1].map(|line| across(layout.lines[line].points[0]));
        let [first, second] = [0, 1].map(|line| across(layout.lines[line].label.unwrap()));
        assert_eq!(
            layout.lines.iter().map(|line| line.points.len()).max(),
            Some(2)
        );
        assert!((one - two).abs() >= 8.0);
        assert!(
            (first < one) == (one < two) && (second > two) == (two > one),
            "{dir}"
        );
    }
}

/// One line leaves a decision by its end, two by its sides, three by both.
#[test]
fn a_decision_uses_its_sides() {
    let of = |lines: usize| {
        let mut text = "TB\nchoice d 100 60\n".to_string();
        for i in 0..lines {
            text += &format!("box b{i}\nd -> b{i}\n");
        }
        let (_, layout) = drawn(&text);
        let mut sides: Vec<_> = (0..lines).map(|line| start(&layout, line, 0)).collect();
        sides.sort_unstable();
        sides
    };
    assert_eq!(of(1), ["bottom"]);
    assert_eq!(of(2), ["left", "right"]);
    assert_eq!(of(3), ["bottom", "left", "right"]);
}

/// The line of a decision to the next box goes straight on, and the one
/// that skips that box goes around it.
#[test]
fn a_decision_that_skips_a_box_goes_around_it() {
    for (dir, on, sides) in [
        ("TB", "bottom", ["left", "right"]),
        ("LR", "right", ["top", "bottom"]),
    ] {
        let text = format!("{dir}\nchoice d 100 60\nbox a\nbox b\nd -> a 20\nd -> b 20\na -> b\n");
        let (_, layout) = drawn(&text);
        assert_eq!(start(&layout, 0, 0), on);
        assert!(sides.contains(&start(&layout, 1, 0)));
        assert_eq!(layout.lines[0].points.len(), 2);
    }
}

/// A line that goes back leaves and arrives by the same side, and what is
/// between its ends stays in line.
#[test]
fn a_line_that_goes_back_uses_the_sides() {
    let (_, layout) = drawn("TB\nbox a\nbox b\nbox c\na -> b\nb -> c\nc -> a 30\n");
    assert_eq!(start(&layout, 2, 2), end(&layout, 2, 0));
    assert!(["left", "right"].contains(&start(&layout, 2, 2)));
    assert_eq!(layout.lines[2].points.len(), 4);
    assert!(layout.boxes.iter().all(|b| b.x == layout.boxes[0].x));
    let (_, layout) = drawn("LR\nbox a\nbox b\nbox c\na -> b\nb -> c\nc -> a 30\n");
    assert_eq!(start(&layout, 2, 2), end(&layout, 2, 0));
    assert!(["top", "bottom"].contains(&start(&layout, 2, 2)));
}

/// The sides of the boxes are used only where no more lines cross.
#[test]
fn the_sides_add_no_crossing() {
    let mut used = [0, 0];
    for seed in 0..400 {
        let graph = random_graph(seed, 16);
        if graph.routing != Routing::Square {
            continue;
        }
        let mut work = Work::of(&graph);
        let best = work.best();
        let plain = work.run(&Plan::new(&graph, &work.nodes, None));
        assert!(
            work.crossings(&best) <= work.crossings(&plain),
            "seed {seed}"
        );
        let plan = Plan::new(&graph, &plain.nodes, Some((&plain.edges, Uses::ALL)));
        if !plan.is_plain() {
            let all = work.run(&plan);
            used[usize::from(work.crossings(&all) > work.crossings(&plain))] += 1;
        }
    }
    // Both ways are in these graphs.
    assert!(used[0] > 50 && used[1] > 5, "{used:?}");
}

/// A small box grows until its lines are 8 apart, and stops at 200.
#[test]
fn a_box_grows_for_its_lines() {
    let width = |lines: usize, kind: &str, width: f32| {
        let mut text = format!("TB\n{kind} a {width} 40\n");
        for i in 0..lines {
            text += &format!("box b{i} 30\na -> b{i}\n");
        }
        places(&graph(&text)).boxes[0].width
    };
    assert_eq!(width(2, "box", 30.0), 30.0);
    assert_eq!(width(8, "box", 30.0), 7.0 * 8.0 + 16.0);
    assert_eq!(width(60, "box", 30.0), 200.0);
    assert_eq!(width(60, "box", 260.0), 260.0);
    assert_eq!(width(8, "choice", 60.0), 60.0);
}

/// The lines of a round box meet it near its middle, and it keeps its
/// size.
#[test]
fn a_shape_says_where_its_lines_meet_it() {
    for (dir, size) in [(Dir::TB, (100.0, 60.0)), (Dir::LR, (60.0, 100.0))] {
        let mut text = "TB\nbox a 100 60\n".to_string();
        for i in 0..9 {
            text += &format!("box b{i} 30\na -> b{i}\n");
        }
        let mut graph = graph(&text);
        graph.dir = dir;
        graph.boxes[0].width = size.0;
        graph.boxes[0].height = size.1;
        graph.boxes[0].clear = (30.0, 30.0);
        graph.boxes[0].grows = (false, false);
        let layout = places(&graph);
        let place = layout.boxes[0];
        assert_eq!((f64::from(place.width), f64::from(place.height)), size);
        let (x, y) = middle(&place);
        for line in &layout.lines {
            let (px, py) = line.points[0];
            let off = if dir == Dir::TB { px - x } else { py - y };
            assert!(off.abs() <= 20.1, "{dir:?}: {off}");
        }
        graph.boxes[0].grows = (true, true);
        let place = places(&graph).boxes[0];
        let side = if dir == Dir::TB {
            place.width
        } else {
            place.height
        };
        assert_eq!(side, 8.0 * 8.0 + 60.0, "{dir:?}");
    }
}

/// Separate pieces go to the next row at a fixed width.
#[test]
fn separate_pieces_are_in_rows() {
    let text: String = (0..12)
        .map(|i| format!("box a{i}\nbox b{i}\na{i} -> b{i}\n"))
        .collect();
    let (_, layout) = drawn(&text);
    assert!(layout.width <= 800.0 && layout.width > 600.0);
    let mut rows: Vec<_> = layout.boxes.iter().map(|b| b.y as i32).collect();
    rows.sort_unstable();
    rows.dedup();
    assert_eq!(rows.len(), 4);
}

/// A flowchart and some states, each line on the side of its box where a
/// reader looks for it.
#[test]
fn a_flowchart_and_some_states() {
    let (_, layout) = drawn(FLOW);
    let column = |boxes: &[usize]| {
        boxes
            .iter()
            .all(|&b| near(middle(&layout.boxes[b]).0, middle(&layout.boxes[0]).0))
    };
    assert!(column(&[0, 1, 2, 3, 7, 8]));
    assert_eq!(
        (start(&layout, 2, 2), end(&layout, 2, 1)),
        ("right", "right")
    );
    assert_eq!(
        (start(&layout, 4, 3), start(&layout, 5, 3)),
        ("left", "right")
    );
    assert_eq!(
        (start(&layout, 9, 7), end(&layout, 9, 1)),
        ("right", "right")
    );
    let (_, layout) = drawn(STATES);
    assert_eq!(
        (start(&layout, 4, 3), start(&layout, 5, 3)),
        ("left", "right")
    );
    assert!(near(middle(&layout.boxes[3]).0, middle(&layout.boxes[2]).0));
    let [there, back] = [7, 8].map(|line| layout.lines[line].points.len());
    assert_eq!((there, back), (2, 2));
}

/// Small graphs where little room is left: for an end on its side, for the
/// wide label of a loop, between two lines that are nearly in line, and
/// between two that run together.
#[test]
fn small_graphs_with_a_narrow_place() {
    for text in [
        "RL\nchoice b0 132 88\nchoice b1 71 59\nbox b2 87 57\nbox b3 94 65\n\
         b0 -- b1 24\nb3 -- b2\nb0 -> b3 86\nb1 -> b3\nb0 -> b1 66\nb3 -> b1 49\n",
        "TB\nbox b0 154 52\nbox b1 51 40\nbox b2 129 75\nbox b3 172 63\n\
         b2 -> b1 64\nb0 -> b2\nb1 -> b3\nb2 -> b3 24\nb2 -> b3 96\nb0 -- b1\n",
        "RL\nbox b0 33 44\nchoice b1 156 57\nbox b2 111 64\nbox b3 118 59\nbox b4 137 62\n\
         b0 -> b1 96\nb1 -> b2\nb0 -> b3 26\nb1 -> b4\nb0 -> b0 119\n",
        "RL\nbox b0 107 69 in g0\nbox b1 101 51 in g1\nbox b2 154 51 in g0\nbox b3 144 61 in g0\n\
         group g0 112\ngroup g1 33 TB\n\
         b1 -> b0\nb0 -> b2\nb0 -> b3\nb0 -> g1\nb0 -> g1 47\nb0 <> b1\n",
        "LR\nchoice b0 162 63\nb0 --> b0\nb0 <> b0 12\nb0 -> b0 92\n",
        "LR\nbox b0 131 77\nbox b1 142 63\nb1 -> b1\nb1 -> b1\nb1 -- b1 78\n",
        "LR\nbox b0 150 54 in g0\nchoice b1 109 86 in g1\nbox b2 111 75 in g2\n\
         group g0 138\ngroup g1 in g0\ngroup g2 83 TB in g0\n\
         b2 -> b1 70\nb2 -> b2\nb2 -> b2 94\nb1 -> b2\n",
        "BT\nchoice b0 47 53 in g0\nbox b1 44 81 in g0\ngroup g0 99\n\
         g0 -> g0 45\nb0 -> b1 20\nb1 -- b1 75\n",
        "RL\nbox b0 149 81 in g0\nbox b1 154 42 in g1\nbox b2 35 69 in g1\nbox b3 91 41 in g0\n\
         box b4 142 66 in g1\ngroup g0 145\ngroup g1 41\n\
         b0 -> b1 88\nb0 -> b2 73\nb1 -> b3 80\nb1 -> b4\nb3 -> b2\nb4 -- b3\n",
    ] {
        drawn(text);
    }
}

/// A graph past a limit is not laid out.
#[test]
fn a_graph_has_limits() {
    let limits = Limits {
        lines: 2,
        depth: 2,
        ..Limits::default()
    };
    let fault = |text: &str| lay_out(&graph(text), &limits).err();
    let lines = "box a\nbox b\na -> b\na -> b\n";
    assert_eq!(fault(lines), None);
    let most = 2;
    let count = 3;
    let said = fault(&format!("{lines}a -> b\n"));
    assert_eq!(said, Some(Error::Limit(Limit::Lines { count, most })));
    let groups = "group g\ngroup h in g\nbox a in h\n";
    assert_eq!(fault(groups), None);
    let depth = 3;
    let said = fault("group g\ngroup h in g\ngroup i in h\nbox a in i\n");
    assert_eq!(said, Some(Error::Limit(Limit::Depth { depth, most })));
}

/// A graph with nothing in it, one box, groups that contain each other,
/// and boxes of no size.
#[test]
fn the_smallest_graphs_and_the_broken_ones() {
    assert_eq!(places(&Graph::default()), Layout::default());
    let (_, layout) = drawn("box a 80 30\n");
    assert_eq!((layout.width, layout.height), (80.0, 30.0));
    drawn("group g 40\n");
    let mut round = graph("group g 40\ngroup h 40 in g\nbox a in h\nbox b\na -> b\ng -> h\n");
    round.groups[0].group = Some(1);
    assert_eq!(round.depth(), 2);
    let layout = places(&round);
    assert!(layout.width.is_finite() && layout.height.is_finite());
    places(&graph("box a 0 0\nbox b 0 0\na -> b 0\nb -> a\na -> a\n"));
}

/// The rules hold for graphs that nobody wrote. `many_random_graphs` has
/// more of them. A line can still run along another for a short way, at
/// the border of a small group.
#[test]
fn random_graphs_follow_the_rules() {
    for seed in 0..300 {
        let graph = random_graph(seed, 12);
        let layout = places(&graph);
        let mut faults = faults(&graph, &layout);
        faults.retain(|fault| !fault.starts_with("along"));
        assert_eq!(faults, Vec::<String>::new(), "seed {seed}");
    }
}

/// The places of 340 graphs as one number. The rules above do not see a
/// box that moves and still follows them. A change that is meant to move
/// boxes or lines changes the number: look at some graphs first
/// (`pictures_of_a_folder`).
#[test]
fn the_places_do_not_change_by_accident() {
    let mut sum = 0xcbf2_9ce4_8422_2325_u64;
    let mut add = |x: f32| sum = (sum ^ u64::from(x.to_bits())).wrapping_mul(0x0100_0000_01b3);
    for (seeds, most) in [(0..300, 12), (300..340, 40)] {
        for seed in seeds {
            let layout = places(&random_graph(seed, most));
            add(layout.width);
            add(layout.height);
            for place in layout.boxes.iter().chain(&layout.groups) {
                add(place.x);
                add(place.y);
                add(place.width);
                add(place.height);
            }
            let ends = layout.lines.iter().flat_map(|line| &line.points);
            let labels = layout.lines.iter().filter_map(|line| line.label.as_ref());
            let titles = layout.titles.iter().flatten();
            for (x, y) in ends.chain(labels).chain(titles) {
                add(*x);
                add(*y);
            }
        }
    }
    assert_eq!(
        sum, 0x96a3_cc14_2c4d_d082,
        "the places are not the same as before"
    );
}
