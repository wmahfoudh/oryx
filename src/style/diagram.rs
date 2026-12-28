//! The colors of a diagram: a table that gives each part of each type
//! of diagram a mix of two roles of the theme.
//!
//! A diagram has no color of its own. `oryx-mermaid` names the part a
//! fill, a line or a label belongs to, and the table says what that
//! part looks like in a light theme and in a dark one. The shipped
//! table is `diagrams.txt`, built into the binary. The same text read
//! from a file is a table too, so a look can be tuned with no build.

use std::sync::OnceLock;

use oryx_mermaid::{Ink, Kind};

use super::theme::{self, Rgba, Theme};

const SHIPPED: &str = include_str!("diagrams.txt");

/// The values of a row: the diagram, the part, then three values for
/// light themes and three for dark themes.
const VALUES: usize = 8;

/// One color of a row: a first role of the theme with its share in
/// percent, a second role with the rest, and the opacity in percent.
/// The roles are indexes in `theme::ROLES`. The opacity of a role is
/// not read: the row's opacity is the one that counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mix {
    first: u8,
    share: u8,
    second: u8,
    opacity: u8,
}

impl Mix {
    fn color(self, theme: &Theme) -> Rgba {
        let first = theme::role(theme, usize::from(self.first));
        let second = theme::role(theme, usize::from(self.second));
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

/// A part of a diagram in a light theme and in a dark one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Row {
    light: Mix,
    dark: Mix,
}

/// The table: for each type of diagram, a row for each of its parts,
/// in the order of `Kind::parts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    kinds: Vec<(Kind, Vec<Row>)>,
}

impl Table {
    /// The table built into the binary.
    pub fn shipped() -> &'static Table {
        static TABLE: OnceLock<Table> = OnceLock::new();
        TABLE.get_or_init(|| Table::parse(SHIPPED).expect("the shipped table of colors reads"))
    }

    /// Reads a table. A table is whole or it is refused, with the line
    /// of the fault: each part of each type has one row, and each row
    /// names a part.
    pub fn parse(text: &str) -> Result<Table, String> {
        let mut kinds: Vec<(Kind, Vec<Option<Row>>)> = Kind::ALL
            .iter()
            .map(|kind| (*kind, vec![None; kind.parts().len()]))
            .collect();
        for (index, line) in text.lines().enumerate() {
            let fault = |what: String| format!("line {}: {what}", index + 1);
            let line = line.split('#').next().unwrap_or_default();
            let values: Vec<&str> = line.split_whitespace().collect();
            if values.is_empty() {
                continue;
            }
            if values.len() != VALUES {
                return Err(fault(format!(
                    "a row has {VALUES} values, this one has {}",
                    values.len()
                )));
            }
            let Some((kind, rows)) = kinds.iter_mut().find(|(kind, _)| kind.name() == values[0])
            else {
                return Err(fault(format!("{} is not a diagram", values[0])));
            };
            let Some(part) = kind.parts().iter().position(|part| *part == values[1]) else {
                return Err(fault(format!(
                    "{} is not a part of a {} diagram",
                    values[1],
                    kind.name()
                )));
            };
            if rows[part].is_some() {
                return Err(fault(format!(
                    "{} {} has a row already",
                    values[0], values[1]
                )));
            }
            rows[part] = Some(Row {
                light: mix(&values[2..5]).map_err(fault)?,
                dark: mix(&values[5..8]).map_err(fault)?,
            });
        }
        let mut table = Vec::with_capacity(kinds.len());
        for (kind, rows) in kinds {
            let mut whole = Vec::with_capacity(rows.len());
            for (part, row) in rows.into_iter().enumerate() {
                let Some(row) = row else {
                    return Err(format!("{} {} has no row", kind.name(), kind.parts()[part]));
                };
                whole.push(row);
            }
            table.push((kind, whole));
        }
        Ok(Table { kinds: table })
    }

    /// The colors of the parts of one type of diagram in a theme.
    pub fn palette(&self, kind: Kind, theme: &Theme) -> Palette {
        let dark = is_dark(theme);
        let parts = self
            .kinds
            .iter()
            .find(|(of, _)| *of == kind)
            .map(|(_, rows)| {
                rows.iter()
                    .map(|row| if dark { row.dark } else { row.light }.color(theme))
                    .collect()
            })
            .unwrap_or_default();
        Palette {
            parts,
            ground: theme.surface.background,
            plain: theme.surface.foreground,
        }
    }
}

/// The three values of a color: `role:share role:share opacity`.
fn mix(values: &[&str]) -> Result<Mix, String> {
    let (first, share) = entry(values[0])?;
    let (second, rest) = entry(values[1])?;
    if u32::from(share) + u32::from(rest) != 100 {
        return Err(format!("the shares {share} and {rest} do not add to 100"));
    }
    Ok(Mix {
        first,
        share,
        second,
        opacity: percent(values[2])?,
    })
}

