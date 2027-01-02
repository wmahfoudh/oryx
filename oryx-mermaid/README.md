# oryx-mermaid

Mermaid diagrams as shapes.

`oryx-mermaid` reads the source of a [Mermaid](https://mermaid.js.org/) diagram and lays it out as a list of shapes: rectangles, ellipses, paths and labels. It paints nothing. It has no font, no color and no dependency. The host measures each text with its own fonts, gives each part of a diagram its color, and paints the shapes as it paints the rest of its page.

The crate was written for [Oryx](https://github.com/wmahfoudh/oryx), a viewer and editor for markdown, code and text. Oryx measures the text with its own text engine, and paints the shapes on a page and as vectors in a PDF.

## Purpose

A diagram that comes as a picture or as SVG text has its own fonts and its own colors. In a page it does not match the rest: another typeface, colors that are not the theme's, and labels whose boxes were sized from an estimate of their width.

A list of shapes leaves these choices to the host:

- The host measures each text, so a box fits the text that is drawn in it, in any script.
- The host colors each part, so a diagram follows the theme, and a change of theme needs no new layout.
- The host paints, so the same shapes go to a screen and to a PDF, where the text stays text.

## Usage

```rust
use oryx_mermaid::{draw, Extent, Limits, Measure, Shape};

/// A host with one font, whose characters are all half their size.
struct Fixed;

impl Measure for Fixed {
    fn text(&self, text: &str, size: f32, _weight: u16, _italic: bool) -> Extent {
        Extent {
            width: text.chars().count() as f32 * size / 2.0,
            ascent: size * 0.8,
            descent: size * 0.2,
        }
    }
}

let drawing = draw("pie\n\"A\" : 1\n\"B\" : 2\n", &Fixed, &Limits::default()).unwrap();
let parts = drawing.kind.parts();
for shape in &drawing.shapes {
    match shape {
        Shape::Figure(figure) => println!("a figure: {:?}", figure.outline),
        Shape::Label(label) => {
            println!("{} in the color of {}", label.text, parts[label.ink.part as usize].name);
        }
    }
}
```

`draw` reads a source and lays it out. `parse` and `Parsed::draw` are its two steps: a host that lays the same source out again, at another text size, parses it once.

## The measurer

The crate asks the host three things: how large a text is, how the pieces of a line are set, and whether a text reads from right to left.

```rust
pub trait Measure {
    fn text(&self, text: &str, size: f32, weight: u16, italic: bool) -> Extent;

    fn line(&self, pieces: &[Piece<'_>], size: f32, left: bool) -> Row {
        left_to_right(self, pieces, size)
    }

    fn reads_left(&self, text: &str) -> bool {
        false
    }
}

pub struct Extent {
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
}

pub struct Piece<'a> {
    pub text: &'a str,
    pub weight: u16,
    pub italic: bool,
}

pub struct Row {
    pub extent: Extent,
    pub parts: Vec<Part>,
}

pub struct Part {
    pub piece: usize,
    pub bytes: Range<usize>,
    pub x: f32,
    pub width: f32,
    pub tag: u32,
}
```

- The text is one line in one style. It has no line break and can be empty.
- The sizes are in the units of a drawing, where the text of a diagram is 14 units high (`TEXT_SIZE`). A host draws a diagram at the scale of its own text size over `TEXT_SIZE`, and answers in those units.
- `ascent` and `descent` are how far the text goes above and below its baseline. The lines of a label and the box of a drawing are counted from them.
- A text can be asked more than once. A label that is cut in lines is asked word by word, then line by line.
- `reads_left` says whether a text reads from right to left. A line of a label that is cut follows the direction of the whole label.
- A number that is not finite, or is negative, counts as zero.

A line with several styles is several pieces, and `line` sets them:

- A host whose texts all read from left to right writes neither `line` nor `reads_left`. The pieces follow each other, each as `text` measures it.
- A host that shapes right-to-left text answers with the order of its shaper, for a line of a text that reads in the direction of `left`. In `<b>שלום</b> עולם` the bold word is at the right end of the line.
- A `Part` is a piece, or a part of one when the piece holds both directions: the bytes of the piece's text, its left edge from the start of the line, and its width.
- `tag` is a number of the host's for how it set the part, such as its direction and its font. The crate gives it back in the label of the part, so the host draws the part as it measured it. A host that needs none writes zero.
- Each byte of each piece is in one part, and a part starts and ends between two characters. The crate takes any other answer as none, and sets the line from left to right. A part with no byte is left out.
- The line is as wide as its extent says, or as far as its parts reach when that is further.

## The shapes

A `Drawing` has its `kind`, its `width`, its `height` and its `shapes`, in painting order. Its origin is its top left corner. Its size is the box of what is drawn, with the margin of the diagram around it.

| Shape | What it is |
|---|---|
| `Figure` | An `Outline` with a fill, a line, or both. The fill is painted first. `joint` is the end of the line it is set on, when there is one |
| `Outline::Rect` | A rectangle whose four corners are rounded by `radius` |
| `Outline::Ellipse` | A center and two radii |
| `Outline::Path` | Moves, lines, cubic curves and closes. An arc is cubic curves |
| `Line` | An ink, a width, a dash of two lengths, and whether its ends are `round`. A width of zero is no line |
| `Joint` | An end of a line of another figure, with the width of that line |
| `Label` | One piece of text in one style, on one line |

A `Label` has the left end of its baseline (`x`, `y`), its `width` as the measurer answered it, its `size`, and its style: `weight`, `italic`, `underline`. The weight is the number of a font file, 400 for a regular text and 700 for a bold one. A text can have one between the two, and a host whose font has no such face takes the nearest. A line with two styles is two labels or more: one for each part that the measurer answers. `turn` is the angle of the baseline in degrees, clockwise: zero is a text from left to right, and -90 a text that reads upward. `over` is the fill the author wrote under the label, when there is one. `tag` is the tag the measurer gave the part, and zero for a line that the crate set.

A host joins the sides of a path with a miter, cut flat past `MITER` widths of the line, as in SVG. The size of a drawing counts the point of a sharp corner by that rule. A straight side of a path, the closing one too, has a length of a hundredth of a unit at least. One less than a hundredth off level or upright is level or upright, so a host can draw it sharp.

A figure at the end of a level or an upright line, such as an arrowhead, has a `joint`. A host that moves such a line to a whole pixel moves the figure as far. A figure on the end of a slope or of a curve has none.

### The colors

A shape has no color. An `Ink` names the part of the diagram that a fill, a line or a label belongs to, as its index in `Kind::parts()`.

A `KindPart` is the name of a part with the colors it takes: `fill`, `line` and `text` say which of the three the host needs. A part can take several. A slice of a pie has a fill and a text, its percentage. The parts of a pie are:

| Part | Fill | Line | Text |
|---|---|---|---|
| `title` | | | yes |
| `slice-1` to `slice-12` | yes | | yes |
| `slice-line` | | yes | |
| `legend` | | | yes |
| `outline` | | yes | |

The parts of a flowchart are:

| Part | Fill | Line | Text |
|---|---|---|---|
| `box` | yes | yes | yes |
| `line` | its arrowheads | yes | the words on it |
| `group` | yes | yes | its title |
| `title` | | | yes |

Two things come from the author of the diagram:

- `author` is a color the author wrote. It wins over the color of the part.
- `opacity`, from 0 to 255, multiplies the opacity of the color.

### What a host draws

- The shapes in their order: a figure can cover a label that comes before it.
- The underline of a label with the label, along its baseline.
- No line for a width of zero, or for an ink with no opacity.
- The round ends of a line past its two ends, and past the ends of each dash: a dash of one unit with round ends is a dot. A dash too short to be seen can be a solid line, and so can one with no gap.
- A text at any angle: a label turns about the left end of its baseline.

## The limits and the errors

A diagram can be a part of a file that someone else wrote. `Limits` bounds what one diagram may cost: the bytes of its source, its count of nodes, its count of lines between nodes, the depth of its groups and its count of shapes. A source that passes one of them gives `Error::Limit` and no drawing.

| Error | When |
|---|---|
| `Error::Empty` | The source has no diagram |
| `Error::UnknownType` | The first word is no type of diagram |
| `Error::NotDrawn` | The type is one of Mermaid's that the crate does not draw |
| `Error::Syntax` | A fault of the source, with its kind, its line and a message of one line |
| `Error::Limit` | A limit is passed, or the drawing has a number that no host can place |

The time to read a source follows its length. The crate has no `unsafe` code. A host that must not stop catches a panic of the crate, as it does for any library that reads a file.

## Design

A source goes through three steps.

1. **The preamble.** `parse` checks the size of the source, then reads what comes before the diagram: a front matter and `%%{init}%%` directives. Each is replaced by spaces, so a line keeps its number in an error.
2. **The parser of the type.** The first word of the source chooses the type. Its parser gives the diagram as data: for a pie, a title, entries and the options of its config. The parsers share a reader of statements: it passes blanks, comments, `accTitle` and `accDescr`, and reads a word, a mark or a quoted text.
3. **The layout of the type.** It draws on a canvas, which the types share.

The canvas:

- `block` reads a text and measures it: its line breaks, its `#quot;` codes, and its tags (`<b>`, `<i>`, `<u>`, `<span style="color:…">`) or its markdown. It asks the measurer for the parts of each line, and answers the lines, the width and the height, so a layout sizes a box before it places the text.
- `wrapped` does the same for a text that is cut at a width. A word wider than the width stays whole.
- `place` draws a block by an anchor, across and down. `place_turned` draws it at an angle.
- `figure` draws an outline with its inks.
- `finish` gives the drawing its size. The canvas keeps the box of what is drawn, and moves the shapes so that the box starts at the margin. A layout does not count its own width.

| File | What it holds |
|---|---|
| `src/parse/` | The entry, the preamble, and the reader of statements |
| `src/label.rs` | The text of a label, from the source to lines of styled pieces |
| `src/shape.rs` | The shapes and the canvas |
| `src/measure.rs` | The measurer |
| `src/limits.rs`, `src/error.rs` | The limits and the errors |
| `src/color.rs` | A color the author writes: a name of CSS, `#rgb`, `rgb()` or `hsl()` |
| `src/style.rs` | The styles the author writes, as CSS: fills, lines, widths, dashes and texts |
| `src/graph/` | The layout of a graph: the places of its boxes, its groups and its lines |
| `src/shapes/` | The shapes of boxes: the room a text needs in each, its outline, and where a line meets it |
| `src/route.rs`, `src/ends.rs` | A line of a graph as an outline, with round corners or curves, and its arrowheads |
| `src/flowchart/` | The flowchart: its parser and its layout |
| `src/pie/` | The pie: its parser and its layout |
| `src/print.rs` | A drawing printed as text, for the tests |

## The types

The crate draws the flowchart and the pie (for the moment). A source of another type of Mermaid gives `Error::NotDrawn` with the name of the type.

### The flowchart

A flowchart starts with `flowchart` or `graph` and a direction. It reads:

- The boxes, with the shapes in brackets, and `@{ shape: ..., label: ... }`. A shape the crate does not draw is a rectangle with its label (for the moment, this includes the shapes that have a name and no brackets).
- The lines, plain, thick, dotted and invisible, with an arrow, a circle or a cross at their ends, their words, their lengths, and `&` between boxes.
- The groups, one in another, with their direction and with lines to them. A group with nothing in it is a box.
- The styles: `style`, `classDef`, `class`, `:::` and `linkStyle`.

`click` is read and does nothing. An animated line is a dashed one.

| Key of the config | What it does |
|---|---|
| `flowchart.curve` | The lines. They are right-angled with round corners. `step` and its variants give sharp corners, `linear` straight lines, and the other names of Mermaid curves |
| `flowchart.wrappingWidth` | The width at which a label is cut, 120 units |
| `flowchart.minNodeWidth` | The least width of the text of a box |
| `flowchart.nodeSpacing`, `rankSpacing` | The room between two boxes side by side, and between two ranks |
| `flowchart.inheritDir` | A group with no direction has the one of the flowchart |

### The pie

A pie reads `showData`, a title, its entries, and these keys of the config:

| Key | What it does |
|---|---|
| `pie.textPosition` | The place of the percentages along the radius, from 0 to 1 |
| `pie.donutHole` | The size of the hole, up to 0.9 of the radius |
| `pie.legendPosition` | `right`, `left`, `top`, `bottom` or `center`. A legend that does not fit in the hole goes to the right |
| `pie.highlightSlice` | The label of a slice that is drawn 5% larger |
| `themeVariables.pie1` to `pie12` | The colors of the slices |
| `themeVariables.pieTitleTextColor`, `pieSectionTextColor`, `pieLegendTextColor` | The colors of the title, of the percentages and of the legend |
| `themeVariables.pieStrokeColor`, `pieOuterStrokeColor` | The colors of the lines between the slices and of the circle. `none` draws no line |

## Tests

`cargo test -p oryx-mermaid` runs the tests of the crate. They read a drawing printed as text. The fuzzers are in Oryx's `tests/fuzz.rs`: `fuzz_mermaid`, `fuzz_mermaid_long` and `fuzz_diagram`.

## Credit

The crate is inspired by both [Mermaid](https://github.com/mermaid-js/mermaid) and [Pele](https://github.com/obsidianmd/pele). It reads a source as Mermaid does. `LICENSE` has the notices.

## License

MIT, in `LICENSE`.
