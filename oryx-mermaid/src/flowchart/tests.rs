//! Whole flowcharts: what each part of a source is in the drawing, and
//! the rules that a random one follows.

use super::layout::{place, Placed};
use super::*;
use crate::measure::{BOLD, REGULAR};
use crate::print::ByCount;
use crate::shape::{Canvas, Drawing, Figure, Label, Outline, Seg, Shape as Drawn};
use crate::shapes::{walk, Frame};

fn chart(source: &str) -> Flowchart {
    match crate::parse::parse(source, &Limits::default()).map(|parsed| parsed.diagram) {
        Ok(crate::parse::Diagram::Flowchart(chart)) => chart,
        other => panic!("{source:?}: {other:?}"),
    }
}

fn drawing(source: &str) -> Drawing {
    let drawn = draw(&chart(source), &ByCount, &Limits::default());
    drawn.unwrap_or_else(|fault| panic!("{source:?}: {fault}"))
}

/// The name of a part of the flowchart.
fn part(ink: crate::shape::Ink) -> &'static str {
    PARTS[usize::from(ink.part)].name
}

fn labels(drawing: &Drawing) -> Vec<&Label> {
    let labels = drawing.shapes.iter().filter_map(|shape| match shape {
        Drawn::Label(label) => Some(label),
        Drawn::Figure(_) => None,
    });
    labels.collect()
}

fn label<'a>(drawing: &'a Drawing, text: &str) -> &'a Label {
    let label = labels(drawing).into_iter().find(|label| label.text == text);
    label.unwrap_or_else(|| panic!("no {text:?} in {:?}", labels(drawing)))
}

/// The figures of a part, by the ink of their fill or of their line.
fn figures<'a>(drawing: &'a Drawing, name: &str) -> Vec<&'a Figure> {
    let figures = drawing.shapes.iter().filter_map(|shape| match shape {
        Drawn::Figure(figure) => Some(figure),
        Drawn::Label(_) => None,
    });
    let ink = |figure: &&Figure| figure.fill.or(figure.line.map(|line| line.ink));
    figures
        .filter(|figure| ink(figure).is_some_and(|ink| part(ink) == name))
        .collect()
}

/// The left, top, right and bottom of the rectangle that a figure is.
fn sides(figure: &Figure) -> [f32; 4] {
    match figure.outline {
        Outline::Rect {
            x,
            y,
            width,
            height,
            ..
        } => [x, y, x + width, y + height],
        _ => panic!("{figure:?} is no rectangle"),
    }
}

fn is_in(label: &Label, [left, top, right, bottom]: [f32; 4]) -> bool {
    label.x >= left && label.x + label.width <= right && label.y > top && label.y < bottom
}

#[test]
fn a_box_has_its_text_and_a_line_has_its_head_and_its_words() {
    let drawing = drawing("flowchart LR\nA[One] -- yes --> B{Two}\n");
    let boxes = figures(&drawing, "box");
    assert_eq!(boxes.len(), 2);
    assert!(is_in(label(&drawing, "One"), sides(boxes[0])));
    let yes = label(&drawing, "yes");
    assert!(part(yes.ink) == "line" && yes.italic && yes.weight == REGULAR);
    // The line and its head, which are drawn before the boxes.
    let lines = figures(&drawing, "line");
    assert!(lines[0].fill.is_none() && lines[1].line.is_none());
    assert!(lines[1].joint.is_some());
    let first = |name: &str| {
        let of = |shape: &Drawn| matches!(shape, Drawn::Figure(figure) if *figure == *figures(&drawing, name)[0]);
        drawing.shapes.iter().position(of).unwrap()
    };
    assert!(first("line") < first("box"));
    // The words are beside a right-angled line, which has no gap.
    assert!(matches!(&lines[0].outline, Outline::Path(segs) if segs.len() == 2));
}

