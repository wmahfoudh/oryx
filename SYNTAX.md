---
title: Oryx syntax reference
description: How to write everything Oryx can show
---

# Oryx syntax reference

This page shows how to write everything that Oryx can show, in markdown and in HTML. Each example is there twice: first what you type, in a code block, then the result under it. If you read this page on GitHub, some results are not shown (definition lists, highlight, subscript, superscript, abbreviations, heading IDs). Open it in Oryx to see them.

Oryx reads CommonMark, the GitHub Flavored Markdown extensions (tables, task lists, strikethrough, footnotes, alerts and math), and the extended syntax listed by the Markdown Guide (heading IDs, definition lists, subscript, superscript, highlight, abbreviations). It also reads emoji names, smart punctuation, a YAML front matter block, and the HTML that GitHub allows in a README.

## Headings

```markdown
# Heading 1
## Heading 2
### Heading 3
#### Heading 4
##### Heading 5
###### Heading 6

Setext Heading 1
================

Setext Heading 2
----------------
```

Levels 1 and 2 are the title and the section headings of this file. The four smaller levels, rendered:

### Heading 3
#### Heading 4
##### Heading 5
###### Heading 6

The headings are listed in the outline of the sidebar. You can link to a heading with the anchor made from its text, as on GitHub: `[Math](#math)`. When the same heading is there several times, the second one has `-1` at the end of its anchor, and the third one `-2`.

### Heading IDs

You can choose the anchor of a heading: write it in braces at the end of the line. The braces are not shown.

```markdown
### A heading with its own id {#custom-id}

[A link to it](#custom-id)
```

### A heading with its own id {#custom-id}

