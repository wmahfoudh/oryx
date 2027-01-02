//! The colors of a diagram: a table that gives each part of each type
//! of diagram its colors, each a role of the theme or a mix of two.
//!
//! A diagram has no color of its own. `oryx-mermaid` names the part a
//! fill, a line or a label belongs to, and the table says what that
//! part looks like in a light theme and in a dark one. The shipped
//! table is `diagrams.txt`, built into the binary. The same text read
//! from a file is a table too, so a look can be tuned with no build.

use std::sync::OnceLock;

use oryx_mermaid::{Color, Ink, Kind, KindPart};

use super::theme::{self, contrast, Rgba, Theme};

const SHIPPED: &str = include_str!("diagrams.txt");

/// The contrast a text needs on a fill, by WCAG.
const READS: f32 = 4.5;

const BLACK: Rgba = Rgba {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};
const WHITE: Rgba = Rgba {
    r: 255,
    g: 255,
    b: 255,
    a: 255,
};
const CLEAR: Rgba = Rgba { a: 0, ..BLACK };

/// One color of a row: a first role of the theme with its share in
/// percent, a second role with the rest, and the opacity in percent.
/// The roles are indexes in `theme::ROLES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mix {
    first: u8,
    share: u8,
    second: u8,
    opacity: u8,
}

impl Mix {
    fn color(self, theme: &Theme, ground: Rgba) -> Rgba {
        let first = role(theme, self.first, ground);
        let second = role(theme, self.second, ground);
        let share = u32::from(self.share);
        let mix =
            |a: u8, b: u8| ((u32::from(a) * share + u32::from(b) * (100 - share) + 50) / 100) as u8;
        Rgba {
            r: mix(first.r, second.r),
            g: mix(first.g, second.g),
            b: mix(first.b, second.b),
            a: ((u32::from(self.opacity) * 255 + 50) / 100) as u8,
        }
    }
}

/// The color of a role in a diagram on `ground`, opaque. The page's
/// background is the ground: in a quote, what must look empty has the
/// color of the quote. A role with an opacity, as the theme gives the
/// matches of a search, is seen over the ground.
fn role(theme: &Theme, index: u8, ground: Rgba) -> Rgba {
    let index = usize::from(index);
    if theme::ROLES[index] == ("surface", "background") {
        return ground;
    }
    on(theme::role(theme, index), ground)
}

/// A color painted over an opaque one.
fn on(color: Rgba, under: Rgba) -> Rgba {
    let share = u32::from(color.a);
    let mix = |c: u8, under: u8| {
        ((u32::from(c) * share + u32::from(under) * (255 - share) + 127) / 255) as u8
    };
    Rgba {
        r: mix(color.r, under.r),
        g: mix(color.g, under.g),
        b: mix(color.b, under.b),
        a: 255,
    }
}

/// The color behind a diagram that is in a quote: the quote's over the
/// page's.
pub fn quote_ground(theme: &Theme) -> Rgba {
    on(theme.blocks.quote_bg, theme.surface.background)
}

/// The colors of a part: of its fill, its line and its text. None is a
/// color the table leaves out, and nothing is drawn with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Row {
    fill: Option<Mix>,
    line: Option<Mix>,
    text: Option<Mix>,
}

/// A part in a light theme and in a dark one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sides {
    light: Row,
    dark: Row,
}

/// The table: for each type of diagram, the colors of each of its
/// parts, in the order of `Kind::parts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    kinds: Vec<(Kind, Vec<Sides>)>,
}