#[test]
fn a_curve_has_a_gap_around_its_words() {
    let config = "---\nconfig:\n  flowchart:\n    curve: basis\n---\n";
    let drawing = drawing(&format!("{config}flowchart LR\nA -- yes --> B\n"));
    let yes = label(&drawing, "yes");
    let Outline::Path(segs) = &figures(&drawing, "line")[0].outline else {
        panic!("the line is no path");
    };
    let end = |seg: &Seg| match *seg {
        Seg::Move { x, .. } | Seg::Line { x, .. } | Seg::Cubic { x, .. } => x,
        Seg::Close => panic!("{segs:?}"),
    };
    let moves = |seg: &&Seg| matches!(seg, Seg::Move { .. });
    assert_eq!(segs.iter().filter(moves).count(), 2, "{segs:?}");
    let second = segs.iter().rposition(|seg| moves(&seg)).unwrap();
    assert!(end(&segs[second - 1]) < yes.x && yes.x + yes.width < end(&segs[second]));
}

#[test]
fn a_group_is_around_its_boxes_and_has_its_title() {
    let source =
        "flowchart TB\nsubgraph out [Outer]\nsubgraph in [Inner]\nA --> B\nend\nC\nend\nD --> in\n";
    let drawing = drawing(source);
    let groups = figures(&drawing, "group");
    assert_eq!(groups.len(), 2);
    // The outer one is drawn first.
    let (outer, inner) = (sides(groups[0]), sides(groups[1]));
    assert!(
        outer[0] < inner[0] && outer[1] < inner[1] && outer[2] > inner[2] && outer[3] > inner[3]
    );
    for name in ["A", "B", "Inner"] {
        assert!(is_in(label(&drawing, name), inner), "{name}");
    }
    for name in ["C", "Outer"] {
        assert!(
            is_in(label(&drawing, name), outer) && !is_in(label(&drawing, name), inner),
            "{name}"
        );
    }
    assert!(!is_in(label(&drawing, "D"), outer));
    let title = label(&drawing, "Outer");
    assert!(title.weight == REGULAR && part(title.ink) == "group");
}

#[test]
fn a_group_with_nothing_in_it_is_a_box() {
    let drawing = drawing("flowchart TB\nsubgraph e [Nothing yet]\nend\nA --> e\n");
    assert!(figures(&drawing, "group").is_empty());
    assert_eq!(figures(&drawing, "box").len(), 2);
    assert_eq!(part(label(&drawing, "Nothing yet").ink), "box");
}

#[test]
fn a_group_in_itself_is_drawn() {
    let source = "flowchart TB\nsubgraph a\nb\nx\nend\nsubgraph b\na\ny\nend\nx --> y\n";
    let drawing = drawing(source);
    assert_eq!(figures(&drawing, "group").len(), 2);
}

#[test]
fn a_text_knows_the_fill_of_the_author_under_it() {
    let source = "flowchart TB
        subgraph g [Group]
        A[Own] -- words --> B[Theme]
        C[Clear]
        D[Faint]
        end
        style g fill:#300
        classDef own fill:#ffe,color:#123,stroke:#456,stroke-width:3px
        class A own
        style C fill:none
        style D fill:#00f,fill-opacity:0.1
        linkStyle 0 stroke:#789,color:#abc\n";
    let drawing = drawing(source);
    let over = |text: &str| label(&drawing, text).over;
    let dark = Some([0x33, 0, 0, 255]);
    assert_eq!(over("Own"), Some([0xff, 0xff, 0xee, 255]));
    assert_eq!(
        label(&drawing, "Own").ink.author,
        Some([0x11, 0x22, 0x33, 255])
    );
    assert_eq!(over("Theme"), None);
    assert_eq!(
        (over("Clear"), over("words"), over("Group")),
        (dark, dark, dark)
    );
    // A fill that hardly shows decides nothing.
    assert_eq!(over("Faint"), None);
    assert_eq!(
        label(&drawing, "words").ink.author,
        Some([0xaa, 0xbb, 0xcc, 255])
    );
    let own = figures(&drawing, "box").into_iter();
    let own = own
        .filter_map(|figure| figure.line)
        .find(|line| line.width == 3.0);
    assert_eq!(own.unwrap().ink.author, Some([0x44, 0x55, 0x66, 255]));
    // The head has the color of its line.
    let gray = Some([0x77, 0x88, 0x99, 255]);
    let lines = figures(&drawing, "line");
    assert_eq!(lines[0].line.unwrap().ink.author, gray);
    assert_eq!(lines[1].fill.unwrap().author, gray);
}

