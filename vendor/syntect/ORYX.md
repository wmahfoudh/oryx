# Oryx's copy of syntect

This folder is the source of [syntect](https://github.com/trishume/syntect) 5.3.0 as published on crates.io, under its MIT license (`LICENSE.txt`). Oryx builds it in place of the crate from crates.io, through `[patch.crates-io]` in its `Cargo.toml`.

## Why

Syntect 5.3.0 asks for fancy-regex 0.16. With fancy-regex 0.21 the same grammars give the same colors several times faster: 8 MB of Rust in 5.6 s instead of 21.2 s, and 8 MB of Markdown source in 1.6 s instead of 58 s (measured on 3 December 2026).

## What was changed

- `Cargo.toml`: fancy-regex is at 0.21.0. The examples, the tests and the benches are not copied, so their sections are gone, with the development dependencies.
- `src/parsing/regex.rs`: the expression is built with `seek(true)`, as syntect's main branch does. The lines are marked `Oryx:`.

The rest of `src/` and `assets/` is the published source, byte for byte.

## When it goes

When syntect releases a version that uses fancy-regex 0.20 or later, the patch and this folder are removed and Oryx moves to that version. That release changes the grammars and the interface of the parser, so the move is a task with its own checks.
