use super::*;

const SHAPES: [Shape; 15] = [
    Shape::Rect,
    Shape::Rounded,
    Shape::Stadium,
    Shape::Subroutine,
    Shape::Cylinder,
    Shape::Circle,
    Shape::DoubleCircle,
    Shape::Diamond,
    Shape::Hexagon,
    Shape::Ellipse,
    Shape::Odd,
    Shape::LeanRight,
    Shape::LeanLeft,
    Shape::Trapezoid,
    Shape::InvTrapezoid,
];

/// The least room between a text and the outline of its box.
const LEAST_ROOM: f64 = 4.0;

type Point = (f64, f64);

/// The points of an outline, one after the other.
fn points(outline: &Outline) -> Vec<Point> {
    let mut points: Vec<Point> = Vec::new();
    walk(outline, |point, _| {
        let near = |last: &Point| (last.0 - point.0).hypot(last.1 - point.1) < 1e-4;
        if !points.last().is_some_and(near) {
            points.push(point);
        }
    });
    points
}

/// Whether a point is in a closed outline.
fn holds(outline: &[Point], (x, y): Point) -> bool {
    let sides = outline.iter().zip(outline.iter().cycle().skip(1));
    let over = sides
        .filter(|(a, b)| (a.1 > y) != (b.1 > y) && x < a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1));
    over.count() % 2 == 1
}

/// Whether two sides of an outline that do not follow each other cross.
fn crosses_itself(outline: &[Point]) -> bool {
    let side = |(ax, ay): Point, (bx, by): Point, (x, y): Point| {
        (bx - ax) * (y - ay) - (by - ay) * (x - ax)
    };
    let sides: Vec<(Point, Point)> = outline.windows(2).map(|w| (w[0], w[1])).collect();
    sides.iter().enumerate().any(|(i, &(a, b))| {
        sides[i + 1..].iter().any(|&(c, d)| {
            side(a, b, c) * side(a, b, d) < -1e-6 && side(c, d, a) * side(c, d, b) < -1e-6
        })
    })
}

/// What is wrong with a shape for a text, in the box that the layout gave
/// it.
fn faults(shape: Shape, text: (f64, f64), at: Frame, room: &Room) -> Vec<String> {
    let mut faults = Vec::new();
    let mut fault = |what: &str| faults.push(format!("{shape:?} {text:?} {at:?}: {what}"));
    let form = shape.form(at);
    let outline = points(&form.outline);
    if !outline.iter().all(|(x, y)| x.is_finite() && y.is_finite()) {
        fault("a point is no number");
        return faults;
    }
    if crosses_itself(&outline) {
        fault("the outline crosses itself");
    }
    let (left, top) = (at.x - at.width / 2.0, at.y - at.height / 2.0);
    let (right, bottom) = (left + at.width, top + at.height);
    // The outline is in its box, and comes to each side of it.
    let least = |of: fn(&Point) -> f64| outline.iter().map(of).fold(f64::INFINITY, f64::min);
    let gaps = [
        least(|p| p.0) - left,
        least(|p| p.1) - top,
        right + least(|p| -p.0),
        bottom + least(|p| -p.1),
    ];
    for gap in gaps {
        if !(-0.01..=5.0).contains(&gap) {
            fault(&format!("the outline is {gap:.2} from a side of its box"));
        }
    }
    for line in &form.inner {
        let middle = |p: &Point| {
            let toward = |v: f64, m: f64| v + (m - v) * 1e-3;
            holds(&outline, (toward(p.0, at.x), toward(p.1, at.y)))
        };
        if !points(line).iter().all(middle) {
            fault("an inner line is out of the outline");
        }
    }
    // The text with its room is in the outline.
    let half = (text.0 / 2.0 + LEAST_ROOM, text.1 / 2.0 + LEAST_ROOM);
    for step in 0..=20 {
        let share = f64::from(step) / 10.0 - 1.0;
        for (x, y) in [(share, 1.0), (share, -1.0), (1.0, share), (-1.0, share)] {
            let point = (form.text.0 + x * half.0, form.text.1 + y * half.1);
            if !holds(&outline, point) {
                fault(&format!("the text is out of the outline at {point:?}"));
                return faults;
            }
        }
    }
    // A line that comes to a side meets the outline before the middle.
    let reach = |side: f64, clear: f64| {
        let most = if room.points { 0.0 } else { side / 2.0 - clear };
        [-1.0, -0.6, 0.0, 0.3, 1.0].map(|share| most.max(0.0) * share)
    };
    for off in reach(at.width, room.clear.0) {
        for (from, to) in [
            ((at.x + off, top), (0.0, 1.0)),
            ((at.x + off, bottom), (0.0, -1.0)),
        ] {
            match meets(&form.outline, from, to) {
                Some(far) if far < at.height / 2.0 => {}
                met => fault(&format!("a line at {from:?} meets {met:?}")),
            }
        }
    }
    for off in reach(at.height, room.clear.1) {
        for (from, to) in [
            ((left, at.y + off), (1.0, 0.0)),
            ((right, at.y + off), (-1.0, 0.0)),
        ] {
            match meets(&form.outline, from, to) {
                Some(far) if far < at.width / 2.0 => {}
                met => fault(&format!("a line at {from:?} meets {met:?}")),
            }
        }
    }
    faults
}

