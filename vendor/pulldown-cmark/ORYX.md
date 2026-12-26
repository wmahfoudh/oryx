# Oryx's copy of pulldown-cmark

This folder is the source of [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark) 0.13.6 as published on crates.io, under its MIT license (`LICENSE`). Oryx builds it in place of the crate from crates.io, through `[patch.crates-io]` in its `Cargo.toml`.

## Why

In pulldown-cmark 0.13.6 a `$` with no space before it closes an inline formula, a price in bold among them. In `**$300.50** vs **$245.00**` the text between the two signs was taken as a formula, and the bold, the links and the code spans between two prices were lost.

The main branch of pulldown-cmark corrects it since 22 May 2026 ([change 1098](https://github.com/pulldown-cmark/pulldown-cmark/pull/1098)): a `$` before a digit closes no inline formula. It is the rule of pandoc, commonmark-hs and comrak. No release has the change (read on 26 December 2026).

## What was changed

- `src/firstpass.rs`: the change 1098, marked `Oryx:`. A `$` can close an inline formula only when no digit follows it.
- `src/scanners.rs`: `is_ascii_numeric`, which the change adds, marked `Oryx:`.
- `Cargo.toml`: the examples, the tests and the build script are not copied, so their sections are gone, with the development dependencies, the `readme` line and the `gen-tests` feature, which the build script alone reads.

The rest of `src/` is the published source, byte for byte.

## When it goes

When pulldown-cmark releases a version that has the change 1098, the patch and this folder are removed and Oryx moves to that version. The tests `currency_pins_pulldown_math_events` and `the_marks_between_two_prices_are_read` of `src/doc/markdown.rs` fail on a pulldown-cmark without the change.