#[test]
fn each_stroke_has_its_width_and_its_dash() {
    let source =
        "flowchart LR\nA --- B\nA ==> C\nA -.- D\nA ~~~ E\nA m@--- F\nm@{ animate: true }\n";
    let drawing = drawing(source);
    let lines = figures(&drawing, "line").into_iter();
    let lines: Vec<_> = lines.filter_map(|figure| figure.line).collect();
    let told: Vec<_> = lines
        .iter()
        .map(|line| (line.width, line.dash, line.round))
        .collect();
    // The invisible one has its box and no line.
    assert_eq!(
        told,
        [
            (2.0, None, false),
            (3.0, None, false),
            (2.0, Some([1.0, 7.0]), true),
            (2.0, Some([5.0, 6.0]), true),
        ]
    );
    assert!(label(&drawing, "E").x > label(&drawing, "A").x);
}

#[test]
fn the_title_is_over_the_flowchart() {
    let drawing = drawing("---\ntitle: The night shift\n---\nflowchart TB\nA --> B\n");
    let title = label(&drawing, "The night shift");
    assert!(title.size == 18.0 && title.weight == BOLD && part(title.ink) == "title");
    assert!(title.y < sides(figures(&drawing, "box")[0])[1]);
    assert!(title.x >= 0.0 && title.x + title.width <= drawing.width);
}

#[test]
fn a_config_changes_the_lines_and_the_room() {
    let with = |config: &str| {
        drawing(&format!(
            "---\nconfig:\n  flowchart:\n    {config}\n---\nflowchart LR\nA[Two words] --> B\nA --> C\nA --> D\n"
        ))
    };
    let curves = |drawing: &Drawing| {
        let lines = figures(drawing, "line").into_iter();
        let paths = lines.filter(|figure| figure.fill.is_none());
        paths.filter(|figure| {
            matches!(&figure.outline, Outline::Path(segs) if segs.iter().any(|seg| matches!(seg, Seg::Cubic { .. })))
        }).count()
    };
    let plain = with("padding: 15");
    // The line to the box in the middle has no corner.
    assert_eq!(curves(&plain), 2);
    assert_eq!(curves(&with("curve: basis")), 2);
    assert_eq!(curves(&with("curve: step")), 0);
    assert!(with("nodeSpacing: 90").height > plain.height);
    assert!(with("rankSpacing: 200").width > plain.width);
    assert!(with("wrappingWidth: 30").width < plain.width);
    assert!(with("minNodeWidth: 150").width > plain.width);
}

#[test]
fn a_flowchart_past_the_limits_is_refused() {
    let limits = Limits::default();
    let source = (0..=limits.nodes).fold("flowchart LR\n".to_string(), |source, at| {
        source + &format!("n{at}\n")
    });
    let parsed = crate::parse::parse(&source, &limits);
    let drawn = parsed.and_then(|parsed| match parsed.diagram {
        crate::parse::Diagram::Flowchart(chart) => draw(&chart, &ByCount, &limits),
        other => panic!("{other:?}"),
    });
    assert!(matches!(drawn, Err(Error::Limit(_))), "{drawn:?}");
}

type Point = (f64, f64);

