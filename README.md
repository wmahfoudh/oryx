<div align="center">

<!-- WORDMARK: the logo and "Oryx" side by side, on a rounded rectangle. wordmark-dark.svg has light text on a dark rectangle (dark mode), wordmark-light.svg has dark text on a light rectangle (light mode). -->
<h1 align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/wordmark-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="images/wordmark-light.svg">
  <img src="images/wordmark-dark.svg" alt="Oryx" width="260">
</picture>
</h1>

**The fast everyday editor for notes, articles and code, with the fastest Markdown renderer.**<br>
It opens big files in under a second, shows Markdown as a finished page, and reads ebooks and comics.<br>
For Linux, Windows and macOS.

<a href="https://github.com/wmahfoudh/oryx/releases"><img alt="Release" src="https://img.shields.io/github/v/release/wmahfoudh/oryx?style=for-the-badge&label=RELEASE&color=purple"></a>
<a href="https://www.rust-lang.org"><img alt="Language" src="https://img.shields.io/badge/LANGUAGE-RUST-orange?style=for-the-badge&logo=rust&logoColor=white"></a>
<a href="LICENSE"><img alt="License" src="https://img.shields.io/badge/LICENSE-GPL--3.0-darkgreen?style=for-the-badge"></a>

[Install](#install) · [Features](FEATURES.md) · [Shortcuts](SHORTCUTS.md) · [Performance](PERFORMANCE.md) · [Changelog](CHANGELOG.md)

<img src="images/oryx.gif" alt="Oryx demo: markdown and math, focus mode and typewriter mode, an 8 MB file, PDF export, a 194 MB file, code, themes, an ebook and a comic">

</div>

Oryx is an editor you can use all day, for everything that is text: notes, an article, a script, a settings file, a log. It has the tools you need for daily work, and it stays simple and fast.

A Markdown file opens as a finished page, with its headings, tables, pictures and formulas. Press `Ctrl+E` to edit it, and `Ctrl+E` again to go back to the page. There are no menus and no toolbars, and you can do everything from the keyboard.

Markdown is everywhere today. If you work with an AI assistant, you read a lot of it: answers, plans, reports. Oryx started as a Markdown reader, and it is [the fastest one](PERFORMANCE.md#oryx-beside-other-editors). To see it, open `markdown-challenge.md` from the [examples](examples/) folder: 8 MB of Markdown, on screen in under a second. The other editors I tried took from 6 to 40 seconds, or did not show it.

## Install

<a href="https://apps.microsoft.com/detail/9NQGHNSJF3VB"><picture><source media="(prefers-color-scheme: dark)" srcset="https://get.microsoft.com/images/en-us%20light.svg"><img alt="Get it from Microsoft" src="https://get.microsoft.com/images/en-us%20dark.svg" width="200"></picture></a>

Packages are on the [releases page](https://github.com/wmahfoudh/oryx/releases):

- **Windows**: the Microsoft Store (badge above), `winget install Steerania.Oryx`, the MSI installer, or the portable zip, which can also install Oryx in your user folder without administrator rights.
- **macOS**: `brew install --cask wmahfoudh/tap/oryx`, or the `.dmg`. The app is not signed, so macOS asks you to approve it once ([how](INSTALL.md#macos)).
- **Debian and Ubuntu**: `sudo apt install ./oryx-editor_*_amd64.deb`
- **Fedora and openSUSE**: `sudo dnf install ./oryx-editor-*.x86_64.rpm` (on openSUSE, `zypper` in place of `dnf`)
- **Arch Linux**: `sudo pacman -U oryx-editor-bin-*.pkg.tar.zst`
- **Any Linux**: the AppImage, or the tarball with its install script.

For detailed installation instructions and for building from source, please check [INSTALL.md](INSTALL.md).

## What Oryx does

### Fast with any file size

Oryx shows the first page of a file in under a second, even when the file is 200 MB. It is a native app, with no web browser inside, and it runs well on an old laptop. I measure every release before it ships: the figures, and a comparison with other editors, are in [PERFORMANCE.md](PERFORMANCE.md).

### Writing without distraction

Press `F8`, and the text around the line you write is dimmed. Press `F9`, and your line stays in the middle of the window while the text scrolls. You can also choose the width of the text and the space between the lines.

The number of words and the reading time are at the bottom of the window. For a quick note, press `Ctrl+M` and start typing. Oryx keeps a copy while you type, and offers the note back after a crash or a power cut.

When the text is ready, copy it into an email or a Word document with its formatting, or press `Ctrl+P` to make a PDF.

<p align="center"><img src="images/focus.png" alt="Writing an article in Oryx with focus mode and typewriter mode: the five lines in the middle are in full color, the rest is dimmed" width="800"></p>

### Code

Oryx is a full editor for your daily code: a script, a settings file, a web page, a fix in a project. It colors the code of more than a hundred file extensions, and you can:

- move, duplicate, delete or comment out lines with one shortcut
- find and replace, with regular expressions too
- double-click a word to see the other places where it is used
- show the line numbers, and go to a line with `Ctrl+G`
- open a source file of 50 MB and type in it

From a terminal, `oryx main.rs:412` opens the file at line 412, and `git diff | oryx` shows the changes in color.

Oryx replaces Notepad, Notepad++ and similar editors, and it starts [faster](PERFORMANCE.md#oryx-beside-other-editors) than VS Code or Zed. It is not an IDE: it has no extensions, no code completion and no Git client.

<p align="center"><img src="images/code.png" alt="Editing code in Oryx with line numbers and regex find and replace" width="800"></p>

### Markdown

Oryx reads the Markdown you know from GitHub, and more: tables, task lists, footnotes, alerts, definition lists, highlighted text and collapsible sections. The front matter at the top of a file is shown as a table.

Math works too, from a simple fraction to a full page of equations. [SYNTAX.md](SYNTAX.md) shows how to write everything, and [MATH.md](MATH.md) teaches the math from the first formula. `F1` opens both inside Oryx.

If an AI assistant writes the file, keep it open in Oryx: each time you come back to the window, the page is up to date.

<p align="center"><img src="images/markdown.png" alt="Oryx rendering an alert, a table and typeset math" width="800"></p>

### Files and folders

Your files stay where they are: there is no library, and nothing to import. The sidebar shows the files of the folder and the outline of the document.

When you go to another file and come back, you are at the same place in the text. `Alt+Left` and `Alt+Right` go back and forward, as in a web browser. A middle click on a file in the sidebar, or `Ctrl+Enter`, opens it in a second window (no tabs for the moment 🙂).

<p align="center"><img src="images/sidebar.png" alt="The Oryx sidebar on a folder of notes, with a note open" width="800"></p>

### Themes

Oryx comes with 34 themes, 12 of them made for Oryx. Press `Ctrl+T` and move through the list with the arrow keys: your document changes with each theme. You can also change the colors of a theme, or make a new one.

<p align="center"><img src="images/themes.png" alt="The Oryx theme browser open over a document" width="800"></p>

### PDF export

`Ctrl+P` makes a PDF that looks like the page on your screen, with the same fonts, colors and math. It has separate settings, so you can read in a dark theme and export in a light one.

<p align="center"><img src="images/pdf.png" alt="A PDF exported by Oryx" width="800"></p>

### Ebooks and comics

Oryx opens EPUB, MOBI, AZW3 (Kindle) and FB2 books, with your theme and your fonts. A book opens again where you stopped reading. *The Adventures of Sherlock Holmes* is in the examples folder, if you want to try.

Arabic and Hebrew are read from right to left, with dedicated fonts shipped with Oryx. A page can mix them with English.

<p align="center"><img src="images/book-arabic.png" alt="An Arabic book in Oryx, justified from right to left" width="800"></p>

Oryx also reads CBZ and CBR comics. You can scroll through the pages, or see one page or two pages at a time, from right to left for manga.

<p align="center"><img src="images/comic.jpg" alt="A comic in Oryx, two pages side by side" width="800"></p>

## Keyboard

You can do everything in Oryx from the keyboard, with the shortcuts you already know: `Ctrl+F` to find, `Ctrl+S` to save, `Ctrl+B` for bold. Unlike Vim, it has no commands to learn before you can type.

`Escape` closes what is open, or quits Oryx when nothing is open. Press `F1` to see all the shortcuts, or read [SHORTCUTS.md](SHORTCUTS.md).

<p align="center"><img src="images/editor-tricks.gif" width="800" alt="Oryx shortcuts, each with its result on the page: headings, lists and tasks, bold and italic, links, a pasted picture, a table, find and replace, lines moved and hidden, the outline, and the help page"></p>

| Key | What it does |
|---|---|
| `Ctrl+E` | Switch between reading and editing |
| `Ctrl+O` | Open a file |
| `Ctrl+Shift+B` | Show or hide the sidebar |
| `F8` | Focus mode on or off (editing) |
| `F9` | Typewriter mode on or off (editing) |
| `Ctrl+F` | Find in the document |
| `Ctrl+G` | Go to a line:column |
| `Alt+Left` / `Alt+Right` | Back and forward |
| `Ctrl+T` | Choose a theme |
| `Ctrl+,` | Settings: fonts, sizes, line spacing, autosave, PDF and more |
| `Ctrl+P` | Export to PDF |
| `F1` | All shortcuts and the markdown syntax |

On a Mac, use `Cmd` in place of `Ctrl`, and `Cmd+[` and `Cmd+]` to go back and forward.

## Is Oryx for me?

Oryx is for people who work with text every day and want one fast editor for it:

- **You write** articles, notes or a book, and you want to see your text and nothing around it.
- **You code**, or you learn to, and you want to open a file, change it and close it, without waiting for an IDE.
- **You use AI tools**, and you have many Markdown files to read and correct.
- **You read** ebooks and comics, and you want them in your colors and your fonts.

For other needs, other tools might be a better fit:

- Linked notes, a graph of notes, plugins or sync: Obsidian.
- Editing inside the formatted text: Typora or MarkText.
- The source and the preview side by side: Ghostwriter, or VS Code with its preview.
- A full code editor with extensions, git and language servers: VS Code or Zed.
- A library to organize and convert ebooks: Calibre.
- Markdown in the terminal: Glow or Neovim.

## Privacy

Oryx has no account and does not collect anything: not what you open, not how you use it, not even that it is installed. It uses the network for one thing, to download the web images that a Markdown file or a book links to. It keeps them on your computer, and `oryx --clear-cache` removes them. More details in [PRIVACY.md](PRIVACY.md).

## Limitations

- Text files are opened in UTF-8 only.
- Books protected by DRM and fixed-layout EPUB books are not supported.
- HTML in a Markdown file works as on GitHub. Whole web pages with their styles are not shown.
- With a variable font, bold text looks like regular text.
- The Mac app is not signed, and I have no Mac to test it. Some nice Mac users tested earlier versions (thank you!).

## Why Oryx?

I read and write Markdown all the time, and I tried most of the free tools. Most of them open slowly, or slow down and crash on large files. Many are a web browser with an editor inside. I needed a light desktop app that shows formatted Markdown, opens right away on any computer, does not share my notes with somebody on the other side of the planet, and makes clean PDFs. Obsidian came closest, but its vault got in the way of my workflow.

So Oryx started as a reader. Most Markdown tools show you the source first. A web browser does not open a page as raw HTML, and a formatted document should not open that way either. Editing came next, then ebooks and comics. Some ideas were dropped: a PDF reader would add 5 MB and would not be better than the ones you have, and Git or AI agents inside Oryx are unlikely. Every new feature has to keep Oryx `Fast and Beautiful`. I hope next release will finally bring mermaid diagrams.

## Feedback

Bug reports and feature ideas are welcome in the [issues](https://github.com/wmahfoudh/oryx/issues). When reporting a bug, please include your Oryx version (shown in `F1`), your operating system, and, if possible, screenshots alongside the file (or minimal snippet) that reproduces the issue.

## Credits

Oryx bundles five fonts: DejaVu Sans for text, Courier Prime for code, STIX Two Math for math, Amiri for Arabic, and David Libre for Hebrew. DejaVu uses the DejaVu Fonts License, while the other four use the SIL Open Font License. Settings (`Ctrl+,`) let you switch text and code fonts to any font installed on your system if you don't like the defaults.

The Mermaid diagrams started from [mermaid-svg](https://crates.io/crates/mermaid-svg) by Martin Mikšaník, under the MIT license. Oryx reads a diagram as [Mermaid](https://github.com/mermaid-js/mermaid) itself does. [UPSTREAM.md](oryx-mermaid/UPSTREAM.md) lists what was taken, what was changed and what is new.

The sample ebook in [examples](examples/) is the [Standard Ebooks](https://standardebooks.org) edition of *The Adventures of Sherlock Holmes*, in the public domain and dedicated under CC0 by its producers. The 8 MB file in the same directory combines Wikipedia articles under CC BY-SA 4.0 with public-domain books from Project Gutenberg, listed in its final section.

<details>
<summary><b>Adapted theme palettes</b> (all MIT, with thanks to their authors)</summary>

- Dracula ([draculatheme.com](https://draculatheme.com))
- Nord ([nordtheme.com](https://www.nordtheme.com))
- Gruvbox dark and light ([morhetz/gruvbox](https://github.com/morhetz/gruvbox))
- Catppuccin Mocha and Latte ([catppuccin.com](https://catppuccin.com))
- Tokyo Night ([enkia/tokyo-night-vscode-theme](https://github.com/enkia/tokyo-night-vscode-theme))
- Solarized dark and light by Ethan Schoonover ([ethanschoonover.com/solarized](https://ethanschoonover.com/solarized))
- One Dark ([atom](https://github.com/atom/atom))
- Everforest dark and light ([sainnhe/everforest](https://github.com/sainnhe/everforest))
- Rosé Pine and Rosé Pine Dawn ([rosepinetheme.com](https://rosepinetheme.com)). `oryx-hero` also uses the accent colors of Rosé Pine.
- Kanagawa ([rebelot/kanagawa.nvim](https://github.com/rebelot/kanagawa.nvim))
- Ayu Mirage and Light ([ayu-theme](https://github.com/ayu-theme/ayu-colors))
- Night Owl by Sarah Drasner ([sdras/night-owl-vscode-theme](https://github.com/sdras/night-owl-vscode-theme))
- Horizon ([jolaleye/horizon-theme-vscode](https://github.com/jolaleye/horizon-theme-vscode))
- Flexoki dark and light by Steph Ango ([stephango.com/flexoki](https://stephango.com/flexoki))
- GitHub Light ([primer/primitives](https://github.com/primer/primitives))

</details>

<details>
<summary><b>Bundled grammars</b> (beyond syntect's defaults, with thanks to their authors)</summary>

- TOML ([sublimehq/Packages](https://github.com/sublimehq/Packages))
- INI ([jwortmann/ini-syntax](https://github.com/jwortmann/ini-syntax), MIT)
- Kotlin ([guille/sublime-kotlin](https://github.com/guille/sublime-kotlin), public domain)
- Swift ([aerobounce/Swift-Next](https://github.com/aerobounce/Swift-Next), MIT)
- TypeScript and TSX, Microsoft's grammars (Apache-2.0) as converted by [bat](https://github.com/sharkdp/bat)
- Dockerfile ([keith-hall/Containerfile-sublime-syntax](https://github.com/keith-hall/Containerfile-sublime-syntax), MIT)
- Zig ([ziglang/sublime-zig-language](https://github.com/ziglang/sublime-zig-language), MIT)
- Terraform and HCL ([alexlouden/Terraform.tmLanguage](https://github.com/alexlouden/Terraform.tmLanguage), MIT)
- GraphQL ([dncrews/GraphQL-SublimeText3](https://github.com/dncrews/GraphQL-SublimeText3), MIT)
- Protocol Buffers ([VcamX/protobuf-syntax-highlighting](https://github.com/VcamX/protobuf-syntax-highlighting), MIT)

Each grammar ships with its license text beside the source under `assets/syntaxes/`.

</details>

<br>

<div align="center">

Oryx is free software, released under the [GNU General Public License v3.0](LICENSE).

</div>