impl Table {
    /// The table built into the binary.
    pub fn shipped() -> &'static Table {
        static TABLE: OnceLock<Table> = OnceLock::new();
        TABLE.get_or_init(|| Table::parse(SHIPPED).expect("the shipped table of colors reads"))
    }

    /// Reads a table. A table is whole or it is refused, with the line
    /// of the fault: each part of each type has its colors, and each
    /// row names a part and gives it the colors it takes.
    pub fn parse(text: &str) -> Result<Table, String> {
        // The light row and the dark row of each part, as they are met.
        let mut kinds: Vec<(Kind, Vec<[Option<Row>; 2]>)> = Kind::ALL
            .iter()
            .map(|kind| (*kind, vec![[None; 2]; kind.parts().len()]))
            .collect();
        for (index, line) in text.lines().enumerate() {
            let fault = |what: String| format!("line {}: {what}", index + 1);
            let line = line.split('#').next().unwrap_or_default();
            let values: Vec<&str> = line.split_whitespace().collect();
            let (name, part, sides, cells) = match values[..] {
                [] => continue,
                [name, part, "light", ref cells @ ..] => (name, part, 0..1, cells),
                [name, part, "dark", ref cells @ ..] => (name, part, 1..2, cells),
                [name, part, ref cells @ ..] => (name, part, 0..2, cells),
                [name] => return Err(fault(format!("{name} is not a row"))),
            };
            let &[fill, line, text] = cells else {
                return Err(fault(format!(
                    "a row has a fill, a line and a text, this one has {} colors",
                    cells.len()
                )));
            };
            let Some((kind, rows)) = kinds.iter_mut().find(|(kind, _)| kind.name() == name) else {
                return Err(fault(format!("{name} is not a diagram")));
            };
            let Some(at) = kind.parts().iter().position(|known| known.name == part) else {
                return Err(fault(format!("{part} is not a part of a {name} diagram")));
            };
            let row = row(&kind.parts()[at], [fill, line, text])
                .map_err(|what| fault(format!("{name} {part}: {what}")))?;
            for side in &mut rows[at][sides] {
                if side.is_some() {
                    return Err(fault(format!("{name} {part} has a row already")));
                }
                *side = Some(row);
            }
        }
        let mut table = Vec::with_capacity(kinds.len());
        for (kind, rows) in kinds {
            let mut whole = Vec::with_capacity(rows.len());
            for (part, sides) in kind.parts().iter().zip(rows) {
                let lacks = match sides {
                    [Some(light), Some(dark)] => {
                        whole.push(Sides { light, dark });
                        continue;
                    }
                    [None, None] => "row",
                    [None, _] => "light row",
                    [_, None] => "dark row",
                };
                return Err(format!("{} {} has no {lacks}", kind.name(), part.name));
            }
            table.push((kind, whole));
        }
        Ok(Table { kinds: table })
    }

    /// The colors of the parts of one type of diagram in a theme.
    /// `ground` is the color behind the diagram: the page's, or a
    /// quote's for a diagram in a quote. It is taken as opaque.
    pub fn palette(&self, kind: Kind, theme: &Theme, ground: Rgba) -> Palette {
        let dark = is_dark(theme);
        let color = |mix: Option<Mix>| mix.map_or(CLEAR, |mix| mix.color(theme, ground));
        let parts = self
            .kinds
            .iter()
            .find(|(of, _)| *of == kind)
            .map(|(_, rows)| {
                rows.iter()
                    .map(|sides| if dark { sides.dark } else { sides.light })
                    .map(|row| Colors {
                        fill: color(row.fill),
                        line: color(row.line),
                        text: color(row.text),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Palette {
            parts,
            ground,
            plain: on(theme.text.body, ground),
        }
    }
}

/// The colors of a row: a color for what the part has, and `-` for a
/// fill or a line it has not, or that is not drawn.
fn row(part: &KindPart, [fill, line, text]: [&str; 3]) -> Result<Row, String> {
    let of = |value: &str, name: &str, has: bool| {
        let color = cell(value)?;
        if color.is_some() && !has {
            return Err(format!("this part has no {name}"));
        }
        Ok(color)
    };
    let row = Row {
        fill: of(fill, "fill", part.fill)?,
        line: of(line, "line", part.line)?,
        text: of(text, "text", part.text)?,
    };
    if part.text && row.text.is_none() {
        return Err("the text of this part needs a color".to_string());
    }
    Ok(row)
}

/// One color: `-` for none, a role (`headings.h2`) or a mix of two with
/// their shares (`headings.h2:20+blocks.code_bg:80`), then its opacity
/// when it is not whole (`@30`).
fn cell(value: &str) -> Result<Option<Mix>, String> {
    if value == "-" {
        return Ok(None);
    }
    let (mix, opacity) = match value.split_once('@') {
        Some((mix, opacity)) => (mix, percent(opacity)?),
        None => (value, 100),
    };
    let Some((first, second)) = mix.split_once('+') else {
        let role = named(mix)?;
        return Ok(Some(Mix {
            first: role,
            share: 100,
            second: role,
            opacity,
        }));
    };
    let (first, share) = shared(first)?;
    let (second, rest) = shared(second)?;
    if u32::from(share) + u32::from(rest) != 100 {
        return Err(format!("the shares {share} and {rest} do not add to 100"));
    }
    Ok(Some(Mix {
        first,
        share,
        second,
        opacity,
    }))
}

/// A role of a mix with its share: `headings.h1:60`.
fn shared(value: &str) -> Result<(u8, u8), String> {
    let Some((name, share)) = value.split_once(':') else {
        return Err(format!(
            "{value} is not a role with its share, as text.link:60"
        ));
    };
    Ok((named(name)?, percent(share)?))
}

/// The index of a role in `theme::ROLES`, by its name in a theme file.
fn named(name: &str) -> Result<u8, String> {
    theme::ROLES
        .iter()
        .position(|(group, key)| {
            name.split_once('.')
                .is_some_and(|(g, k)| g == *group && k == *key)
        })
        .map(|role| role as u8)
        .ok_or_else(|| format!("{name} is not a role of a theme"))
}

fn percent(value: &str) -> Result<u8, String> {
    value
        .parse::<u8>()
        .ok()
        .filter(|percent| *percent <= 100)
        .ok_or_else(|| format!("{value} is not a number from 0 to 100"))
}

/// A theme is dark when its background is darker than its text.
fn is_dark(theme: &Theme) -> bool {
    luma(theme.surface.background) < luma(theme.text.body)
}

fn luma(color: Rgba) -> f32 {
    0.2126 * f32::from(color.r) + 0.7152 * f32::from(color.g) + 0.0722 * f32::from(color.b)
}

/// The colors of a part in one theme. One that the table leaves out is
/// clear.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Colors {
    fill: Rgba,
    line: Rgba,
    text: Rgba,
}

/// The colors of one type of diagram in one theme, by part. Each answer
/// is None when there is nothing to draw: a color the table leaves out,
/// or an opacity of zero.
///
/// A color the author wrote wins over the part's, and the opacity the
/// author wrote multiplies the color's. A part the table does not know
/// has the color of the page's text: a painter does not stop on it.
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    parts: Vec<Colors>,
    /// The color behind the diagram, and the color of the page's text.
    ground: Rgba,
    plain: Rgba,
}

impl Palette {
    /// The color of a fill, with its opacity.
    pub fn fill(&self, ink: Ink) -> Option<Rgba> {
        self.color(ink, |part| part.fill)
    }

    /// The color of a line, opaque. A PDF page has a state for the
    /// opacity of a fill and none for a line's, so the opacity of a
    /// line is a mix with the ground, on the page and in the PDF.
    pub fn line(&self, ink: Ink) -> Option<Rgba> {
        self.color(ink, |part| part.line)
            .map(|color| on(color, self.ground))
    }

    /// The color of a label, opaque: a text has no opacity on a page,
    /// so its opacity is a mix with what is under it. That is `over`,
    /// the fill the author wrote there, or the fill of the label's
    /// part, or the ground. On a fill the author wrote, a label whose
    /// color does not read takes one that does.
    pub fn text(&self, ink: Ink, over: Option<Color>) -> Option<Rgba> {
        let color = self.color(ink, |part| part.text)?;
        let Some([r, g, b, a]) = over else {
            let own = self.parts.get(usize::from(ink.part));
            let under = own.map_or(self.ground, |part| on(part.fill, self.ground));
            return Some(on(color, under));
        };
        let under = on(Rgba { r, g, b, a }, self.ground);
        let color = if ink.author.is_some() {
            color
        } else {
            Rgba {
                a: color.a,
                ..self.readable(color, under)
            }
        };
        Some(on(color, under))
    }

    /// The color a text has on a fill: its own when it reads there, or
    /// the page's text or the ground, or else black or white. A text
    /// reads on a fill as well as the page's text on the ground, or
    /// with the contrast of WCAG.
    fn readable(&self, own: Rgba, fill: Rgba) -> Rgba {
        let enough = READS.min(contrast(self.plain, self.ground));
        let own = Rgba { a: 255, ..own };
        [own, self.plain, self.ground]
            .into_iter()
            .find(|color| contrast(*color, fill) >= enough)
            .unwrap_or(if contrast(BLACK, fill) >= contrast(WHITE, fill) {
                BLACK
            } else {
                WHITE
            })
    }

    fn color(&self, ink: Ink, of: fn(&Colors) -> Rgba) -> Option<Rgba> {
        let color = match ink.author {
            Some([r, g, b, a]) => Rgba { r, g, b, a },
            None => self.parts.get(usize::from(ink.part)).map_or(self.plain, of),
        };
        let a = ((u32::from(color.a) * u32::from(ink.opacity) + 127) / 255) as u8;
        (a > 0).then_some(Rgba { a, ..color })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r, g, b, a: 255 }
    }

    /// A theme of four known colors: a white page, black text, a red
    /// first heading and a blue link.
    fn light() -> Theme {
        let mut theme = Theme::default_dark();
        theme.surface.background = rgb(255, 255, 255);
        theme.text.body = rgb(0, 0, 0);
        theme.headings.h1 = rgb(200, 0, 0);
        theme.text.link = rgb(0, 0, 200);
        theme
    }

    fn dark() -> Theme {
        let mut theme = light();
        theme.surface.background = rgb(0, 0, 0);
        theme.text.body = rgb(255, 255, 255);
        theme
    }

    /// The rows of a whole table: those of `given`, and a plain one for
    /// each other part.
    fn table_with(given: &[&str]) -> String {
        let mut text: String = given.iter().map(|row| format!("{row}\n")).collect();
        for kind in Kind::ALL {
            for part in kind.parts() {
                let named = format!("{} {} ", kind.name(), part.name);
                if given.iter().any(|row| row.starts_with(&named)) {
                    continue;
                }
                let of = |has: bool| if has { "text.body" } else { "-" };
                let (fill, line, text_color) = (of(part.fill), of(part.line), of(part.text));
                text.push_str(&format!("{named}{fill} {line} {text_color}\n"));
            }
        }
        text
    }

    /// The palette of a pie on the page of a theme, by a table of some
    /// rows.
    fn pie(rows: &[&str], theme: &Theme) -> Palette {
        Table::parse(&table_with(rows))
            .unwrap()
            .palette(Kind::Pie, theme, theme.surface.background)
    }

    fn part(name: &str) -> Ink {
        let parts = Kind::Pie.parts();
        let part = parts.iter().position(|part| part.name == name).unwrap();
        Ink {
            part: part as u16,
            author: None,
            opacity: u8::MAX,
        }
    }

    #[test]
    fn the_shipped_table_is_read() {
        let table = Table::shipped();
        assert_eq!(table.kinds.len(), Kind::ALL.len());
        for (kind, rows) in &table.kinds {
            assert_eq!(rows.len(), kind.parts().len(), "{}", kind.name());
        }
    }

    fn bundled() -> Vec<(String, Theme)> {
        let themes = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("themes");
        let found: Vec<(String, Theme)> = theme::scan(&themes)
            .into_iter()
            .map(|entry| {
                let theme = theme::load_file(&entry.path).unwrap();
                (entry.name, theme)
            })
            .collect();
        assert!(!found.is_empty());
        found
    }

    /// The colors of the twelve slices of a pie, by the shipped table.
    fn slices(theme: &Theme) -> Vec<Rgba> {
        let palette = Table::shipped().palette(Kind::Pie, theme, theme.surface.background);
        (1..=12)
            .map(|slice| palette.fill(part(&format!("slice-{slice}"))).unwrap())
            .collect()
    }

    #[test]
    fn the_slices_of_a_pie_are_twelve_colors_where_the_alerts_are_five() {
        // The slices are made of the five alert colors and a gray. Two
        // slices are the same color only in a theme where two alerts
        // are the same color.
        let mut tried = 0;
        for (name, theme) in bundled() {
            let alerts = &theme.alerts;
            let five = [
                alerts.note,
                alerts.tip,
                alerts.important,
                alerts.warning,
                alerts.caution,
            ];
            let repeated = (0..5).any(|first| five[first + 1..].contains(&five[first]));
            if repeated {
                continue;
            }
            tried += 1;
            let colors = slices(&theme);
            for first in 0..12 {
                for second in first + 1..12 {
                    assert_ne!(
                        colors[first],
                        colors[second],
                        "{name}: slices {} and {}",
                        first + 1,
                        second + 1
                    );
                }
            }
        }
        assert!(tried > 0);
    }

    #[test]
    fn two_slices_in_a_row_differ_in_each_bundled_theme() {
        // The shares of two neighbors differ, so that they differ in a
        // theme of one color too. The twelfth slice is beside the first.
        for (name, theme) in bundled() {
            let colors = slices(&theme);
            for slice in 0..12 {
                let next = (slice + 1) % 12;
                assert_ne!(
                    colors[slice],
                    colors[next],
                    "{name}: slices {} and {}",
                    slice + 1,
                    next + 1
                );
            }
        }
    }

    #[test]
    fn a_color_is_a_role_or_the_mix_of_two_by_their_shares() {
        let rows = [
            "pie slice-1 light headings.h1:60+surface.background:40 - text.link",
            "pie slice-1 dark text.link:25+text.body:75@50 - headings.h1",
        ];
        // 200 at 60% with 255 at 40%, and 0 with 255.
        let palette = pie(&rows, &light());
        assert_eq!(palette.fill(part("slice-1")), Some(rgb(222, 102, 102)));
        assert_eq!(palette.text(part("slice-1"), None), Some(rgb(0, 0, 200)));
        // The dark row in a dark theme: the link at 25% with the white
        // text, at half opacity.
        let palette = pie(&rows, &dark());
        assert_eq!(
            palette.fill(part("slice-1")),
            Some(Rgba {
                r: 191,
                g: 191,
                b: 241,
                a: 128
            })
        );
        assert_eq!(palette.text(part("slice-1"), None), Some(rgb(200, 0, 0)));
        // A part with one row has it in both.
        for theme in [light(), dark()] {
            let palette = pie(&["pie outline - text.link -"], &theme);
            assert_eq!(palette.line(part("outline")), Some(rgb(0, 0, 200)));
        }
    }

    #[test]
    fn the_page_s_background_in_the_table_is_what_is_behind_the_diagram() {
        let text = table_with(&[
            "pie slice-1 surface.background - surface.background",
            "pie slice-2 headings.h1:50+surface.background:50 - text.body",
            "pie outline - headings.h1@50 -",
        ]);
        let quote = rgb(100, 100, 100);
        let palette = Table::parse(&text)
            .unwrap()
            .palette(Kind::Pie, &light(), quote);
        assert_eq!(palette.fill(part("slice-1")), Some(quote));
        assert_eq!(palette.text(part("slice-1"), None), Some(quote));
        assert_eq!(palette.fill(part("slice-2")), Some(rgb(150, 50, 50)));
        assert_eq!(palette.line(part("outline")), Some(rgb(150, 50, 50)));
    }

    #[test]
    fn a_role_with_an_opacity_is_seen_over_the_page() {
        // A theme gives the matches of a search an opacity, and a theme
        // a user writes can give one to any role.
        let mut theme = light();
        theme.headings.h1 = Rgba {
            a: 128,
            ..rgb(200, 0, 0)
        };
        let palette = pie(&["pie slice-1 headings.h1 - text.body"], &theme);
        assert_eq!(palette.fill(part("slice-1")), Some(rgb(227, 127, 127)));
    }

    #[test]
    fn the_opacity_of_a_label_is_a_mix_with_what_is_under_it() {
        let rows = [
            "pie title - - headings.h1@50",
            "pie slice-1 text.link - headings.h1@50",
        ];
        let palette = pie(&rows, &light());
        // On the page.
        assert_eq!(palette.text(part("title"), None), Some(rgb(227, 127, 127)));
        // On the fill of its part, and on one the author wrote.
        let slice = part("slice-1");
        assert_eq!(palette.text(slice, None), Some(rgb(100, 0, 100)));
        let white = Some([255, 255, 255, 255]);
        assert_eq!(palette.text(slice, white), Some(rgb(227, 127, 127)));
        let palette = pie(&rows, &dark());
        assert_eq!(palette.text(part("title"), None), Some(rgb(100, 0, 0)));
    }

    #[test]
    fn a_color_the_author_wrote_wins_over_the_part_s() {
        let palette = pie(&[], &light());
        let ink = Ink {
            author: Some([1, 2, 3, 255]),
            ..part("slice-1")
        };
        let wrote = Some(rgb(1, 2, 3));
        assert_eq!(palette.fill(ink), wrote);
        assert_eq!(palette.line(ink), wrote);
        // A text too, on a fill where it does not read.
        assert_eq!(palette.text(ink, Some([0, 0, 0, 255])), wrote);
    }

    #[test]
    fn the_opacity_the_author_wrote_multiplies_the_color_s() {
        let palette = pie(&["pie slice-1 headings.h1@50 - text.body"], &light());
        let faint = |author, opacity| {
            let ink = Ink {
                author,
                opacity,
                ..part("slice-1")
            };
            palette.fill(ink).map(|color| color.a)
        };
        assert_eq!(faint(None, 255), Some(128));
        assert_eq!(faint(None, 51), Some(26));
        assert_eq!(faint(Some([1, 2, 3, 255]), 51), Some(51));
    }

    #[test]
    fn nothing_is_drawn_with_no_color_or_with_no_opacity() {
        let palette = pie(
            &[
                "pie slice-1 - - text.body",
                "pie slice-2 headings.h1@0 - text.body@0",
                "pie outline - - -",
            ],
            &light(),
        );
        assert_eq!(palette.fill(part("slice-1")), None);
        assert_eq!(palette.fill(part("slice-2")), None);
        assert_eq!(palette.text(part("slice-2"), None), None);
        assert_eq!(palette.line(part("outline")), None);
        for ink in [
            Ink {
                opacity: 0,
                ..part("slice-3")
            },
            Ink {
                author: Some([255, 0, 0, 0]),
                ..part("slice-3")
            },
        ] {
            assert_eq!(palette.fill(ink), None);
            assert_eq!(palette.line(ink), None);
            assert_eq!(palette.text(ink, None), None);
            assert_eq!(palette.text(ink, Some([0, 0, 255, 255])), None);
        }
    }

    #[test]
    fn a_text_on_a_fill_the_author_wrote_has_a_color_that_reads() {
        // A page and a text that are not white and black, the colors of
        // the last resort.
        let (ink, page) = (rgb(30, 20, 60), rgb(255, 250, 235));
        let mut theme = light();
        theme.text.body = ink;
        theme.surface.background = page;
        let palette = pie(&["pie slice-1 text.body - headings.h1"], &theme);
        let on = |fill: [u8; 4]| palette.text(part("slice-1"), Some(fill)).unwrap();
        // Its own color where it reads, then the text of the page, then
        // the color of the page.
        assert_eq!(on([255, 255, 255, 255]), rgb(200, 0, 0));
        assert_eq!(on([240, 120, 120, 255]), ink);
        assert_eq!(on([0, 0, 120, 255]), page);
        // A fill with no opacity leaves the page under the text, and
        // not the fill of its part: a percentage in the color of the
        // page takes the one of its text.
        assert_eq!(on([0, 0, 0, 0]), rgb(200, 0, 0));
        let percent = pie(&["pie slice-1 headings.h1 - surface.background"], &light());
        let found = percent.text(part("slice-1"), Some([0, 0, 0, 0]));
        assert_eq!(found, Some(rgb(0, 0, 0)));
        // In a theme whose text has a contrast of 3.96 on its page, a
        // text at 4.43 reads.
        let mut pale = light();
        pale.text.body = rgb(120, 120, 140);
        pale.surface.background = rgb(245, 245, 245);
        let palette = pie(&["pie slice-1 text.body - headings.h1"], &pale);
        let found = palette.text(part("slice-1"), Some([220, 220, 220, 255]));
        assert_eq!(found, Some(rgb(200, 0, 0)));
        // A soft theme whose text and page both fail on a middle gray:
        // black or white.
        let mut soft = light();
        soft.text.body = rgb(90, 90, 90);
        soft.surface.background = rgb(200, 200, 200);
        let palette = pie(&["pie slice-1 text.body - text.body"], &soft);
        let found = palette.text(part("slice-1"), Some([128, 128, 128, 255]));
        assert_eq!(found, Some(BLACK));
    }

    #[test]
    fn a_text_reads_on_each_fill_an_author_can_write() {
        // By WCAG or as well as the page's text on the page, whatever
        // the theme.
        for (name, theme) in bundled() {
            let ground = theme.surface.background;
            let palette = Table::shipped().palette(Kind::Pie, &theme, ground);
            let least = READS.min(contrast(theme.text.body, ground));
            for step in 0..6 * 6 * 6u32 {
                let level = |nth: u32| (step / 6u32.pow(nth) % 6 * 51) as u8;
                let fill = [level(0), level(1), level(2), 255];
                let text = palette.text(part("title"), Some(fill)).unwrap();
                let found = contrast(text, rgb(fill[0], fill[1], fill[2]));
                assert!(found >= least, "{name}: {found} on {fill:?}");
            }
        }
    }

    #[test]
    fn a_theme_is_dark_when_its_page_is_darker_than_its_text() {
        assert!(!is_dark(&light()));
        assert!(is_dark(&dark()));
        assert!(is_dark(&Theme::default_dark()));
        // The text is the page's. A theme file that leaves the color of
        // plain code out has the default one, a light gray.
        let mut theme = light();
        theme.surface.background = rgb(245, 241, 232);
        theme.surface.foreground = rgb(248, 248, 242);
        assert!(!is_dark(&theme));
        let palette = Table::shipped().palette(Kind::Pie, &theme, theme.surface.background);
        assert_eq!(palette.text(part("title"), None), Some(theme.text.body));
        assert_eq!(palette.text(part("legend"), None), Some(theme.text.body));
    }

    #[test]
    fn a_fault_of_a_table_names_its_line() {
        let fault = |row: &str| {
            let whole = table_with(&[]);
            Table::parse(&format!("# a comment\n{row}\n{whole}")).unwrap_err()
        };
        for (row, what) in [
            ("pie", "pie is not a row"),
            (
                "pie title text.body",
                "a row has a fill, a line and a text, this one has 1 colors",
            ),
            (
                "pie title light - - - text.body",
                "a row has a fill, a line and a text, this one has 4 colors",
            ),
            ("cake title - - text.body", "cake is not a diagram"),
            (
                "pie crust - - text.body",
                "crust is not a part of a pie diagram",
            ),
            (
                "pie title text.body - text.body",
                "pie title: this part has no fill",
            ),
            (
                "pie outline - text.body text.body",
                "pie outline: this part has no text",
            ),
            (
                "pie slice-1 text.body text.body text.body",
                "pie slice-1: this part has no line",
            ),
            (
                "pie title - - -",
                "pie title: the text of this part needs a color",
            ),
            (
                "pie title - - surface.ink",
                "pie title: surface.ink is not a role of a theme",
            ),
            (
                "pie title - - text.body:60",
                "pie title: text.body:60 is not a role of a theme",
            ),
            (
                "pie title - - text.body:60+text.link:30",
                "pie title: the shares 60 and 30 do not add to 100",
            ),
            (
                "pie title - - text.body:60+text.link",
                "pie title: text.link is not a role with its share, as text.link:60",
            ),
            (
                "pie title - - text.body@101",
                "pie title: 101 is not a number from 0 to 100",
            ),
        ] {
            assert_eq!(fault(row), format!("line 2: {what}"));
        }
        // The title's row of the whole table is then a second one.
        let whole = table_with(&[]);
        let at = whole.lines().position(|row| row.starts_with("pie title "));
        let second = format!("line {}: pie title has a row already", at.unwrap() + 3);
        for row in ["pie title - - text.body", "pie title dark - - text.body"] {
            assert_eq!(fault(row), second);
        }
    }

    #[test]
    fn a_table_that_lacks_a_part_or_one_of_its_sides_is_refused() {
        let whole = table_with(&[]);
        assert!(Table::parse(&whole).is_ok());
        let row = "pie outline - text.body -";
        let with = |rows: &str| Table::parse(&whole.replace(row, rows));
        assert_eq!(with("").unwrap_err(), "pie outline has no row");
        assert_eq!(
            with("pie outline light - text.body -").unwrap_err(),
            "pie outline has no dark row"
        );
        assert_eq!(
            with("pie outline dark - text.body -").unwrap_err(),
            "pie outline has no light row"
        );
        assert!(with("pie outline dark - text.body -\npie outline light - - -").is_ok());
    }

    /// Random themes, as a user can write one: a bundled theme with up
    /// to five roles that have another color, a translucent one, or the
    /// color of the page. Whatever the theme, a line and a text are
    /// opaque, and a text on a fill the author wrote reads on it as
    /// well as the page's text on the page. In a theme that Oryx ships,
    /// each label reads, on the page and in a quote. What a poor theme
    /// gives to the other labels is printed and is not a fault of Oryx:
    /// `--nocapture` shows it.
    #[test]
    #[ignore]
    fn fuzz_palette() {
        let themes = bundled();
        let changes =
            prop::collection::vec((0..theme::ROLES.len(), any::<[u8; 4]>(), 0..3u8), 0..6);
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        // The labels under a contrast of 1.5: how many, and the worst.
        let poor: RefCell<BTreeMap<&str, (usize, f32, String)>> = RefCell::default();
        let themed = std::cell::Cell::new(0usize);
        // A case takes microseconds.
        for _ in 0..64 {
            proptest!(config, |(
                at in 0..themes.len(),
                changes in changes.clone(),
                fill in any::<[u8; 4]>(),
                clear in prop::bool::weighted(0.1),
                quoted in any::<bool>(),
            )| {
                let (name, shipped) = &themes[at];
                let mut theme = shipped.clone();
                let page = shipped.surface.background;
                for &(index, [r, g, b, a], how) in &changes {
                    *theme::role_mut(&mut theme, index) = match how {
                        0 => rgb(r, g, b),
                        1 => Rgba { r, g, b, a },
                        _ => page,
                    };
                }
                let page = theme.surface.background;
                let ground = if quoted { on(theme.blocks.quote_bg, page) } else { page };
                let palette = Table::shipped().palette(Kind::Pie, &theme, ground);
                let enough = READS.min(contrast(on(theme.text.body, ground), ground));
                themed.set(themed.get() + 1);
                let [r, g, b, a] = fill;
                let fill = [r, g, b, if clear { 0 } else { a }];
                let author = on(Rgba { r, g, b, a: fill[3] }, ground);
                for known in Kind::Pie.parts() {
                    let ink = part(known.name);
                    if known.line {
                        prop_assert!(palette.line(ink).is_none_or(|line| line.a == 255));
                    }
                    if !known.text {
                        continue;
                    }
                    let text = palette.text(ink, Some(fill)).expect("a text has a color");
                    let found = contrast(text, author);
                    prop_assert_eq!(text.a, 255);
                    prop_assert!(
                        found >= enough - 0.01,
                        "{}: {found} of {enough} on {fill:?}, {name} with {changes:?}",
                        known.name
                    );
                    let text = palette.text(ink, None).expect("a text has a color");
                    let under = palette.fill(ink).map_or(ground, |fill| on(fill, ground));
                    let found = contrast(text, under);
                    prop_assert_eq!(text.a, 255);
                    if changes.is_empty() {
                        // The percentages are lower, a known line.
                        let least = if known.fill { 2.1 } else { 3.0 };
                        prop_assert!(
                            found >= least,
                            "{}: {found} in {name}, quoted {quoted}", known.name
                        );
                    } else if found < 1.5 {
                        let mut poor = poor.borrow_mut();
                        let worst = poor
                            .entry(known.name)
                            .or_insert((0, f32::MAX, String::new()));
                        worst.0 += 1;
                        if found < worst.1 {
                            (worst.1, worst.2) = (found, format!("{name} with {changes:?}"));
                        }
                    }
                }
            });
        }
        println!("{} themes", themed.get());
        for (name, (count, worst, theme)) in poor.borrow().iter() {
            println!("{count:>6} under 1.5 for {name}, the worst {worst:.2} in {theme}");
        }
    }

    /// The shipped table with a fault in one row, as a hand makes one:
    /// a character or a word added, changed or taken out, a row twice
    /// or missing. No table stops the program. One that is refused is
    /// told by the number of the damaged line, or by the name of the
    /// part of that row.
    #[test]
    #[ignore]
    fn fuzz_table() {
        const MARKS: &[char] = &[
            '#', '@', ':', '+', '-', '.', ' ', '\t', '9', '0', '%', '\r', '\u{e9}', '\u{a0}',
            '\u{feff}',
        ];
        const WORDS: &[&str] = &[
            "light",
            "dark",
            "-",
            "pie",
            "title",
            "slice-3",
            "outline",
            "a.b",
            "text.body",
            "text.body@50",
            "text.body@101",
            "text.body@-1",
            "text.body@",
            "text.body:50+text.body:50",
            "text.body:50+text.body:60",
            "text.body:50+text.body:50@1@2",
            "surface.background",
        ];
        let whole: Vec<&str> = SHIPPED.lines().collect();
        let rows: Vec<usize> = (0..whole.len())
            .filter(|&at| !whole[at].trim().is_empty() && !whole[at].starts_with('#'))
            .collect();
        let config = ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        };
        for _ in 0..16 {
            proptest!(config, |(
                row in prop::sample::select(rows.clone()),
                how in 0..8u8,
                place in any::<prop::sample::Index>(),
                mark in prop::sample::select(MARKS),
                word in prop::sample::select(WORDS),
            )| {
                let before = whole[row];
                let mut chars: Vec<char> = before.chars().collect();
                let mut words: Vec<&str> = before.split_whitespace().collect();
                let after = match how {
                    0 => {
                        chars.remove(place.index(chars.len()));
                        vec![chars.iter().collect()]
                    }
                    1 => {
                        chars.insert(place.index(chars.len() + 1), mark);
                        vec![chars.iter().collect()]
                    }
                    2 => {
                        let at = place.index(chars.len());
                        chars[at] = mark;
                        vec![chars.iter().collect()]
                    }
                    3 => {
                        words.remove(place.index(words.len()));
                        vec![words.join(" ")]
                    }
                    4 => {
                        words.insert(place.index(words.len() + 1), word);
                        vec![words.join(" ")]
                    }
                    5 => {
                        let at = place.index(words.len());
                        words[at] = word;
                        vec![words.join(" ")]
                    }
                    6 => vec![before.to_string(); 2],
                    _ => Vec::new(),
                };
                let mut lines: Vec<String> = whole.iter().map(|line| line.to_string()).collect();
                lines.splice(row..=row, after.iter().cloned());
                let Err(fault) = Table::parse(&lines.join("\n")) else {
                    return Ok(());
                };
                let numbered = [row + 1, row + after.len()]
                    .iter()
                    .any(|line| fault.starts_with(&format!("line {line}:")));
                // The part of the row, before the fault and after it.
                let of = |row: &str| row.split_whitespace().nth(1).map(str::to_string);
                let named = std::iter::once(before)
                    .chain(after.iter().map(String::as_str))
                    .filter_map(of)
                    .any(|part| fault.split([' ', ':']).any(|word| word == part));
                prop_assert!(numbered || named, "{before:?} to {after:?}: {fault}");
            });
        }
    }
}