fn far(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// How far a point is from a closed outline.
fn off(outline: &Outline, at: Point) -> f64 {
    let (mut last, mut least) = ((0.0, 0.0), f64::INFINITY);
    walk(outline, |point, draws| {
        if draws {
            let (dx, dy) = (point.0 - last.0, point.1 - last.1);
            let length = dx * dx + dy * dy;
            let share = if length > 0.0 {
                (((at.0 - last.0) * dx + (at.1 - last.1) * dy) / length).clamp(0.0, 1.0)
            } else {
                0.0
            };
            least = least.min(far(at, (last.0 + share * dx, last.1 + share * dy)));
        }
        last = point;
    });
    least
}

/// The points of a line as it is drawn, a list for each of its parts.
fn strokes(outline: &Outline) -> Vec<Vec<Point>> {
    let mut parts: Vec<Vec<Point>> = Vec::new();
    walk(outline, |point, draws| match parts.last_mut() {
        Some(part) if draws => part.push(point),
        _ => parts.push(vec![point]),
    });
    parts
}

/// Whether a part of a line goes into a rectangle, by more than a hair.
fn enters(points: &[Point], at: &Frame, room: f64) -> bool {
    let (half_w, half_h) = (at.width / 2.0 - room, at.height / 2.0 - room);
    if half_w <= 0.0 || half_h <= 0.0 {
        return false;
    }
    points.windows(2).any(|leg| {
        let steps = (far(leg[0], leg[1]) / 2.0).ceil().max(1.0) as usize;
        (0..=steps).any(|step| {
            let share = step as f64 / steps as f64;
            let x = leg[0].0 + (leg[1].0 - leg[0].0) * share;
            let y = leg[0].1 + (leg[1].1 - leg[0].1) * share;
            (x - at.x).abs() < half_w && (y - at.y).abs() < half_h
        })
    })
}

/// What is wrong in a flowchart, each fault with the name of its rule
/// first.
fn faults(chart: &Flowchart, square: bool) -> Vec<String> {
    let limits = Limits::default();
    let canvas = Canvas::new(&ByCount, &limits);
    let mut out = Vec::new();
    let placed: Placed = match place(chart, &canvas, &limits) {
        Ok(placed) => placed,
        Err(fault) => return vec![format!("error: {fault}")],
    };
    if placed.lines.len() != chart.draft.lines.len() {
        out.push("lost: a line has no length".to_string());
    }
    // A curve passes where it passes: what a right-angled line never does
    // is counted apart for one.
    let rule = |name: &str| format!("{name}{}", if square { "" } else { " (curve)" });
    let words = placed.words();
    let titles = placed.titles();
    for drawn in &placed.lines {
        let i = drawn.line;
        let [from, to] = placed.outlines(i);
        for ((outline, end), first) in [&from, &to].into_iter().zip(&drawn.ends).zip([true, false])
        {
            if off(outline, end.at) > 0.1 {
                out.push(format!(
                    "outline: line {i} ends {:.1} off",
                    off(outline, end.at)
                ));
            }
            if (end.way.0.hypot(end.way.1) - 1.0).abs() > 1e-6 {
                out.push(format!("way: line {i} has {:?}", end.way));
            }
            // The line comes to its head in the direction of the head, and
            // has all the room of the head.
            let (at, way) = drawn.course.end(first);
            if far(way, end.way) > 0.01 {
                out.push(format!("{}: line {i} turns in its head", rule("head")));
            }
            // A line of an author that is wider than a thick one can come
            // short of it: the head then covers the corner before it.
            let wide = chart.draft.lines[i].style.width.unwrap_or(0.0) > 4.0;
            if !wide && (far(at, end.at) - end.back).abs() > 0.05 {
                out.push(format!(
                    "{}: line {i} has {:.1} of {:.1} for its head",
                    rule("room"),
                    far(at, end.at),
                    end.back
                ));
            }
        }
        let points: Vec<Point> = strokes(&drawn.course.outline(None)).concat();
        let own = placed.joins(i);
        for (at, frame) in placed.frames.iter().enumerate() {
            if !own.contains(&at) && enters(&points, frame, 2.0) {
                out.push(format!("{}: line {i} and box {at}", rule("box")));
            }
        }
        for (at, frame) in &words {
            if *at != i && enters(&points, frame, 2.0) {
                out.push(format!("{}: line {i} and the words of {at}", rule("words")));
            }
        }
        for (at, frame) in &titles {
            if enters(&points, frame, 0.0) {
                out.push(format!(
                    "{}: line {i} and the one of group {at}",
                    rule("title")
                ));
            }
        }
    }
    let _ = draw(chart, &ByCount, &limits).map_err(|fault| out.push(format!("error: {fault}")));
    out
}

/// Random numbers that are the same at each run.
struct Random(u64);

impl Random {
    fn under(&mut self, most: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % most
    }

    fn one<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.under(of.len())]
    }
}

