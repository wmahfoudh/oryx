//! The flowchart: its parser, its layout and the names of its parts.

mod layout;
mod model;
mod parse;
mod scan;
#[cfg(test)]
mod tests;

pub(crate) use layout::{draw, PARTS};
pub(crate) use model::{Curve, Draft};
pub(crate) use parse::read;

use crate::error::Error;
use crate::limits::Limits;
use crate::parse::Meta;

/// A flowchart as its source says it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Flowchart {
    /// The title of the front matter.
    pub title: Option<String>,
    pub draft: Draft,
    pub config: Config,
}

/// What a config changes in a flowchart.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Config {
    pub curve: Option<Curve>,
    /// The width at which a text is cut, and the least one that a box has
    /// room for.
    pub wrap: f64,
    pub least: f64,
    /// Between two boxes side by side, and between two ranks.
    pub box_gap: Option<f64>,
    pub rank_gap: Option<f64>,
    /// Whether a group with no direction has the one of the flowchart.
    pub inherit_dir: bool,
}

/// The width of a text before it is cut.
const WRAP: f64 = 120.0;
/// The largest length that a config can ask for, and the least room that
/// an arrow needs between two ranks.
const LARGEST: f64 = 2_000.0;
const LEAST_RANK: f64 = 20.0;

impl Default for Config {
    fn default() -> Config {
        Config {
            curve: None,
            wrap: WRAP,
            least: 0.0,
            box_gap: None,
            rank_gap: None,
            inherit_dir: false,
        }
    }
}

pub(crate) fn parse(input: &str, limits: &Limits) -> Result<Flowchart, Error> {
    let draft = read(input, limits)?;
    if draft.boxes.is_empty() && draft.groups.is_empty() {
        return Err(Error::Empty);
    }
    Ok(Flowchart {
        title: None,
        draft,
        config: Config::default(),
    })
}

impl Flowchart {
    /// Takes the title and the config of the preamble.
    pub(crate) fn configure(&mut self, meta: &Meta) {
        self.title.clone_from(&meta.title);
        let text = |key: &str| meta.config.get(key).map(|value| value.trim());
        let length = |key: &str| {
            let value = text(key)?.parse::<f64>().ok()?;
            (0.0..=LARGEST).contains(&value).then_some(value)
        };
        let curve = text("flowchart.curve").or_else(|| text("curve"));
        self.config = Config {
            curve: curve.and_then(Curve::named),
            wrap: length("flowchart.wrappingWidth")
                .filter(|width| *width > 0.0)
                .unwrap_or(WRAP),
            least: length("flowchart.minNodeWidth").unwrap_or(0.0),
            box_gap: length("flowchart.nodeSpacing"),
            rank_gap: length("flowchart.rankSpacing").map(|gap| gap.max(LEAST_RANK)),
            inherit_dir: text("flowchart.inheritDir") == Some("true"),
        };
    }
}
