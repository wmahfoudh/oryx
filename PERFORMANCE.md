# Performance

I check the speed of Oryx before every release, on my daily machine: a 2019 laptop with an Intel Core i7-8565U, 16 GB of RAM, an NVMe drive, and no dedicated GPU. A release ships only if it matches the previous version's speed, or if any regression has a clear, justified cause.

This page has three parts:

- [Oryx 1.4.0 compared with 1.3.0](#oryx-140-compared-with-130)
- [Oryx beside other editors](#oryx-beside-other-editors)
- [The figures of Oryx 1.4.0](#the-figures-of-oryx-140)

## Oryx 1.4.0 compared with 1.3.0

This release is about big files, so the comparison is on big files. Both versions were measured on 29 November 2026, one after the other, one run each.

| File | Measure | 1.4.0 | 1.3.0 |
|---|---|---|---|
| A playlist of 194 MB (1.4 million lines) | Open, until Oryx is idle | 7 s | 22 s |
| | In the editor, a letter typed on the first line | 0.1 s | 3 s |
| | In the editor, `Ctrl+End` | 0.04 s | 37 s |
| | In the editor, go to a line in the middle | 0.2 s | 21 s |
| | In the editor, save | 0.3 s | 38 s |
| A JSON file of 35 MB on one line | Open, until Oryx is idle | 1 s | 12 s |
| | Highest memory | 109 MB | 183 MB |
| A Rust file of 50 MB | Open, until the whole file is colored | 143 s | 142 s |
| | Highest memory | 512 MB | 511 MB |
| An 8 MB Markdown file | Open, until Oryx is idle | 3 s | 3 s |
| | Memory once loaded | 178 MB | 172 MB |
| The Oryx program on Linux | Size | 22.6 MB | 22.3 MB |

For a key in the editor, the figure is how long the window is busy after the key. The figures of 1.3.0 there are a minimum: its window was still busy when the next key came.

1.4.0 is not ahead everywhere:

- A big code file takes as long to color as before.
- The 8 MB Markdown file takes 6 MB more memory. It is an acceptable regression: the data of each line changed. Its position is now stored in 64 bits (`f64`), which places the lines exactly far down a big file, and it has two more fields.
- The program is 0.3 MB bigger.

## Oryx beside other editors

I measure Oryx beside other editors to see where it stands and what to improve. The results are relative: one machine, two files, one run per editor. They are not a ranking, and the other editors do many things that Oryx does not.

**How it was measured:** on 30 November 2026, each editor on its first launch, with its default settings and no language server. The two files are a Rust file of 50 MB (1.7 million lines) and [`markdown-challenge.md`](examples/markdown-challenge.md), an 8 MB Markdown file. The figures are rounded.

**The editors:** Zed 1.30.2, VS Code 1.138.0, Sublime Text 4 (build 4215), Kate 26.08.3, Lapce 0.4.6, MarkText 0.23.0, Typora 1.14.9 and Obsidian 1.15.1.

### Strengths

On the Rust file:

- The code has its colors in under a second in Oryx and in Kate. Zed took about 23 s. VS Code, Sublime Text and Lapce showed the file with no colors (VS Code says it turns them off for a file this large).
- A jump to a line 1.5 million lines down took under 0.3 s in Oryx, Zed, VS Code and Sublime Text. Lapce took about 2 s and Kate about 9 s.
- With Page Down held for 5 seconds, Oryx drew a page at each repeat of the key. Zed's window stopped for more than 10 s.

On the Markdown file:

- Oryx showed the page in under a second. Zed's preview took about 6 s, Obsidian about 9 s and VS Code's preview about 40 s. MarkText had not shown it after 100 s, and Typora said that the file is too large.
- After `Ctrl+End`, Oryx was at the end of the page in about a second and Zed's preview in about 2 s. Obsidian did not reach it.
- Oryx used about 550 MB of memory, Obsidian 1.3 GB, VS Code 2 GB and Zed 2.6 GB.
- Opened as text for editing, the file had its colors in under a second in Oryx and after about 12 s in Zed.

### Weaknesses

- After it opens the Rust file, Oryx keeps one CPU core busy for about three minutes, to color the whole file. Kate used about 10 seconds of CPU and also shows the code with its colors.
- On the Markdown file opened as text, Oryx used about 110 seconds of CPU for its colors and Zed about 40.
- Oryx used about 600 MB of memory on the Rust file. Sublime Text used 200 MB. VS Code and Kate used a little less than Oryx.
- While Page Down is held, Oryx shows the text with no colors. The colors come back when you release the key.
- Sublime Text scrolls more smoothly. It drew about 270 frames in the 5 seconds, and Oryx about 120.

## The figures of Oryx 1.4.0

The first table tracks execution time. **First screen** measures the total time from reading the file to displaying the initial view, staying flat at 40 ms regardless of file size. The next three columns cover background work performed while you read: parsing Markdown for the remainder of the document (0 ms for plain source files), laying out the remaining content, and applying syntax highlighting. **PDF export** measures full-document export time.

| File | First screen | Rest read | Rest laid out | Code colors | PDF export |
|---|---|---|---|---|---|
| 1 MB markdown | 40 ms | 30 ms | 0.19 s | 0.67 s | 0.95 s |
| 1 MB source code | 40 ms | 0 ms | 5 ms | 2.8 s | 0.92 s |
| 8 MB markdown | 40 ms | 262 ms | 1.5 s | 5.8 s | 9.2 s |
| 8 MB source code | 40 ms | 0 ms | 36 ms | 24.1 s | 8.0 s |

The second table tracks memory usage. **Once loaded** shows steady-state memory after background processing completes, **Highest** shows maximum memory used during loading, and **PDF export** shows the additional memory allocated while exporting.

| File | Once loaded | Highest | PDF export |
|---|---|---|---|
| 1 MB markdown | 22 MB | 34 MB | +11 MB |
| 1 MB source code | 11 MB | 12 MB | +9 MB |
| 8 MB markdown | 178 MB | 255 MB | +41 MB |
| 8 MB source code | 88 MB | 95 MB | +10 MB |

To test large-file performance yourself, the [examples](examples/) folder includes `markdown-challenge.md`, an 8 MB Markdown file of real text.

Books and comics follow the same progressive loading model: initial chapters or pages appear immediately while the rest loads in the background. The third table measures time to first display for ebooks and comics.

| Book | Format | Opens in |
|---|---|---|
| *The Adventures of Sherlock Holmes* | EPUB | 5 ms |
| A book of 300 chapters (1.6 MB) | FB2 | 16 ms |
| A book of 300 chapters (1.6 MB) | MOBI | 9 ms |
| A comic of 40 pages | CBZ | 1 ms |
| The same comic | CBR | 4 ms |

The 210 pages of *The Adventures of Sherlock Holmes* export to PDF in 0.6 s.

The benchmark suite and its test files are in the repository:

```sh
cargo test --release --test perf -- --ignored --nocapture --test-threads=1      # the timings
cargo test --release --test perf_mem -- --ignored --nocapture --test-threads=1  # the memory
```