/// A flowchart with everything that a source can have: each shape, each
/// stroke, groups in groups, empty ones, lines to groups, loops, styles.
fn random_source(seed: u64, most: usize) -> (String, bool) {
    let mut r = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5851_f42d);
    let dirs = ["TB", "LR", "BT", "RL"];
    let curves = ["rounded", "rounded", "rounded", "step", "basis", "linear"];
    let curve = *r.one(&curves);
    let mut out = format!(
        "---\nconfig:\n  flowchart:\n    curve: {curve}\n---\nflowchart {}\n",
        r.one(&dirs)
    );
    let shapes = [
        ("[", "]"),
        ("(", ")"),
        ("([", "])"),
        ("[[", "]]"),
        ("[(", ")]"),
        ("((", "))"),
        ("(((", ")))"),
        ("{", "}"),
        ("{{", "}}"),
        ("(-", "-)"),
        (">", "]"),
        ("[/", "/]"),
        ("[\\", "\\]"),
        ("[/", "\\]"),
        ("[\\", "/]"),
    ];
    let labels = [
        "A",
        "Start",
        "Two words",
        "A label of several words that goes on for a while",
        "one<br>two<br>three<br>four<br>five<br>six",
        "Averyveryverylongwordwithnoblankinit",
        "",
        "\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}",
    ];
    let titles = [
        "G",
        "Two words",
        "Repair by candlelight",
        "A title of several words that goes on for a while",
    ];
    let links = [
        "-->",
        "-->",
        "-->",
        "---",
        "==>",
        "-.->",
        "<-->",
        "--o",
        "x--x",
        "---->",
        "~~~",
        "-->|yes|",
        "-- no -->",
        "== two words ==>",
        "-. a much longer text on a line .->",
    ];
    let count = 2 + r.under(most);
    let groups = r.under(4);
    let mut open = 0;
    let mut made = 0;
    for b in 0..count {
        if made < groups && r.under(3) == 0 {
            out += &format!("subgraph g{made} [\"{}\"]\n", r.one(&titles));
            if r.under(3) == 0 {
                out += &format!("direction {}\n", r.one(&dirs));
            }
            made += 1;
            open += 1;
        }
        let (start, end) = *r.one(&shapes);
        out += &format!("n{b}{start}\"{}\"{end}\n", r.one(&labels));
        if open > 0 && r.under(3) == 0 {
            out += "end\n";
            open -= 1;
        }
    }
    for _ in 0..open {
        out += "end\n";
    }
    if r.under(4) == 0 {
        // A group with nothing, and one whose box is in another one.
        out += "subgraph empty\nend\nsubgraph again\nn0\nend\nn0 --> empty\nagain --> n1\n";
    }
    for _ in 0..count + r.under(count) {
        let mut end = || match r.under(12) {
            0 if made > 0 => format!("g{}", r.under(made)),
            _ => format!("n{}", r.under(count)),
        };
        let (from, to) = (end(), end());
        out += &format!("{from} {} {to}\n", r.one(&links));
    }
    if r.under(3) == 0 {
        out += "style n0 stroke-width:12px,fill:#300\nlinkStyle 0 stroke-width:8px\n";
        out += "linkStyle default color:red\nclassDef default stroke-width:0px\n";
    }
    (out, !matches!(curve, "basis" | "linear"))
}

/// The faults of many flowcharts, by rule: how many, and the first seed.
fn tally(
    seeds: std::ops::Range<u64>,
    most: usize,
) -> std::collections::BTreeMap<String, (usize, u64, String)> {
    let mut found = std::collections::BTreeMap::new();
    for seed in seeds {
        let (source, square) = random_source(seed, most);
        for fault in faults(&chart(&source), square) {
            let rule = fault.split(':').next().unwrap_or("").to_string();
            found.entry(rule).or_insert((0, seed, fault)).0 += 1;
        }
    }
    found
}

#[test]
fn a_random_flowchart_follows_the_rules() {
    let mut found = tally(0..150, 9);
    found.retain(|rule, _| !rule.ends_with("(curve)"));
    assert!(found.is_empty(), "{found:?}");
}

