# Performance

Oryx's performance is checked before every release on a 2019 laptop with an Intel Core i7-8565U, 16 GB of RAM, an NVMe drive, and no dedicated GPU. It's a way to prove improvements and to monitor regressions. A release ships when it's faster, and possible regressions should be justified.

This page has three parts:

- [Oryx 1.5.0 compared with earlier versions](#oryx-150-compared-with-earlier-versions)
- [Oryx beside other editors](#oryx-beside-other-editors)
- [The figures of Oryx 1.5.0](#the-figures-of-oryx-150)

## Oryx 1.5.0 compared with earlier versions

1.5.0 and 1.4.0 were measured on 21 December 2026, in the same hour, after the laptop had rested, one run each. The figures of 1.4.0 can differ slightly from the ones on its own page, measured on another day. The 1.3.0 column comes from the measurement of 29 November 2026. A blank cell was not measured.

| File | Measure | 1.5.0 | 1.4.0 | 1.3.0 |
|---|---|---|---|---|
| A Rust file of 8 MB | Open, until the whole file is colored | 7 s | 22 s | |
| A Rust file of 50 MB | Open, until the whole file is colored | 36 s | 138 s | 142 s |
| | Highest memory | 531 MB | 514 MB | 511 MB |
| [`markdown-challenge.md`](examples/markdown-challenge.md) (8 MB) | Open, until Oryx is idle | 3 s | 3 s | 3 s |
| | `Ctrl+E`, until the source is colored | 3 s | 79 s | 79 s |
| | Highest memory, with the editor open | 1,062 MB | 1,239 MB | 1,207 MB |
| [`FEATURES.md`](FEATURES.md) | A key in the editor, typing | 6.8 ms | 26 ms | |
| | A key held down | 7.5 ms | 13.6 ms | |
| | A key, with typewriter mode and focus mode on | 7.1 ms | | |
| A playlist of 194 MB (1.4 million lines) | Open, until Oryx is idle | 5 s | 5 s | 22 s |
| | In the editor, a letter typed on the first line | 0.07 s | 0.09 s | 3 s |
| A JSON file of 35 MB on one line | Open, until Oryx is idle | 1 s | 1 s | 12 s |
| The Oryx program on Linux | Size | 23.0 MB | 22.6 MB | 22.3 MB |

For a key in the editor, the figure is how long the window is busy after the key. The figure of 1.3.0 on the playlist is a minimum: its window was still busy when the next key came.

1.5.0 is not ahead everywhere:

- The PDF export takes about 5% longer. In exchange, the text you copy or search in the PDF is right: accents and other marks, joined letters and tabs come out as they were typed.
- A big code file takes about 18 MB more memory at its peak. The new coloring engine keeps more working memory, and it colors the file three to four times sooner.
- The program is about 0.5 MB bigger.

## Oryx beside other editors

In November 2026, I measured Oryx 1.4.0 beside eight well-known editors, on a 50 MB Rust file and on an 8 MB Markdown file. Oryx showed the Markdown page in under a second. The five other editors that render Markdown took from 6 to 40 seconds, or did not show it. On the Rust file, Oryx showed the code with its colors in under a second, as did Kate. This is a way for me to see where we lag behind similar editors and what needs to be improved next.

To compare editors yourself on Markdown, where Oryx shines, **render** [`markdown-challenge.md`](examples/markdown-challenge.md) in each. It is 8 MB of real content crafted to break the most capable Markdown renderers.

## The figures of Oryx 1.5.0

These tables come from the test suite. It generates its own files, a Markdown page and a source file of 1 MB and of 8 MB, and times each step inside the program, with no window.

The first table tracks execution time. **First screen** is the time Oryx spends reading the start of the file before it lays out the first page. Oryx stops reading at 40 ms and reads the rest in the background, so the figure stays at 40 ms for big files. The next three columns cover background work performed while you read: parsing the rest of the Markdown (0 ms for source files), laying out the rest, and the colors of the code. **PDF export** measures full-document export time.

| File | First screen | Rest read | Rest laid out | Code colors | PDF export |
|---|---|---|---|---|---|
| Generated Markdown, 1 MB | 29 ms | 30 ms | 0.19 s | 0.21 s | 0.99 s |
| Generated source code, 1 MB | 40 ms | 0 ms | 5 ms | 0.80 s | 0.94 s |
| Generated Markdown, 8 MB | 39 ms | 250 ms | 1.6 s | 2.0 s | 9.2 s |
| Generated source code, 8 MB | 40 ms | 0 ms | 35 ms | 7.7 s | 7.6 s |

The second table tracks memory usage, counted by the test. **Once loaded** shows steady-state memory after background processing completes, **Highest** shows maximum memory used during loading, and **PDF export** shows the additional memory allocated while exporting.

| File | Once loaded | Highest | PDF export |
|---|---|---|---|
| Generated Markdown, 1 MB | 22 MB | 34 MB | +10 MB |
| Generated source code, 1 MB | 11 MB | 12 MB | +9 MB |
| Generated Markdown, 8 MB | 178 MB | 255 MB | +41 MB |
| Generated source code, 8 MB | 88 MB | 95 MB | +10 MB |

Books and comics follow the same progressive loading model: initial chapters or pages appear immediately while the rest loads in the background. The third table measures time to first display for ebooks and comics.

| Book | Format | Opens in |
|---|---|---|
| *The Adventures of Sherlock Holmes* | EPUB | 4 ms |
| A book of 300 chapters (1.6 MB) | FB2 | 16 ms |
| A book of 300 chapters (1.6 MB) | MOBI | 10 ms |
| A comic of 40 pages | CBZ | 1 ms |
| The same comic | CBR | 5 ms |

The 210 pages of *The Adventures of Sherlock Holmes* export to PDF in 0.6 s.

The benchmark suite and its test files are in the repository:

```sh
cargo test --release --test perf -- --ignored --nocapture --test-threads=1      # the timings
cargo test --release --test perf_mem -- --ignored --nocapture --test-threads=1  # the memory
```