/// A role of the theme with its share: `headings.h1:60`.
fn entry(value: &str) -> Result<(u8, u8), String> {
    let Some((name, share)) = value.split_once(':') else {
        return Err(format!(
            "{value} is not a role with its share, as text.link:60"
        ));
    };
    let role = theme::ROLES
        .iter()
        .position(|(group, key)| {
            name.split_once('.')
                .is_some_and(|(g, k)| g == *group && k == *key)
        })
        .ok_or_else(|| format!("{name} is not a role of a theme"))?;
    Ok((role as u8, percent(share)?))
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
    luma(theme.surface.background) < luma(theme.surface.foreground)
}

fn luma(color: Rgba) -> f32 {
    0.2126 * f32::from(color.r) + 0.7152 * f32::from(color.g) + 0.0722 * f32::from(color.b)
}

/// The colors of one type of diagram in one theme, by part.
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    parts: Vec<Rgba>,
    /// The page's background and the color of its text.
    ground: Rgba,
    plain: Rgba,
}

impl Palette {
    /// The color of a fill, with its opacity. A color the author wrote
    /// wins over the part's, and the opacity the author wrote
    /// multiplies the color's. A part the table does not know has the
    /// color of the page's text: a painter does not stop on it.
    pub fn ink(&self, ink: Ink) -> Rgba {
        let color = match ink.author {
            Some([r, g, b, a]) => Rgba { r, g, b, a },
            None => self
                .parts
                .get(usize::from(ink.part))
                .copied()
                .unwrap_or(self.plain),
        };
        Rgba {
            a: ((u32::from(color.a) * u32::from(ink.opacity) + 127) / 255) as u8,
            ..color
        }
    }

    /// The color of a label. A text has no opacity on a page, so the
    /// opacity of its color is a mix with the page's background.
    pub fn text(&self, ink: Ink) -> Rgba {
        self.opaque(ink)
    }

    /// The color of a line. A PDF page has a state for the opacity of
    /// a fill and none for a line's, so a line is as a text on the page
    /// and in the PDF: its opacity is a mix with the page's background.
    pub fn line(&self, ink: Ink) -> Rgba {
        self.opaque(ink)
    }

    fn opaque(&self, ink: Ink) -> Rgba {
        let color = self.ink(ink);
        let share = u32::from(color.a);
        let mix = |c: u8, ground: u8| {
            ((u32::from(c) * share + u32::from(ground) * (255 - share) + 127) / 255) as u8
        };
        Rgba {
            r: mix(color.r, self.ground.r),
            g: mix(color.g, self.ground.g),
            b: mix(color.b, self.ground.b),
            a: 255,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r, g, b, a: 255 }
    }

    /// A theme of four known colors: a white page, black text, a red
    /// first heading and a blue link.
    fn light() -> Theme {
        let mut theme = Theme::default_dark();
        theme.surface.background = rgb(255, 255, 255);
        theme.surface.foreground = rgb(0, 0, 0);
        theme.headings.h1 = rgb(200, 0, 0);
        theme.text.link = rgb(0, 0, 200);
        theme
    }

    fn dark() -> Theme {
        let mut theme = light();
        theme.surface.background = rgb(0, 0, 0);
        theme.surface.foreground = rgb(255, 255, 255);
        theme
    }

    /// A whole table whose rows are all `row`, but the title's.
    fn table_with(title: &str, row: &str) -> String {
        let mut text = String::new();
        for kind in Kind::ALL {
            for part in kind.parts() {
                let values = if *part == "title" { title } else { row };
                text.push_str(&format!("{} {part} {values}\n", kind.name()));
            }
        }
        text
    }

    const PLAIN: &str =
        "surface.foreground:100 surface.background:0 100 surface.foreground:100 surface.background:0 100";