[A link to it](#custom-id)

## Paragraphs and line breaks

A blank line separates paragraphs. To start a new line inside a paragraph, end the line with two spaces or a backslash. Without them, the next line continues the same line.

```markdown
First paragraph.

Second paragraph, with a line ending in two spaces  
and one in a backslash\
before a plain line ending
that joins.
```

First paragraph.

Second paragraph, with a line ending in two spaces  
and one in a backslash\
before a plain line ending
that joins.

## Inline styles

```markdown
**bold**  *italic*  ***bold italic***  ~~strikethrough~~  `inline code`

Smart punctuation: "quotes", 'quotes', dashes -- and ---, ellipsis...
```

**bold**  *italic*  ***bold italic***  ~~strikethrough~~  `inline code`

Smart punctuation: "quotes", 'quotes', dashes -- and ---, ellipsis...

### Highlight

To highlight some words, put two equal signs or two colons before and after them. The marks work only at the start and at the end of a word: `std::vector` in a sentence is not changed.

```markdown
==highlighted with equal signs== and ::highlighted with colons::
```

==highlighted with equal signs== and ::highlighted with colons::

### Subscript and superscript

Put a tilde before and after a character to write it below the line, and a caret to write it above. If the text between two tildes has a space, it is struck through, as on GitHub.

```markdown
H~2~O and CO~2~, E = mc^2^ and x^10^, and ~a struck word~
```

H~2~O and CO~2~, E = mc^2^ and x^10^, and ~a struck word~

### Emoji

```markdown
Shortcodes: :tada: :rocket: :warning: and pasted emoji ☕ 🚀
```

Shortcodes: :tada: :rocket: :warning: and pasted emoji ☕ 🚀

## Lists

```markdown
- unordered item
* also unordered
+ also unordered
  - nested one level
    - nested two levels

1. ordered item
2. ordered item
    1. nested ordered item

- [ ] open task
- [x] done task
```

- unordered item
* also unordered
+ also unordered
  - nested one level
    - nested two levels

1. ordered item
2. ordered item
    1. nested ordered item

- [ ] open task
- [x] done task

### Definition lists

To create a definition list, write the term in one line and each definition in the next lines, with a colon at the start. The term is shown in bold. If a definition has several paragraphs, start the second one and the next ones with four spaces.

```markdown
Oryx
: A fast viewer and editor for markdown, code and books.

Markdown
: A plain text format that reads well as written.
: Also the name of the tool that first converted it.
```

Oryx
: A fast viewer and editor for markdown, code and books.

Markdown
: A plain text format that reads well as written.
: Also the name of the tool that first converted it.

## Blockquotes and alerts

```markdown
> a quote
>
> > nested one level

> [!NOTE]
> The five GitHub alert kinds render with their own color and title.

> [!TIP]
> A tip.

> [!IMPORTANT]
> Something important.

> [!WARNING]
> A warning.

> [!CAUTION]
> A caution.
```

> a quote
>
> > nested one level

> [!NOTE]
> The five GitHub alert kinds render with their own color and title.

> [!TIP]
> A tip.

> [!IMPORTANT]
> Something important.

> [!WARNING]
> A warning.

> [!CAUTION]
> A caution.

## Code

````markdown
```rust
fn fenced() -> &'static str {
    "highlighted when the language is recognized"
}
```

~~~python
def tilde_fences():
    return "work the same"
~~~

    an indented block renders as code too
````

```rust
fn fenced() -> &'static str {
    "highlighted when the language is recognized"
}
```

~~~python
def tilde_fences():
    return "work the same"
~~~

    an indented block renders as code too

Write the name of the language after the backticks to get its colors, for example `rust`, `python`, `toml`, `kotlin`, `swift`, `typescript`, `dockerfile`, `zig`, `terraform`, `graphql` or `protobuf`. A `diff` fence shows its added lines in green and its removed lines in red. Oryx also opens source files, with the same colors.

## Tables

```markdown
| Left | Center | Right |
|:-----|:------:|------:|
| a    | b      | c     |
| long cells wrap | stripes alternate | columns size to content |
```

| Left | Center | Right |
|:-----|:------:|------:|
| a    | b      | c     |
| long cells wrap | stripes alternate | columns size to content |

## Links and images

```markdown
[a link](https://example.com)
[a section link](#headings)
[a file link](README.md)
[a file link to a section](README.md#install)
Bare URLs autolink: https://example.com/~user/page
Angle brackets too: <https://example.com> and <someone@example.com>
[a reference link][ref]

[ref]: https://example.com

![local image](examples/oryx-test.png)
![remote image](https://img.shields.io/badge/oryx-syntax-blue.svg)
```

[a link](https://example.com)
[a section link](#headings)
[a file link](README.md)
[a file link to a section](README.md#install)
Bare URLs autolink: https://example.com/~user/page
Angle brackets too: <https://example.com> and <someone@example.com>
[a reference link][ref]

[ref]: https://example.com

![local image](examples/oryx-test.png)
![remote image](https://img.shields.io/badge/oryx-syntax-blue.svg)

A link to another file opens it in Oryx. Web images are downloaded in the background and kept on your disk. SVG pictures and badges are shown too. If a picture is not found, you see its description in its place. If a path has a space or a parenthesis, put it between angle brackets, `![a photo](<images/my photo.png>)`, which is what Oryx writes when you paste or drop a picture into a file.

## Footnotes

Footnotes are numbered in the order you use them, whatever name you give them. The notes are shown at the end of the document. Click the number of a note to go back to the text. If a note has several paragraphs, start the second one and the next ones with four spaces.

```markdown
A claim with a footnote,[^note] and another.[^1]

[^1]: The definition gathers at the foot of the document.

[^note]: This one is used first, so it shows as 1.

    A second paragraph of the same footnote.
```

A claim with a footnote,[^note] and another.[^1]

[^1]: The definition gathers at the foot of the document.

[^note]: This one is used first, so it shows as 1.

    A second paragraph of the same footnote.

## Abbreviations

Write what an abbreviation stands for in a line that starts with `*[`. The line is not shown, and the abbreviation has a dotted underline everywhere in the document. Put the mouse over it to see what it stands for.

```markdown
The specification comes from the W3C, and RTL text reads right to left.

*[W3C]: World Wide Web Consortium
*[RTL]: right to left
```

The specification comes from the W3C, and RTL text reads right to left.

*[W3C]: World Wide Web Consortium
*[RTL]: right to left

## Math

````markdown
Inline math: $e^{i\pi} + 1 = 0$, or fenced: $`a^2 + b^2 = c^2`$

$$
\sum_{n=1}^{\infty} \frac{1}{n^2} = \frac{\pi^2}{6}
$$

```math
\int_{-\infty}^{\infty} e^{-x^2}\,dx = \sqrt{\pi}
```
````

Inline math: $e^{i\pi} + 1 = 0$, or fenced: $`a^2 + b^2 = c^2`$

$$
\sum_{n=1}^{\infty} \frac{1}{n^2} = \frac{\pi^2}{6}
$$

```math
\int_{-\infty}^{\infty} e^{-x^2}\,dx = \sqrt{\pi}
```

The four ways to write math on GitHub work in Oryx. Prices are not taken for math: `$5-$10` stays text, because a digit follows the second dollar. A backslash before `%`, `#`, `&`, `$` or `_` shows the character, as in KaTeX. A bare `%` starts a comment, as in TeX.

[MATH.md](MATH.md) teaches the math from the first formula to the advanced ones and lists every command Oryx knows, with how it renders and where it comes from.

## Front matter

A YAML block between `---` lines at the very top of a file is shown as a table of its keys and values, in a panel above the document. This file opens with one. In the settings (`Ctrl+,`), `Front matter` shows the block as text instead, or hides it.

```markdown
---
title: Oryx syntax reference
description: How to write everything Oryx can show
---
```

## Horizontal rules

```markdown
---
***
___
```

---
***
___

## Page breaks

A page break starts a new page in the PDF. On the screen, it is a dashed line. There are seven ways to write it, each alone on its line: four in HTML, which most markdown tools understand, and three TeX commands, as in pandoc. GitHub does not show the HTML, and shows the commands as text.

```markdown
<div style="page-break-after: always"></div>
<div style="page-break-before: always"></div>
<div style="break-after: page"></div>
<div style="break-before: page"></div>
\newpage
\pagebreak
\clearpage
```

In a document, it looks like this:

```markdown
The first stretch.

<div style="page-break-after: always"></div>

The second stretch.

\newpage

The third stretch.
```

The rules:

- A `<p>` works in place of the `<div>`. Capitals, a trailing semicolon and other declarations in the same `style` are fine.
- `after` and `before` differ only when the tag holds text: `<div style="page-break-after: always">Last words</div>` breaks after the words, `before` breaks before them. An empty tag breaks either way.
- A command needs a blank line above and below it. Inside a sentence, a list or a math block, it is not a page break.
- Two breaks in a row make one new page. A break at the end of the file adds no empty page.
- A book's chapters start on new pages on their own.

## Embedded HTML

Oryx shows the HTML that GitHub allows in a README. Other tags are removed, and their text is kept.

### Structure

```html
<h3>An HTML heading, with an anchor like any other</h3>

<p align="center">A centered paragraph.</p>
<div align="center">A centered block.</div>
<p align="right">A paragraph on the right.</p>
<div align="center"><p align="left">A left paragraph inside a centered block.</p></div>

<blockquote>A quote, nestable, stacking with markdown quotes.</blockquote>

<ul><li>bullets<ul><li>nested</li></ul></li></ul>
<ol start="7"><li>ordered, honoring start</li></ol>

<pre><code class="language-rust">fn pre_blocks() {}</code></pre>

<dl>
  <dt>A term, rendered bold</dt>
  <dd>Its definition, indented.</dd>
</dl>

<hr>
```

<h3>An HTML heading, with an anchor like any other</h3>

<p align="center">A centered paragraph.</p>
<div align="center">A centered block.</div>
<p align="right">A paragraph on the right.</p>
<div align="center"><p align="left">A left paragraph inside a centered block.</p></div>

<blockquote>A quote, nestable, stacking with markdown quotes.</blockquote>

<ul><li>bullets<ul><li>nested</li></ul></li></ul>
<ol start="7"><li>ordered, honoring start</li></ol>

<pre><code class="language-rust">fn pre_blocks() {}</code></pre>

<dl>
  <dt>A term, rendered bold</dt>
  <dd>Its definition, indented.</dd>
</dl>

<hr>

### Tables

```html
<table>
  <thead><tr><th>With thead</th><th>Header band</th></tr></thead>
  <tbody><tr><td>body</td><td>rows</td></tr></tbody>
</table>

<table>
  <tr><th>A leading th row</th><th>is the header too</th></tr>
  <tr><td>a</td><td>b</td></tr>
</table>

<table>
  <caption>A caption renders centered above</caption>
  <tr><td>no header at all</td><td>no header band</td></tr>
</table>
```

<table>
  <thead><tr><th>With thead</th><th>Header band</th></tr></thead>
  <tbody><tr><td>body</td><td>rows</td></tr></tbody>
</table>

<table>
  <tr><th>A leading th row</th><th>is the header too</th></tr>
  <tr><td>a</td><td>b</td></tr>
</table>

<table>
  <caption>A caption renders centered above</caption>
  <tr><td>no header at all</td><td>no header band</td></tr>
</table>

`colspan`, `rowspan` and `align` are ignored. A cell can have a picture.

### Collapsible sections

```html
<details>
<summary>Closed by default, click to open</summary>

Markdown works inside. Search still finds this text, and stepping to a
match reveals the section.

</details>

<details open>
<summary>The open attribute starts it expanded</summary>

<details><summary>Sections nest</summary>

Nested content.

</details>
</details>
```

<details>
<summary>Closed by default, click to open</summary>

Markdown works inside. Search still finds this text, and stepping to a
match reveals the section.

</details>

<details open>
<summary>The open attribute starts it expanded</summary>

<details><summary>Sections nest</summary>

Nested content.

</details>
</details>

### Inline

```html
<b>bold</b> <strong>strong</strong> <i>italic</i> <em>emphasis</em>
<code>code</code> <kbd>Ctrl</kbd> <samp>output</samp> <tt>teletype</tt>
<u>underline</u> <ins>inserted</ins> <s>struck</s> <del>deleted</del>
<strike>struck</strike> <mark>highlighted</mark> <small>small</small>
<q>quoted</q> <cite>cited</cite> <dfn>defined</dfn> <var>variable</var>
x<sup>2</sup> H<sub>2</sub>O line<br>break

<a href="https://example.com"><img src="https://img.shields.io/badge/a-badge-green.svg" alt="a clickable badge"></a>
<img src="examples/oryx-test.png" width="120">
```

<b>bold</b> <strong>strong</strong> <i>italic</i> <em>emphasis</em>
<code>code</code> <kbd>Ctrl</kbd> <samp>output</samp> <tt>teletype</tt>
<u>underline</u> <ins>inserted</ins> <s>struck</s> <del>deleted</del>
<strike>struck</strike> <mark>highlighted</mark> <small>small</small>
<q>quoted</q> <cite>cited</cite> <dfn>defined</dfn> <var>variable</var>
x<sup>2</sup> H<sub>2</sub>O line<br>break

<a href="https://example.com"><img src="https://img.shields.io/badge/a-badge-green.svg" alt="a clickable badge"></a>
<img src="examples/oryx-test.png" width="120">

For a `<picture>`, Oryx shows its `<img>`.

### Entities

```html
&lt; &gt; &amp; &quot; &#39; &nbsp; &copy; &mdash; &eacute; &#169; &#x1F600;
```

&lt; &gt; &amp; &quot; &#39; &nbsp; &copy; &mdash; &eacute; &#169; &#x1F600;

Entities work everywhere in HTML text, `<pre>` included: the five basic ones, the Latin-1 set from `&nbsp;` to `&yuml;` with the accented letters, the common typographic names (`&mdash;`, `&ndash;`, `&hellip;`, `&ldquo;`, `&rdquo;`, `&bull;`, `&euro;`, `&trade;`, the arrows), and numeric references in decimal or hex. The others are shown as you typed them.

## Useful searches

`Ctrl+F` searches any document, and the `.*` button in the search bar (or `Alt+R`) switches to regular expressions, in the Rust `fancy-regex` flavor. Some useful searches:

| Pattern | Finds |
|---|---|
| `TODO\|FIXME` | task markers left in a file |
| `\bhttps?://\S+` | web links written out |
| `\d{4}-\d{2}-\d{2}` | dates like 2026-08-16 |
| `\b(\w+) \1\b` | the same word typed twice in a row |
| `"[^"]*"` | anything between double quotes |
| `^#+ ` | heading lines, in a markdown source |
| ` +$` | spaces left at the end of a line |

In the editor, `Ctrl+H` adds a replace field, and a replacement can reuse captured groups:

| Search | Replace | Result |
|---|---|---|
| `(\w+)/(\w+)` | `$2/$1` | swaps the two sides of every pair |
| ` +$` | nothing | strips trailing spaces; `Ctrl+Enter` does the whole file |
| `- \[ \]` | `- [x]` | ticks every open task |