/// Many random flowcharts: `cargo test -p oryx-mermaid many_flowcharts --
/// --ignored --nocapture`. `SEEDS` is how many, and `MOST` how many boxes
/// one has, 16 by default.
#[test]
#[ignore]
fn many_flowcharts() {
    let asked = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|text| text.parse::<u64>().ok())
    };
    let seeds = asked("SEEDS").unwrap_or(20_000);
    let most = asked("MOST").unwrap_or(16) as usize - 2;
    let parts = 6;
    let found: Vec<_> = std::thread::scope(|scope| {
        let part = |at: u64| {
            scope.spawn(move || tally(at * seeds / parts..(at + 1) * seeds / parts, most))
        };
        let threads: Vec<_> = (0..parts).map(part).collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect()
    });
    for (at, found) in found.iter().enumerate() {
        for (rule, (count, seed, fault)) in found {
            println!("part {at}: {count:6} {rule}, first in {seed}: {fault}");
        }
    }
}

/// A web of lines of one kind: how many boxes and lines, how many boxes a
/// group has, whether the groups are in each other, how far a line goes,
/// and the curve.
type Web = (usize, usize, bool, usize, &'static str);

fn web(
    seed: u64,
    count: usize,
    (boxes, size, nest, reach, curve): (usize, usize, bool, usize, &'static str),
) -> String {
    let mut r = Random(seed);
    let mut out = format!("---\nconfig:\n  flowchart:\n    curve: {curve}\n---\nflowchart TD\n");
    let mut open = 0;
    for b in 0..boxes {
        if size > 0 && b % size == 0 {
            if open > 0 && (!nest || open > 6) {
                out += &"end\n".repeat(open);
                open = 0;
            }
            out += &format!("subgraph g{b} [Group number {b}]\n");
            open += 1;
        }
        out += &format!("n{b}[\"The box number {b}\"]\n");
    }
    out += &"end\n".repeat(open);
    for l in 0..count {
        let from = if l < boxes { l } else { r.under(boxes) };
        let to = (from + 1 + r.under(reach)) % boxes;
        let words = if l % 3 == 0 {
            format!("|case {l}|")
        } else {
            String::new()
        };
        out += &format!("n{from} -->{words} n{to}\n");
    }
    out
}

/// The slowest kinds of flowcharts: `cargo test --release -p oryx-mermaid
/// slow_flowcharts -- --ignored --nocapture`. `LINES_OF` is how many lines
/// they have, 100 by default.
#[test]
#[ignore]
fn slow_flowcharts() {
    let count = std::env::var("LINES_OF")
        .ok()
        .and_then(|count| count.parse().ok());
    let count = count.unwrap_or(100);
    let mut webs: Vec<Web> = Vec::new();
    for boxes in [12, 40, 100, 250, 500] {
        for (size, nest) in [
            (0, false),
            (3, false),
            (3, true),
            (8, false),
            (8, true),
            (30, false),
            (30, true),
        ] {
            for reach in [3, 20, 1000] {
                webs.extend(["rounded", "basis"].map(|curve| (boxes, size, nest, reach, curve)));
            }
        }
    }
    let mut times: Vec<(std::time::Duration, Web)> = std::thread::scope(|scope| {
        let part = |webs: &[Web], first: usize| {
            let webs = webs.to_vec();
            scope.spawn(move || {
                let time = |(at, web_of): (usize, Web)| {
                    let chart = chart(&web((first + at) as u64, count, web_of));
                    let start = std::time::Instant::now();
                    draw(&chart, &ByCount, &Limits::default()).unwrap();
                    (start.elapsed(), web_of)
                };
                webs.into_iter().enumerate().map(time).collect::<Vec<_>>()
            })
        };
        let threads: Vec<_> = webs
            .chunks(webs.len() / 6)
            .zip(0..)
            .map(|(webs, at)| part(webs, at * 1000))
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| thread.join().unwrap())
            .collect()
    });
    times.sort();
    println!(
        "{} webs of {count} lines, the middle one in {:?}",
        times.len(),
        times[times.len() / 2].0
    );
    for time in times.iter().rev().take(5) {
        println!("{time:?}");
    }
}