    fn part(kind: Kind, name: &str) -> Ink {
        let part = kind.parts().iter().position(|part| *part == name).unwrap();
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

    #[test]
    fn each_row_of_the_shipped_table_names_a_part_once() {
        let mut rows = 0;
        for line in SHIPPED.lines() {
            let values: Vec<&str> = line.split('#').next().unwrap().split_whitespace().collect();
            if values.is_empty() {
                continue;
            }
            rows += 1;
            let kind = Kind::ALL
                .iter()
                .find(|kind| kind.name() == values[0])
                .unwrap_or_else(|| panic!("{} is not a diagram", values[0]));
            assert!(kind.parts().contains(&values[1]), "{line}");
        }
        let parts: usize = Kind::ALL.iter().map(|kind| kind.parts().len()).sum();
        assert_eq!(rows, parts);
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
        let palette = Table::shipped().palette(Kind::Pie, theme);
        (1..=12)
            .map(|slice| palette.ink(part(Kind::Pie, &format!("slice-{slice}"))))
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
    fn a_color_is_the_mix_of_two_roles_by_their_shares() {
        let text = table_with(
            "headings.h1:60 surface.background:40 100 text.link:25 surface.foreground:75 50",
            PLAIN,
        );
        let table = Table::parse(&text).unwrap();
        let title = part(Kind::Pie, "title");
        // 200 at 60% with 255 at 40%, and 0 with 255.
        assert_eq!(
            table.palette(Kind::Pie, &light()).ink(title),
            rgb(222, 102, 102)
        );
        // The dark values in a dark theme: the link at 25% with the
        // white text, at half opacity.
        assert_eq!(
            table.palette(Kind::Pie, &dark()).ink(title),
            Rgba {
                r: 191,
                g: 191,
                b: 241,
                a: 128
            }
        );
    }

    #[test]
    fn the_opacity_of_a_label_is_a_mix_with_the_page() {
        let text = table_with(
            "headings.h1:100 surface.background:0 50 headings.h1:100 surface.background:0 50",
            PLAIN,
        );
        let table = Table::parse(&text).unwrap();
        let title = part(Kind::Pie, "title");
        let palette = table.palette(Kind::Pie, &light());
        assert_eq!(palette.ink(title).a, 128);
        assert_eq!(palette.text(title), rgb(227, 127, 127));
        assert_eq!(
            table.palette(Kind::Pie, &dark()).text(title),
            rgb(100, 0, 0)
        );
    }

    #[test]
    fn a_color_the_author_wrote_wins_over_the_part_s() {
        let palette = Table::shipped().palette(Kind::Pie, &light());
        let ink = Ink {
            author: Some([1, 2, 3, 255]),
            ..part(Kind::Pie, "slice-1")
        };
        assert_eq!(palette.ink(ink), rgb(1, 2, 3));
        // The opacity the author wrote multiplies the color's, the
        // author's color or the part's.
        let half = Ink {
            opacity: 128,
            ..ink
        };
        assert_eq!(
            palette.ink(half),
            Rgba {
                a: 128,
                ..rgb(1, 2, 3)
            }
        );
        let part = part(Kind::Pie, "slice-1");
        let whole = palette.ink(part);
        let faint = palette.ink(Ink {
            opacity: 51,
            ..part
        });
        assert_eq!(u32::from(faint.a), (u32::from(whole.a) * 51 + 127) / 255);
        assert_eq!(palette.ink(Ink { opacity: 0, ..part }).a, 0);
        assert_eq!(palette.text(ink), rgb(1, 2, 3));
    }

    #[test]
    fn the_opacity_of_a_line_is_a_mix_with_the_page() {
        let palette = Table::shipped().palette(Kind::Pie, &light());
        let ink = Ink {
            author: Some([200, 0, 0, 128]),
            ..part(Kind::Pie, "slice-line")
        };
        assert_eq!(palette.ink(ink).a, 128);
        assert_eq!(palette.line(ink), rgb(227, 127, 127));
        assert_eq!(palette.line(ink), palette.text(ink));
    }

    #[test]
    fn a_theme_is_dark_when_its_page_is_darker_than_its_text() {
        assert!(!is_dark(&light()));
        assert!(is_dark(&dark()));
        assert!(is_dark(&Theme::default_dark()));
    }

    #[test]
    fn a_fault_of_a_table_names_its_line() {
        let whole = table_with(PLAIN, PLAIN);
        let with = |row: &str| Table::parse(&format!("# a comment\n{row}\n{whole}")).unwrap_err();
        assert_eq!(
            with("pie title surface.foreground:100"),
            "line 2: a row has 8 values, this one has 3"
        );
        assert_eq!(
            with(&format!("cake title {PLAIN}")),
            "line 2: cake is not a diagram"
        );
        assert_eq!(
            with(&format!("pie crust {PLAIN}")),
            "line 2: crust is not a part of a pie diagram"
        );
        assert_eq!(
            with(&format!(
                "pie title {}",
                PLAIN.replace("surface.foreground", "surface.ink")
            )),
            "line 2: surface.ink is not a role of a theme"
        );
        assert_eq!(
            with(&format!("pie title {}", PLAIN.replacen(":100", ":90", 1))),
            "line 2: the shares 90 and 0 do not add to 100"
        );
        assert_eq!(
            with(&format!(
                "pie title {}",
                PLAIN.replacen(" 100 ", " 101 ", 1)
            )),
            "line 2: 101 is not a number from 0 to 100"
        );
        assert_eq!(
            with(&format!("pie title {}", PLAIN.replacen(":100", "", 1))),
            "line 2: surface.foreground is not a role with its share, as text.link:60"
        );
        // The title's row of the whole table is then a second one.
        assert_eq!(
            with(&format!("pie title {PLAIN}")),
            "line 3: pie title has a row already"
        );
    }

    #[test]
    fn a_table_that_lacks_a_part_is_refused() {
        let whole = table_with(PLAIN, PLAIN);
        let short: String = whole
            .lines()
            .filter(|line| !line.starts_with("pie outline "))
            .map(|line| format!("{line}\n"))
            .collect();
        assert_eq!(Table::parse(&short).unwrap_err(), "pie outline has no row");
        assert!(Table::parse(&whole).is_ok());
    }
}