/// Numbers that are the same at each run.
struct Random(u64);

impl Random {
    fn next(&mut self, least: f64, most: f64) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        least + (most - least) * (self.0 % 100_003) as f64 / 100_003.0
    }
}

#[test]
fn each_shape_holds_its_text_and_meets_its_lines() {
    let mut random = Random(0x1d5_ca3e);
    // One letter, twelve lines of one letter, a line of 900 units, nothing.
    let mut texts = vec![
        (7.0, 17.0),
        (7.0, 215.0),
        (900.0, 17.0),
        (0.0, 0.0),
        (120.0, 2_000.0),
    ];
    for _ in 0..40 {
        texts.push((
            random.next(0.0, 300.0),
            17.0 + random.next(0.0, 12.0).floor() * 18.0,
        ));
    }
    let mut found = Vec::new();
    for shape in SHAPES {
        for &text in &texts {
            let room = shape.room(text);
            let (x, y) = (random.next(-500.0, 500.0), random.next(-500.0, 500.0));
            for share in [0.0, 0.3, 1.0] {
                // The layout makes a box larger for its lines.
                let side = |side: f64, grows: bool| if grows { side + share * 200.0 } else { side };
                let at = Frame {
                    x,
                    y,
                    width: side(room.width, room.grows.0),
                    height: side(room.height, room.grows.1),
                };
                found.extend(faults(shape, text, at, &room));
            }
        }
    }
    assert!(
        found.is_empty(),
        "{} faults\n{}",
        found.len(),
        found[..found.len().min(20)].join("\n")
    );
}

#[test]
fn a_line_stops_on_the_outline() {
    let at = Frame {
        x: 100.0,
        y: 50.0,
        width: 80.0,
        height: 80.0,
    };
    let down = |shape: Shape, x: f64| meets(&shape.form(at).outline, (x, 10.0), (0.0, 1.0));
    assert!(down(Shape::Rect, 100.0).unwrap().abs() < 1e-6);
    assert!(down(Shape::Circle, 100.0).unwrap().abs() < 1e-3);
    // At 24 from the middle, a circle of 40 is 32 high.
    assert!((down(Shape::Circle, 124.0).unwrap() - 8.0).abs() < 0.05);
    // The point of a diamond is a little round.
    let point = down(Shape::Diamond, 100.0).unwrap();
    assert!(point > 0.5 && point < 2.5, "{point}");
    assert_eq!(
        meets(&Shape::Circle.form(at).outline, (10.0, 0.0), (0.0, -1.0)),
        None
    );
}

#[test]
fn the_names_of_a_source_are_the_shapes() {
    for (name, shape) in [
        ("rect", Some(Shape::Rect)),
        ("diam", Some(Shape::Diamond)),
        ("database", Some(Shape::Cylinder)),
        ("lin-cyl", Some(Shape::Rect)),
        ("", None),
        ("Rect", None),
        ("blob", None),
    ] {
        assert_eq!(Shape::named(name), shape, "{name}");
    }
}
