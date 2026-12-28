# What comes from mermaid-svg

`oryx-mermaid` was started from [mermaid-svg](https://crates.io/crates/mermaid-svg) 0.8.0 by Martin Mikšaník, under the MIT license in `LICENSE`. This page says, part by part, what was taken as it is, what was changed and why, and what is new.

The two crates do not have the same output, and most changes come from that:

- mermaid-svg writes SVG text with its own themes, and estimates the width of a text from its characters.
- `oryx-mermaid` returns shapes with no color. The host measures each text with its fonts, gives each part of a diagram its color, and paints.

How a source is read follows Mermaid itself: its grammar files and its tests, in the [Mermaid repository](https://github.com/mermaid-js/mermaid). Where mermaid-svg reads a source another way, the crate follows Mermaid. No code comes from Mermaid.

In the tables, a path in the first column is a file of this crate, under `oryx-mermaid/src/`. A path in the second column is a file of mermaid-svg, under the `src/` of its own repository.

## The engine

The engine is what the diagrams share.

| Part | From mermaid-svg | What was changed, and why |
|---|---|---|
| `parse/token.rs`, the quotes of a line | `parse/token.rs`: `unquote` and `find_unquoted`, as they are | Nothing |
| `parse/preamble/init.rs`, the object of an `%%{init: {...}}%%` directive | `parse/preamble/init.rs`, nearly as it is | An object nested past 16 levels is left out: the read called itself once per level. A key longer than 128 bytes is left out with what is under it: a long key was copied for each value under it, and a source of 131 KB took 1 GB |
| `parse/preamble/mod.rs`, the directives | The idea of `parse/preamble/mod.rs`: the preamble is read before the diagram's parser | Written again. A directive is removed alone and the rest of its line is read, as Mermaid does, where the whole line was dropped. A directive that is never closed is an error with its line, as Mermaid has no diagram left then. A removed part becomes spaces, so each line keeps its number. The scan passes once over the source |
| `parse/preamble/mod.rs`, `accTitle` and `accDescr` | `parse/preamble/mod.rs` | Blanks are read before the colon, as Mermaid does. An `accDescr {` that is never closed is an error with its line: it took the rest of the source in silence |
| `parse/preamble/frontmatter.rs`, the front matter | The idea of `parse/preamble/frontmatter.rs`: a small part of YAML, read into dotted keys | Written again. A comment, a map on one line and a text over several lines are read. The opening `---` can follow comments and directives, as in Mermaid. A front matter that is never closed is an error with its line. The keys have the bound of the directives |
| `parse/mod.rs`, the entry | `parse/mod.rs`: the choice of the type by its first word, and the names of the types | A source has a size limit. A byte order mark is skipped, and a lone carriage return ends a line, as in Mermaid. A type that is read and not drawn has an error that names it |
| `error.rs` | `parse/mod.rs`: the kinds of a fault | No dependency: thiserror is not used. A line is the line of the source as it was given. A limit that is passed is an error. A message holds 120 characters at most, since a host shows it on one line |
| `label.rs`, the text of a label | `svg/markup/`: the line breaks, the `#quot;` codes, the tags `<b>`, `<i>`, `<u>` and `<span>`, a markdown text | A label becomes pieces of text with a style, for the host to measure and draw, where it was SVG text. A `<` that opens no tag of HTML is text, where each `<name>` was taken out: `Vec<String>` lost its type. A label is read in one pass, where a label of `<a`, of `#` or of open tags took a time with the square of its length. A line break that a code writes, such as `#10;`, is a space. A `\n` between the two `$$` of a formula stays in the formula, as in Mermaid |
| `shape.rs`, the shapes and the canvas | New. mermaid-svg has a builder of SVG text (`svg/builder/`) | A text is read and measured once, as a block that a layout sizes its boxes from. The canvas keeps the box of what is drawn and gives the drawing its size, where each type of mermaid-svg counts its width and its height by hand. A text can be turned by any angle. The box of a path counts the point of a sharp corner under the limit of a miter, and a line that is not drawn adds nothing to it. A text with no size is refused |
| `measure.rs`, the questions to the host's fonts | New. mermaid-svg estimates a width (`svg/metrics.rs`) | The host also sets the pieces of a line, so a right-to-left line with two styles is in the order of its shaper |
| `limits.rs`, `color.rs` | New | |
| `print.rs`, a drawing as text, for the tests | New. The tests taken from mermaid-svg read SVG text | |

## The pie

| Part | From mermaid-svg | What was changed, and why |
|---|---|---|
| `parse/pie.rs` | `parse/pie.rs`, about half as it is: the header, the title, an entry | A value that is not finite is refused, and values whose sum is not finite. The count of the slices has a limit. The keys of the config a pie reads are applied by the pie itself |
| `pie.rs`, the layout | `svg/pie.rs`: the sizes (the radius, the title, the legend's rows and swatches) and the rule that leaves out a slice under 1% | Written again as shapes. The drawing is the box of what is drawn with its margin, so a wide title and a tall legend are inside it. The lines between the slices are drawn once, after the fills, 1 unit wide. The labels of the legend are whole, where they were cut at 24 characters. The percentages of thin slices do not touch |
| The tests | Those of the parts that were taken | They read a text print of the shapes |
