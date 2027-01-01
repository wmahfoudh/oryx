//! The help page: markdown generated in memory and shown as a document
//! of Oryx's own, so help is searchable, themed and scrollable. The
//! shortcut tables are built from `keymap::SHORTCUTS`, the dispatch
//! truth, and only the surrounding prose is authored, so the page can
//! never drift from what the keys do. Nothing lands on disk, and with
//! no file behind it the page cannot be edited, saved or reloaded.

use crate::input::keymap;
use crate::ui::icons::Icon;

/// The page an empty launch shows in the document area: how to open a
/// file, where the folder sidebar is, where the settings are (a fresh
/// install on a scaled screen starts there), where the shortcuts are,
/// where the documentation is, and one tip from the list, the one at
/// `tip` in the rotation. No file stands behind it, so it cannot be
/// edited or saved, and the first file opened replaces it.
pub fn welcome(tip: usize) -> String {
    format!(
        "# Oryx\n\n\
         Press `{}` to open a file, or `{}` to start a markdown note.\n\n\
         `{}` shows or hides the folder sidebar, where you browse and open files.\n\n\
         `{}` opens the settings: fonts, sizes and the interface scale, \
         if the page looks too small or too large on this screen, and the \
         line numbers, the status bar, the text width, the line \
         spacing, autosave, the input method, copy on right click, \
         typewriter mode and focus mode.\n\n\
         `{}` lists the shortcuts, the markdown syntax and the math commands.\n\n\
         {}\n\
         You can also drag and drop a file here.\n\n\
         Full documentation is on [GitHub](https://github.com/wmahfoudh/oryx).\n",
        keymap::display("Ctrl+O"),
        keymap::display("Ctrl+M"),
        keymap::display("Ctrl+Shift+B"),
        keymap::display("Ctrl+,"),
        keymap::display("F1"),
        tip_block(tip),
    )
}

/// The link under a tip that asks for the next one; the app catches it
/// before any link reaches the browser.
pub const NEXT_TIP_LINK: &str = "tip:next";

/// The GitHub alert a tip renders as. Tip for something the reader can
/// do, Note for how Oryx behaves, Warning where work is at stake; the
/// other two kinds would be forced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipKind {
    Tip,
    Note,
    Warning,
}

impl TipKind {
    fn marker(self) -> &'static str {
        match self {
            TipKind::Tip => "TIP",
            TipKind::Note => "NOTE",
            TipKind::Warning => "WARNING",
        }
    }
}

/// The part of Oryx a tip is about. The list groups by area for
/// maintenance; the rotation takes one area after another, in this
/// order, so consecutive launches show different kinds of things.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Area {
    Files,
    Moving,
    Finding,
    Selecting,
    Editing,
    Looks,
    Export,
    Markdown,
    Books,
    Help,
}

/// One entry of the tips list: markdown, one paragraph, the keys in
/// code spans as the keymap spells them, so `keymap::display` can turn
/// Ctrl into Cmd on macOS when the page is built.
pub struct Tip {
    pub kind: TipKind,
    pub area: Area,
    pub text: &'static str,
}

/// The order the welcome page walks the list in: the first tip of each
/// area in turn, then the second of each, and so on, an area dropping
/// out of the round once it has no tip left. The first launches show
/// one basic thing per area, and two launches in a row come from the
/// same area only when no other area has anything left. Computed once.
pub fn rotation() -> &'static Vec<usize> {
    static ORDER: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();
    ORDER.get_or_init(|| {
        let mut by_area: Vec<Vec<usize>> = Vec::new();
        let mut areas: Vec<Area> = Vec::new();
        for (index, tip) in TIPS.iter().enumerate() {
            match areas.iter().position(|&a| a == tip.area) {
                Some(slot) => by_area[slot].push(index),
                None => {
                    areas.push(tip.area);
                    by_area.push(vec![index]);
                }
            }
        }
        let mut order = Vec::with_capacity(TIPS.len());
        let mut round = 0;
        while order.len() < TIPS.len() {
            for tips in &by_area {
                if let Some(&index) = tips.get(round) {
                    order.push(index);
                }
            }
            round += 1;
        }
        order
    })
}

/// The tip at `index` in the rotation as its alert block, the link to
/// the next one under it against the right edge, the way a "more" link
/// sits under a card. The index wraps, so any launch count works.
pub fn tip_block(index: usize) -> String {
    let order = rotation();
    let tip = &TIPS[order[index % order.len()]];
    format!(
        "> [!{}]\n> {}\n\n<p align=\"right\">\n\n[more tips...]({NEXT_TIP_LINK})\n\n</p>\n",
        tip.kind.marker(),
        keymap::display(tip.text)
    )
}

/// Every feature of Oryx, one tip each, grouped by area with the most
/// basic tip of each area first; `rotation` sets the reading order. A
/// dependency of every release: each tip is
/// checked still true against what the release changed, and each new
/// feature worth a tip gets one. Written as one person telling another
/// what to press, what happens and why it helps.
pub const TIPS: &[Tip] = &[
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"To open a file, you can drop it on the window. If you drop a folder, the sidebar opens on it."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"To read the output of a command, pipe it to Oryx: `git diff | oryx`. Press `Ctrl+S` to save it."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"Oryx tries to guess the type of piped text, for example JSON. To read it as markdown, add `--as md`: `cat notes | oryx --as md`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"To open a file, press `Ctrl+O`. The dialog starts in the folder of the current file, or in the folder of the sidebar."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"`Ctrl+N` creates a new file. Oryx will ask you to save it first, so it knows the file's type and can apply the right syntax highlighting as you type."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Files,
        text: r#"An empty file opens in the editor, ready to type."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Files,
        text: r#"To take a quick note in markdown, press `Ctrl+M`. If you want to keep it, save it with `Ctrl+S`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"If Oryx crashes while you write a note, you can recover the note at the next start."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"When you save, Oryx changes only the lines you edited. The rest of the file stays as it was."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"To save the file under a new name, press `Ctrl+Shift+S`. You then work on the new file, and the old file does not change."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Files,
        text: r#"If another program changes the file you are reading, Oryx reloads it when you return to the window. To reload it yourself, press `F5` or `Ctrl+R`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"To download the web images of a file again, press `Ctrl+Shift+R`. Oryx already does it when an image is older than a day."#,
    },
    Tip {
        kind: TipKind::Warning,
        area: Area::Files,
        text: r#"If another program changes a file you are editing, Oryx keeps your edits and shows a notice when you return to the window. To keep both versions, save yours under another name with `Ctrl+Shift+S`."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Files,
        text: r#"If the open file is deleted by mistake, press `Ctrl+S` to write it again."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Files,
        text: r#"If you close, quit or reload with unsaved changes, Oryx asks you first."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"From a terminal, `oryx file.md` opens a file and `oryx notes/` opens a folder in the sidebar."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"If `notes.md` does not exist, `oryx notes.md` opens it as a new file in editing mode."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"To try a theme once, start Oryx with `oryx --theme nord file.md`. Your usual theme does not change."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Files,
        text: r#"To open your files with Oryx from the file manager, run `oryx --register` once."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Files,
        text: r#"A small diamond in the bottom right corner means that Oryx is busy. You can still read and type."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"Press `Up` and `Down` to scroll by line. To scroll by page, press `Page Up` and `Page Down`, or `Shift+Space` and `Space`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"Press `Home` to go to the top of the document and `End` to go to the bottom."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"After you follow a link or jump in the document, press `Alt+Left` to go back to the previous position and `Alt+Right` to go forward. The back and forward buttons of the mouse do the same."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"Press `Ctrl+Shift+B` to show or hide the sidebar."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"The sidebar has two tabs, Files and Outline. Press `Ctrl+Tab` to switch between them."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"To use the sidebar with the keyboard, press `Left`. Select a file with `Up` and `Down`, open it with `Enter`, and press `Right` to return to the document."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Moving,
        text: r#"To go to a heading, click it in the outline. In a book, the outline is the table of contents."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Moving,
        text: r#"If another program adds, removes or renames a file, the sidebar is updated when you return to the window."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"To find the open file in the sidebar, click the first icon of the `..` line. The second icon shows your home folder."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"To open a file in a second window, middle click it in the sidebar, or select it and press `Ctrl+Enter`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"To show or hide the hidden files in the sidebar, press `Ctrl+Shift+H`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"Press `Ctrl+Plus` and `Ctrl+Minus` to zoom, and `Ctrl+0` to reset the size. You can also hold `Ctrl` and turn the mouse wheel."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"On a touch screen, swipe to scroll, tap to click, and pinch with two fingers to zoom."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Moving,
        text: r#"Oryx remembers the window size, the theme, the sidebar and the last folder."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Moving,
        text: r#"When you go back to a file you opened earlier, it opens at the same position, until you close Oryx."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"To go to a line, press `Ctrl+G` and type its number. Type `412:10` to go to character 10 of line 412."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Moving,
        text: r#"To open a file at a line, add the line number: `oryx main.rs:412`. For character 10 of that line, use `oryx main.rs:412:10`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"Press `Ctrl+F` to search in the document, and `Escape` to close the search bar."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"Search for `oryx` to find oryx, Oryx and ORYX. Search for `Oryx`, with a capital, to find only Oryx."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"After a search, press `F3` for the next result and `Shift+F3` for the previous one."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"To search with regular expressions, press `Ctrl+F`, then `Alt+R` or the `.*` button."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Finding,
        text: r#"The search ignores bold, italic and links: `fast viewer` also finds `**fast** *viewer*`."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Finding,
        text: r#"You can search a big file while it is still loading."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"To replace text in the editor, press `Ctrl+H`. `Enter` replaces one result and `Ctrl+Enter` replaces all of them."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"Replaced too much? Press `Ctrl+Z` once to undo it all."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"With regular expressions, you can swap two words: search for `(\w+)/(\w+)` and replace with `$2/$1`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"To join lines, turn on regular expressions and replace `\n` with a space."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"To search for two words at once, turn on regular expressions with `Alt+R` and type `TODO|FIXME`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"To find spaces at the end of lines, turn on regular expressions with `Alt+R` and search for ` +$`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Finding,
        text: r#"To find a word typed twice, as in "the the", turn on regular expressions and search for `\b(\w+) \1\b`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Selecting,
        text: r#"`Ctrl+A` selects the whole document."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Selecting,
        text: r#"Double click to select a word. Triple click to select a paragraph, a line of code or a table cell."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Selecting,
        text: r#"To see where a word is used, double click it. Oryx highlights it everywhere in the file."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Selecting,
        text: r#"When you select several words on a line, Oryx highlights the other places where they appear."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Selecting,
        text: r#"To select a long text, click where it starts, scroll, then `Shift`+click where it ends."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Selecting,
        text: r#"Press `Ctrl+C` to copy text with its bold, links and tables, for an email or a Word document. Press `Ctrl+Shift+C` to copy the markdown."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Selecting,
        text: r#"Activate "Copy on right click" in the settings to quickly copy selected text with the mouse."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"Press `Ctrl+E` to edit the file, and `Escape` to go back to reading."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"When you edit a markdown file, you see its symbols, such as `**` for bold and `#` for a heading."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Editing,
        text: r#"Not sure if you are editing? Look at the window title, it says `editing`. A dot next to the file name means that you have unsaved changes."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"In the editor, press `Ctrl+X` to cut and `Ctrl+V` to paste."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To move a line, press `Ctrl+X` with nothing selected, then `Ctrl+V` in another place. `Ctrl+C` copies the line."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"Press `Ctrl+Z` to undo, and `Ctrl+Shift+Z` or `Ctrl+Y` to redo."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"Press `Ctrl+B` for bold, `Ctrl+I` for italic or `` Ctrl+` `` for code. It changes the selected text, or the word at the cursor. Press again to remove it."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To type in bold, press `Ctrl+B`, type your text, then press `Ctrl+B` again. `Ctrl+I` and `` Ctrl+` `` work the same way."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To create a link, select some text and press `Ctrl+K`. You can also paste a web address over the selected text."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"`Ctrl+U` changes the case of the selected text, or of the word under the cursor: lower case, then Capitalized Words, then UPPER CASE. Link addresses, inline code, HTML tags and formulas are unaffected."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To add a picture to a markdown file, paste it with `Ctrl+V` or drop the image file on the window. Oryx saves a pasted picture in an `images` folder next to the file."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"When you paste a picture larger than 2560 pixels, Oryx makes it smaller. To paste it at its full size, press `Ctrl+Shift+V`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To create a list, select some lines and press `Alt+-` for bullets, `Alt+1` for numbers or `Alt+X` for tasks. Press again to remove it."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To show some lines as a quote, select them and press `Alt+.`. Press again to remove the quote."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To create a heading, press `Ctrl+1` to `Ctrl+6`, depending on the level. Press again to remove it."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To check or uncheck a task in the editor, press `Ctrl+L`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To check a task while you read, click its box. Press `Ctrl+S` to save the change."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To move the current line or the selected lines, press `Alt+Up` or `Alt+Down`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"Press `Ctrl+Shift+D` to duplicate the current line and `Ctrl+Shift+K` to delete it. It also works on several selected lines."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To comment or uncomment the current line or the selected lines, press `Ctrl+/`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To put text in brackets or quotes, select it and type the bracket or the quote. In a markdown file, `*` and `_` work too."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"When you press `Enter` in a list, Oryx adds the next bullet, number or task. Press `Enter` on an empty item to end the list."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"In a markdown file, press `Shift+Enter` to start a new line without starting a new paragraph."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"Press `Tab` to move the selected lines to the right and `Shift+Tab` to move them back. In a list, `Tab` makes an item a sub-item."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"In the editor, press `Ctrl+Left` or `Ctrl+Right` to move one word at a time, and `Ctrl+Backspace` or `Ctrl+Delete` to delete a word."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"In the editor, press `Ctrl+Home` to go to the start of the file and `Ctrl+End` to go to the end."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To turn on line numbers, open the settings with `Ctrl+,`. The numbers show in the left margin of code and text files, and of a markdown file while you edit it. In the editor, the number of the current line is in a small box."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"The status bar shows the line you are on and the number of words. Select some text to count only its words. You can turn it on or off in the settings (`Ctrl+,`)."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To save your work automatically, open the settings with `Ctrl+,`. Oryx can save when you switch to another window, or some time after you stop typing."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"To type Chinese, Japanese or Korean, open the settings with `Ctrl+,` and turn on "Input method"."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Editing,
        text: r#"If another program changed the file, Oryx does not save over it automatically. It shows a notice, and you can press `Ctrl+S` to save your version."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Editing,
        text: r#"You cannot edit books, or a file that Oryx could not read correctly."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"Press `F9` to turn typewriter mode on or off. The line you write stays in the middle of the window."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Editing,
        text: r#"`F8` toggles focus mode. You can define the number of focus lines in the settings."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"Press `Ctrl+T` to change the theme. Use the arrows to try the themes, `Enter` to choose one and `Escape` to cancel."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"Oryx comes with over thirty themes. A theme is a text file with 51 colors."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"In the list of themes, use the icons at the right to edit or duplicate a theme. You can also delete a custom theme, or double click its name to rename it."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"You can change the colors of a theme and see the result on the page. If the theme comes with Oryx, you edit a copy."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"In the theme editor, a small square shows the color before and after your change. Click its left half to cancel the change."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"To create a theme from a picture, give the picture and a theme file of Oryx to an AI assistant, and ask for a matching theme."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"Press `Ctrl+,` to open the settings. The line under the list says what the selected setting applies to."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"If the page looks too small or too large, change the interface scale in the settings, from -50% to +100%."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"On a wide screen, you might prefer fewer characters per line. Open the settings with `Ctrl+,`, go to the Text tab and select the "Text width" you like."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"In the settings (Text tab), you can control the vertical space between lines for markdown and for plain text."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"Press `Ctrl+J` to justify the text, as in a printed book. Oryx remembers your choice for books and for markdown files."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Looks,
        text: r#"If the reading direction of a book is wrong, press `Ctrl+D` to change it. Oryx remembers it for this book."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Export,
        text: r#"Press `Ctrl+P` to export the document to PDF. The headings are converted to PDF outlines."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Export,
        text: r#"To choose the theme, the fonts and the page size of the PDF, open the settings with `Ctrl+,` and go to the PDF tab."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Export,
        text: r#"The PDF has separate settings. You can read in a dark theme and export in a light one."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Export,
        text: r#"To print in black and white, choose the `black-and-white` theme in the PDF tab of the settings (`Ctrl+,`)."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Export,
        text: r#"To start a new page in the PDF, write `\newpage` in one line. It shows as a dashed line on the screen."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Export,
        text: r#"In the PDF, a heading stays with the text that follows. A line, an image or a table row is not cut between two pages (unless the row is taller than a page)."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To start a new line in a paragraph, end the line before it with two spaces or a backslash."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To highlight text, write `==text==` or `::text::`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To write a small number below or above the text, use `H~2~O` or `x^2^`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To write an emoji, type its name between colons, for example `:tada:`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"When you read a markdown file, Oryx shows curly quotes in place of straight ones, and a long dash in place of `---`. The file does not change."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To create a definition list, write the term in one line and each definition in the next lines, starting with a colon."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To create a colored box like this one, start a quote with `[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]` or `[!CAUTION]`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To link to a heading, write `{#install}` at the end of the heading, then `[the text](#install)` where you want the link."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"You don't need to number your footnotes, Oryx numbers them in order. Click the number of a footnote to go back to the text."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To explain an abbreviation, write `*[W3C]: World Wide Web Consortium` anywhere in the file. The explanation shows when the mouse is on W3C."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To write a formula, put it between dollar signs, for example `$x^2 + 1$`. Use `$$` on each side to show it on a separate line."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To learn how to write formulas, press `F1` and follow the Math link."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"Some markdown files start with a block between two `---` lines, the front matter. You can show it as a table, as text, or hide it, in the settings (`Ctrl+,`)."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"You can align individual columns of a table: in the line under the header, `:---:` centers a column and `---:` aligns it to the right. The alignment is not lost when you copy the table."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"When a table is too wide, Oryx puts the text of its cells on several lines, so it fits the page."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To color a block of code, write the name of the language after the first three backticks. Oryx knows over a hundred languages."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"You can also open code files. Oryx shows them in color."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"Oryx recognizes files such as `Dockerfile` and `Makefile` by their name."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"Oryx can recognize a script by its content, even if its name has no extension."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To read a diff in color, open a `.diff` or `.patch` file, or run `git diff | oryx`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"A link can open another file at a heading, for example `README.md#install`. Web links open in your browser."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Markdown,
        text: r#"Oryx keeps a copy of web images, so you can see them offline. To delete the copies, run `oryx --clear-cache`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"The search also finds text inside a closed `<details>` section, and opens the section."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"You can use HTML in markdown, as on GitHub: tables, images with a width, and tags such as `<kbd>`, `<mark>`, `<sub>` and `<sup>`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Markdown,
        text: r#"To center some text, write it in `<p align="center">`. To align it to the right, use `<p align="right">`."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Books,
        text: r#"You can read EPUB, FB2, MOBI and AZW3 books in Oryx, with the theme you like."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Books,
        text: r#"When you reopen a book, you are back where you stopped reading."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Books,
        text: r#"Oryx shows Arabic and Hebrew from right to left."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Books,
        text: r#"The window title shows the title and the format of a book."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Books,
        text: r#"In a comic (CBZ or CBR), press `Ctrl+Minus` to see one page at a time, then two pages side by side. Press `Ctrl+0` to see the whole page."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Books,
        text: r#"When you read a comic page by page, press `Up`, `Down` or `Space` to turn the pages."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Books,
        text: r#"If a comic is read from right to left, such as a manga, press `Ctrl+D` to swap the two pages. Oryx remembers it for this comic."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Books,
        text: r#"To try a book or a big markdown file, open the `examples` folder installed with Oryx."#,
    },
    Tip {
        kind: TipKind::Tip,
        area: Area::Help,
        text: r#"Press `F1` to see the shortcuts and the markdown syntax. Press it again to close the page."#,
    },
    Tip {
        kind: TipKind::Note,
        area: Area::Help,
        text: r#"`Escape` closes a dialog, the search bar, a selection or the editor. If nothing is open, it closes Oryx."#,
    },
];

/// Where the picture of an icon is on the help page. No file is
/// behind the address: the window pins the icon's pixels in the page's
/// pictures (`MediaCache::pin`).
pub fn icon_address(icon: Icon) -> String {
    format!("help:icon/{}", icon.name())
}

/// The side of an icon's pinned pixels. The page shows it smaller: an
/// icon is as high as the body size times the zoom and the display's
/// scale, 132 px at a zoom of 3 on a display at 2, and 192 px there
/// with the largest body size.
pub const ICON_SIDE: u32 = 192;

/// The side of an icon on the page, in the pixels of an `<img>`: the
/// body size of the reference, so an icon is as high as the text of its
/// line at each body size and zoom.
const ICON_SHOWN: u32 = 22;

/// The legend of the status bar's icons: a bullet per icon, in the
/// bar's order, with the zone's name, the icon, then its meaning, and
/// the key that changes the state where a key does. A
/// bullet opens with words: a picture that opens a line has a row of
/// its own in the layout, and its text would go under it. One icon to
/// a bullet, so that a narrow window cannot leave an icon at the end
/// of a line beside the meaning of the next.
const BAR_LEGEND: &[(Icon, &str, &str)] = &[
    (
        Icon::PaneSidebar,
        "Keys:",
        "in the sidebar, `Right` to go to the document",
    ),
    (
        Icon::PaneDocument,
        "Keys:",
        "in the document, `Left` to go to the sidebar",
    ),
    (
        Icon::PaneAlone,
        "Keys:",
        "in the document, the sidebar hidden, `Ctrl+Shift+B` to show it",
    ),
    (Icon::Reading, "Mode:", "reading, `Ctrl+E` to edit"),
    (Icon::Editing, "Mode:", "editing, `Ctrl+E` to read"),
    (Icon::Modified, "File:", "unsaved changes"),
    (Icon::Focus, "Focus mode:", "on, `F8` to turn it off"),
    (
        Icon::Typewriter,
        "Typewriter mode:",
        "on, `F9` to turn it off",
    ),
    (
        Icon::DirectionLtr,
        "Direction:",
        "left to right, set with `Ctrl+D`",
    ),
    (
        Icon::DirectionRtl,
        "Direction:",
        "right to left, set with `Ctrl+D`",
    ),
    (Icon::Busy, "Busy:", "Oryx is working on the open file"),
];

/// The legend as markdown: a line that names it, then its bullets.
fn bar_legend() -> String {
    use std::fmt::Write;
    let mut out = String::from("The icons of the status bar:\n\n");
    for (icon, zone, meaning) in BAR_LEGEND {
        // A key of a meaning in the platform's form: Cmd on a Mac.
        let meaning = keymap::display(meaning);
        let _ = writeln!(
            out,
            "- {zone} <img src=\"{}\" width=\"{ICON_SHOWN}\" height=\"{ICON_SHOWN}\" alt=\"\"> {meaning}",
            icon_address(*icon),
        );
    }
    out
}

/// The generated page.
pub fn page() -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(SYNTAX.len() + 8192);
    let _ = write!(
        out,
        "# Oryx v{} quick reference\n\n",
        env!("CARGO_PKG_VERSION")
    );
    let _ = writeln!(
        out,
        "- [Oryx navigation and shortcuts](#shortcuts)\n\
         - [Markdown syntax with examples](#markdown-syntax)\n\
         - [Math tutorial and LaTeX reference]({MATH_LINK})\n\n\
         Press {} or {} to close this. \
         Full documentation is on [GitHub](https://github.com/wmahfoudh/oryx).\n\n{}\n## Shortcuts",
        keymap::display("F1"),
        keymap::display("Escape"),
        bar_legend(),
    );
    let mut section = "";
    for row in keymap::SHORTCUTS {
        if row.section != section {
            section = row.section;
            let _ = write!(out, "\n### {section}\n\n| Shortcut | Action |\n|---|---|\n");
        }
        let _ = writeln!(
            out,
            "| {} | {} |",
            code(&keymap::display(row.keys)),
            row.action
        );
    }
    out.push_str("\n### While editing\n\n");
    let _ = writeln!(
        out,
        "The arrows, `Home`, `End`, `Page Up` and `Page Down` move the caret. \
         `{}` / `{}` jump by word, `{}` / `{}` jump to the ends of the file, and \
         `{}` / `{}` delete by word. Typing replaces a selection, and `{}` followed \
         by typing replaces the whole file. `Enter` keeps the line's indentation, \
         and in a markdown file it continues lists and quotes, while `Shift+Enter` \
         adds a line break inside the paragraph or the item. `Tab` indents and \
         `Shift+Tab` removes an indent, over every selected line at once; at a \
         list marker, `Tab` nests the item.",
        keymap::display("Ctrl+Left"),
        keymap::display("Ctrl+Right"),
        keymap::display("Ctrl+Home"),
        keymap::display("Ctrl+End"),
        keymap::display("Ctrl+Backspace"),
        keymap::display("Ctrl+Delete"),
        keymap::display("Ctrl+A"),
    );
    out.push_str(
        "\nClosing, quitting or reloading with unsaved changes asks first: \
         `S` saves, `D` discards, `Escape` keeps editing, or the arrows and `Enter` \
         pick one of the three.\n",
    );
    out.push_str("\n### Sidebar\n\n");
    let _ = writeln!(
        out,
        "`{}` moves the keys to the sidebar and `{}` brings them back to the document. \
         In the sidebar, `Up` and `Down` move the selection, `Enter` opens the selected \
         file or folder (the `..` row goes up), or jumps to the selected heading on the \
         outline tab, and `{}` switches between the files and the outline. `{}` opens the \
         highlighted file in a new Oryx window, and so does a middle click on its row, so \
         the file you are editing stays as it is.",
        keymap::display("Left"),
        keymap::display("Right"),
        keymap::display("Ctrl+Tab"),
        keymap::display("Ctrl+Enter"),
    );
    out.push_str("\n### Mouse and touch\n\n");
    let _ = writeln!(
        out,
        "A double click selects the word, a triple click the paragraph or the code line, \
         and a click with `Shift` held extends the selection to where you click. \
         The wheel scrolls, and with `{}` held it zooms; dragging the scrollbar or its \
         track jumps. A file dropped onto the window opens, and a dropped folder opens \
         the sidebar on it. On a touch screen, swiping scrolls with momentum, tapping \
         clicks, and a two-finger pinch zooms.",
        keymap::display("Ctrl"),
    );
    out.push('\n');
    out.push_str(&syntax_part());
    out
}

/// The syntax reference as shipped, in step with each release by
/// construction.
const SYNTAX: &str = include_str!("../../SYNTAX.md");

/// The math reference as shipped, the page `MATH.md`, in step with each
/// release by construction.
const MATH: &str = include_str!("../../MATH.md");

/// The address of the math page inside the help, and of the way back.
/// The app catches both while the help shows, as it catches the tip
/// link; in a file of the user's they do nothing.
pub const MATH_LINK: &str = "help:math";
pub const QUICK_LINK: &str = "help:quick";

/// The sentences of the page that send its reader to Oryx. The F1 reader
/// is there already, so the help's copy leaves them out; a test checks
/// that the page still has them as written here.
const OPEN_IN_ORYX: &str = " It is written for Oryx: open it there, or press `F1` and follow the \
                            Math link. GitHub does not render every command on it.";

/// The math page of the help: `MATH.md` whole, after a line with the way
/// back to the quick reference, less the sentences that send the reader
/// to Oryx.
pub fn math_page() -> String {
    format!(
        "Back to the [quick reference]({QUICK_LINK}). Press {} or {} to close this.\n\n{}",
        keymap::display("F1"),
        keymap::display("Escape"),
        MATH.replacen(OPEN_IN_ORYX, "", 1)
    )
}

/// Where the reference's links to files beside it reach from a page
/// with no file behind it: the README and the test picture on GitHub.
const README_URL: &str = "https://github.com/wmahfoudh/oryx/blob/main/README.md";
const TEST_IMAGE_URL: &str =
    "https://raw.githubusercontent.com/wmahfoudh/oryx/main/examples/oryx-test.png";

/// The syntax reference as the page's second part: the frontmatter
/// dropped, the file's title turned into the part's heading and every
/// other heading moved one level down so the outline folds the part
/// as one branch, the rendered links and pictures reaching GitHub. Code
/// samples pass through exactly as typed, being the lesson; a fence
/// closes only on a fence of its own kind at least as long, so the
/// sample that holds fences of its own stays whole.
fn syntax_part() -> String {
    let body = strip_frontmatter(SYNTAX);
    let mut out = String::with_capacity(body.len() + 512);
    let mut fence: Option<(char, usize)> = None;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let ch = trimmed.chars().next().unwrap_or('`');
            let len = trimmed.chars().take_while(|&c| c == ch).count();
            match fence {
                None => fence = Some((ch, len)),
                Some((open, open_len))
                    if ch == open && len >= open_len && trimmed[len..].trim().is_empty() =>
                {
                    fence = None
                }
                Some(_) => {}
            }
            out.push_str(line);
        } else if fence.is_some() {
            out.push_str(line);
        } else if line == "# Oryx syntax reference" {
            out.push_str("## Markdown syntax");
        } else if line.starts_with('#') {
            // Markdown has six levels: the deepest stays where it is.
            if line.chars().take_while(|&c| c == '#').count() < 6 {
                out.push('#');
            }
            out.push_str(line);
        } else {
            out.push_str(&demote_html_headings(
                &line
                    .replace("](README.md", &format!("]({README_URL}"))
                    .replace("](MATH.md", &format!("]({MATH_LINK}"))
                    .replace("examples/oryx-test.png", TEST_IMAGE_URL),
            ));
        }
        out.push('\n');
    }
    out
}

/// An HTML heading one level down, `<h3>` to `<h4>`, the way the `#`
/// lines move; `<h6>` stays, the deepest there is.
fn demote_html_headings(line: &str) -> String {
    let mut out = line.to_string();
    for level in (1..6).rev() {
        out = out
            .replace(&format!("<h{level}>"), &format!("<h{}>", level + 1))
            .replace(&format!("</h{level}>"), &format!("</h{}>", level + 1));
    }
    out
}

/// The text after a leading `---` block, or the whole text without one.
fn strip_frontmatter(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("---\n") else {
        return text;
    };
    match rest.find("\n---\n") {
        Some(end) => &rest[end + 5..],
        None => text,
    }
}

/// A chord as a code span. A chord holding a backtick takes the
/// double-backtick form, the only one markdown reads whole.
fn code(chord: &str) -> String {
    if chord.contains('`') {
        format!("`` {chord} ``")
    } else {
        format!("`{chord}`")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::model::BlockKind;

    #[test]
    fn every_shortcut_stands_on_the_page() {
        let page = page();
        for row in keymap::SHORTCUTS {
            assert!(
                page.contains(&keymap::display(row.keys)),
                "the page names {}",
                row.keys
            );
            assert!(
                page.contains(row.action),
                "the page describes {}",
                row.action
            );
        }
        for section in ["Files", "Navigation", "Edit", "Export"] {
            assert!(page.contains(section), "the page has a {section} caption");
        }
    }

    /// The settings dialog sets the fonts, the sizes and the interface
    /// scale; the row that opens it says so, since a fresh install on a
    /// scaled screen starts there.
    #[test]
    fn the_settings_row_names_the_interface_scale() {
        let row = keymap::SHORTCUTS
            .iter()
            .find(|row| row.keys == "Ctrl+,")
            .expect("the settings row");
        assert!(row.action.contains("scale"), "{}", row.action);
    }

    #[test]
    fn the_arrow_row_says_where_the_keys_go() {
        let row = keymap::SHORTCUTS
            .iter()
            .find(|row| row.keys == "Left / Right")
            .expect("the arrow row");
        assert_eq!(row.action, "Move to the sidebar / to the document");
    }

    #[test]
    fn the_sidebar_paragraph_says_what_enter_does_there() {
        let page = page();
        assert!(page.contains("## Sidebar"), "{page}");
        assert!(page.contains("opens the selected file or folder"), "{page}");
        assert!(page.contains("outline"), "{page}");
    }

    #[test]
    fn the_welcome_page_points_at_the_settings_and_the_documentation() {
        let page = welcome(0);
        assert!(
            page.contains(&format!(
                "`{}` opens the settings",
                keymap::display("Ctrl+,")
            )),
            "{page}"
        );
        assert!(page.contains("interface scale"), "{page}");
        assert!(
            page.contains("[GitHub](https://github.com/wmahfoudh/oryx)"),
            "{page}"
        );
    }

    #[test]
    fn the_welcome_page_names_the_four_chords_and_nothing_unbound() {
        let page = welcome(0);
        for keys in ["Ctrl+O", "Ctrl+Shift+B", "Ctrl+,", "F1"] {
            assert!(
                page.contains(&format!("`{}`", keymap::display(keys))),
                "the welcome page names {keys}"
            );
        }
        let bound: Vec<String> = keymap::SHORTCUTS
            .iter()
            .map(|row| keymap::display(row.keys))
            .collect();
        // The tip block names its own keys; the page's chords all stand
        // in the lines above it.
        let fixed = page.split("\n> [!").next().unwrap();
        for chord in fixed.split('`').skip(1).step_by(2) {
            assert!(
                bound.contains(&chord.to_string()),
                "the welcome page names {chord}, which the keymap does not bind"
            );
        }
        assert!(page.starts_with("# Oryx\n"), "the page opens on the name");
        assert!(fixed.lines().count() <= 14, "the page stays short: {page}");
    }

    /// The code spans of a tip that name keys: a chord with a modifier,
    /// or a function key.
    fn chords_of(text: &str) -> Vec<String> {
        pulldown_cmark::Parser::new(text)
            .filter_map(|event| match event {
                pulldown_cmark::Event::Code(span) => Some(span.to_string()),
                _ => None,
            })
            .filter(|span| {
                span.starts_with("Ctrl+")
                    || span.starts_with("Alt+")
                    || span.starts_with("Shift+")
                    || (span.starts_with('F') && span[1..].chars().all(|c| c.is_ascii_digit()))
            })
            .collect()
    }

    /// The chords the keymap binds, each entry split into its keys:
    /// "F5 / Ctrl+R" binds two, "Ctrl+1 to Ctrl+6" names its two ends.
    fn bound_chords() -> Vec<String> {
        keymap::SHORTCUTS
            .iter()
            .flat_map(|row| {
                row.keys
                    .split(" / ")
                    .flat_map(|part| part.split(", "))
                    .flat_map(|part| part.split(" to "))
                    .map(str::to_string)
            })
            .collect()
    }

    /// The text editor's own movement keys, documented in the README
    /// and handled by the editor rather than the keymap.
    const EDITOR_KEYS: &[&str] = &[
        "Ctrl+Left",
        "Ctrl+Right",
        "Ctrl+Home",
        "Ctrl+End",
        "Ctrl+Backspace",
        "Ctrl+Delete",
        "Shift+Tab",
        "Shift+Enter",
    ];

    #[test]
    fn every_chord_a_tip_names_is_bound() {
        let bound = bound_chords();
        for tip in TIPS {
            for chord in chords_of(tip.text) {
                assert!(
                    bound.contains(&chord) || EDITOR_KEYS.contains(&chord.as_str()),
                    "a tip names {chord}, which nothing binds: {}",
                    tip.text
                );
            }
        }
    }

    #[test]
    fn every_keymap_entry_has_a_tip() {
        let named: Vec<String> = TIPS.iter().flat_map(|tip| chords_of(tip.text)).collect();
        for chord in bound_chords() {
            let plain = !chord.contains('+') && !chord.starts_with('F');
            assert!(plain || named.contains(&chord), "no tip names {chord}");
        }
        for key in [
            "Up", "Down", "Left", "Right", "Home", "End", "Space", "Escape",
        ] {
            assert!(
                TIPS.iter()
                    .any(|tip| tip.text.contains(&format!("`{key}`"))),
                "no tip names {key}"
            );
        }
    }

    #[test]
    fn a_tip_block_is_an_alert_of_its_kind_with_the_link_right_under_it() {
        let tip = &TIPS[0];
        let block = tip_block(0);
        assert!(block.starts_with("> [!TIP]\n> "), "{block}");
        assert!(block.contains(&keymap::display(tip.text)), "{block}");
        assert!(
            block.ends_with(&format!(
                "\n\n<p align=\"right\">\n\n[more tips...]({NEXT_TIP_LINK})\n\n</p>\n"
            )),
            "{block}"
        );
        let order = rotation();
        let note = order
            .iter()
            .position(|&i| TIPS[i].kind == TipKind::Note)
            .unwrap();
        assert!(tip_block(note).starts_with("> [!NOTE]\n> "));
        let warning = order
            .iter()
            .position(|&i| TIPS[i].kind == TipKind::Warning)
            .unwrap();
        assert!(tip_block(warning).starts_with("> [!WARNING]\n> "));
    }

    /// The rotation takes one tip from each area in turn, so the first
    /// launches show one basic thing per area and two launches in a row
    /// never come from the same area while another area still has tips.
    #[test]
    fn the_rotation_takes_turns_across_the_areas() {
        let order = rotation();
        assert_eq!(order.len(), TIPS.len(), "every tip once");
        let mut seen = order.clone();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), TIPS.len(), "no tip twice");
        let areas: Vec<Area> = order.iter().map(|&i| TIPS[i].area).collect();
        let mut first_ten = areas[..10].to_vec();
        first_ten.sort();
        first_ten.dedup();
        assert_eq!(
            first_ten.len(),
            10,
            "the first ten launches cover the ten areas"
        );
        assert_eq!(order[0], 0, "the first tip is the first of the files area");
        let mut left: std::collections::HashMap<Area, usize> = Default::default();
        for tip in TIPS {
            *left.entry(tip.area).or_default() += 1;
        }
        for pair in order.windows(2) {
            let (a, b) = (TIPS[pair[0]].area, TIPS[pair[1]].area);
            *left.get_mut(&a).unwrap() -= 1;
            let others_left = left.iter().any(|(area, n)| *area != a && *n > 0);
            assert!(
                a != b || !others_left,
                "two {a:?} tips in a row while another area still has some"
            );
        }
    }

    #[test]
    fn every_area_opens_on_its_most_basic_tip() {
        let order = rotation();
        let first: Vec<&str> = order[..10].iter().map(|&i| TIPS[i].text).collect();
        assert!(
            first[0].starts_with("To open a file, you can drop it"),
            "{}",
            first[0]
        );
        assert!(
            first[1].starts_with("Press `Up` and `Down` to scroll"),
            "{}",
            first[1]
        );
        assert!(
            first[2].starts_with("Press `Ctrl+F` to search"),
            "{}",
            first[2]
        );
        assert!(
            first[4].starts_with("Press `Ctrl+E` to edit the file"),
            "{}",
            first[4]
        );
    }

    #[test]
    fn the_rotation_wraps_and_the_page_carries_the_tip() {
        assert_eq!(
            tip_block(TIPS.len()),
            tip_block(0),
            "past the end, the first again"
        );
        assert_eq!(tip_block(TIPS.len() + 3), tip_block(3));
        let page = welcome(5);
        assert!(page.contains(&tip_block(5)), "{page}");
        assert_ne!(welcome(5), welcome(6), "each index its own tip");
    }

    #[test]
    fn the_tip_sits_under_the_shortcuts_line() {
        let page = welcome(0);
        let at = |needle: &str| {
            page.find(needle)
                .unwrap_or_else(|| panic!("{needle} is missing: {page}"))
        };
        let shortcuts = at("lists the shortcuts, the markdown syntax and the math commands.");
        let tip = at("> [!");
        let drop = at("You can also drag and drop a file here.");
        let github = at("[GitHub](https://github.com/wmahfoudh/oryx)");
        assert!(shortcuts < tip, "the tip comes after the F1 line: {page}");
        assert!(tip < drop, "the tip comes before the drop line: {page}");
        assert!(
            drop < github,
            "the page closes on the documentation: {page}"
        );
        let between = &page[shortcuts..tip];
        assert_eq!(
            between.matches("\n\n").count(),
            1,
            "nothing stands between the F1 line and the tip: {page}"
        );
    }

    #[test]
    fn every_tip_is_short_and_ends_as_a_sentence() {
        for tip in TIPS {
            assert!(tip.text.len() <= 320, "too long: {}", tip.text);
            assert!(tip.text.ends_with('.'), "no full stop: {}", tip.text);
            assert!(!tip.text.contains('\n'), "one paragraph: {}", tip.text);
        }
        assert!(TIPS.len() >= 50, "the list covers Oryx: {}", TIPS.len());
    }

    #[test]
    fn the_mouse_paragraph_names_dropping_and_the_wheel_zoom() {
        let page = page();
        assert!(page.contains("dropped onto the window opens"));
        assert!(page.contains(&format!("with `{}` held it zooms", keymap::display("Ctrl"))));
        assert!(welcome(0).contains("drag and drop a file here"));
    }

    #[test]
    fn the_page_names_the_version_and_the_project_homes() {
        let page = page();
        assert!(
            page.contains(env!("CARGO_PKG_VERSION")),
            "the running version stands on the page"
        );
        assert!(page.contains("https://github.com/wmahfoudh/oryx"));
        assert!(!page.contains("codeberg"), "GitHub is the only host named");
    }

    /// The inline-code chord holds a backtick, which a single-backtick
    /// code span cannot carry: the page writes it in the double-backtick
    /// form and markdown reads it back whole.
    #[test]
    fn the_backtick_chord_survives_as_a_code_span() {
        let page = page();
        let chord = keymap::display("Ctrl+`");
        assert!(page.contains(&format!("`` {chord} ``")), "{page}");
        assert!(
            !page.contains(&format!("`{chord}`")),
            "a single-backtick span breaks on the chord: {page}"
        );
        let spans: Vec<String> = pulldown_cmark::Parser::new(&page)
            .filter_map(|event| match event {
                pulldown_cmark::Event::Code(text) => Some(text.to_string()),
                _ => None,
            })
            .collect();
        assert!(
            spans.iter().any(|span| span == &chord),
            "markdown reads the chord back whole: {spans:?}"
        );
    }

    #[test]
    fn the_welcome_page_says_the_sidebar_key_shows_and_hides_the_panel() {
        let welcome = welcome(0);
        assert!(
            welcome.contains("shows or hides the folder sidebar"),
            "the key toggles, and the page says so: {welcome}"
        );
    }

    fn headings(doc: &crate::doc::model::Document) -> Vec<(u8, String)> {
        doc.blocks
            .iter()
            .filter_map(|b| match &b.kind {
                BlockKind::Heading { level, spans, .. } => Some((
                    *level,
                    spans
                        .iter()
                        .map(|s| s.text(&doc.source))
                        .collect::<String>(),
                )),
                _ => None,
            })
            .collect()
    }

    /// The syntax reference stands on the page whole, every heading of
    /// the file one level down, so the outline shows it as one branch
    /// beside the shortcuts.
    #[test]
    fn every_heading_of_the_syntax_reference_stands_on_the_page_one_level_down() {
        let reference = crate::doc::markdown::parse(include_str!("../../SYNTAX.md").to_string());
        let page = crate::doc::markdown::parse(page());
        let on_page = headings(&page);
        for (level, text) in headings(&reference) {
            let want = if text == "Oryx syntax reference" {
                (2, "Markdown syntax".to_string())
            } else {
                ((level + 1).min(6), text)
            };
            assert!(on_page.contains(&want), "missing {want:?}");
        }
        assert!(on_page.contains(&(2, "Shortcuts".to_string())));
        assert!(
            on_page.contains(&(3, "Files".to_string())),
            "the shortcut sections moved down under their part"
        );
    }

    #[test]
    fn the_two_jump_links_resolve_to_headings_on_the_page() {
        let text = page();
        assert!(
            text.contains("[Oryx navigation and shortcuts](#shortcuts)"),
            "{text}"
        );
        assert!(text.contains("[Markdown syntax with examples](#markdown-syntax)"));
        let doc = crate::doc::markdown::parse(text);
        for slug in ["shortcuts", "markdown-syntax"] {
            assert!(
                doc.blocks.iter().any(
                    |b| matches!(&b.kind, BlockKind::Heading { anchor, .. } if anchor == slug)
                ),
                "no heading with the anchor {slug}"
            );
        }
    }

    /// The bundled copy drops the file's frontmatter, reaches the README
    /// and the test picture on GitHub where the file reached them beside
    /// it, and leaves the code samples exactly as typed.
    #[test]
    fn the_reference_arrives_without_its_frontmatter_or_files_beside_it() {
        let text = page();
        assert_eq!(
            text.matches("title: Oryx syntax reference").count(),
            1,
            "the frontmatter is dropped; its code sample in the Frontmatter section stays"
        );
        assert_eq!(
            text.matches("](README.md").count(),
            2,
            "the code samples keep the link"
        );
        assert_eq!(
            text.matches("](https://github.com/wmahfoudh/oryx/blob/main/README.md")
                .count(),
            2,
            "the rendered links reach GitHub"
        );
        assert_eq!(text.matches("](examples/oryx-test.png)").count(), 1);
        assert_eq!(text.matches("src=\"examples/oryx-test.png\"").count(), 1);
        assert_eq!(
            text.matches(
                "https://raw.githubusercontent.com/wmahfoudh/oryx/main/examples/oryx-test.png"
            )
            .count(),
            2,
            "the rendered picture comes from GitHub"
        );
        assert!(
            text.contains("```markdown\n# Heading 1\n## Heading 2\n"),
            "sample headings stay as typed"
        );
        assert!(
            text.contains("\n#### Heading 3\n"),
            "rendered headings move down"
        );
    }

    #[test]
    fn the_page_is_the_quick_reference() {
        let text = page();
        assert!(
            text.starts_with(&format!(
                "# Oryx v{} quick reference\n",
                env!("CARGO_PKG_VERSION")
            )),
            "{}",
            text.lines().next().unwrap_or("")
        );
        assert!(
            welcome(0).contains("lists the shortcuts, the markdown syntax and the math commands")
        );
    }

    /// The quick reference opens on three links, a bullet each, in the
    /// user's words of 30/11/2026. The third is the math page, and the
    /// tip of the math commands calls it the Math link.
    #[test]
    fn the_page_opens_on_its_three_links() {
        let text = page();
        let top = format!(
            "# Oryx v{} quick reference\n\n\
             - [Oryx navigation and shortcuts](#shortcuts)\n\
             - [Markdown syntax with examples](#markdown-syntax)\n\
             - [Math tutorial and LaTeX reference]({MATH_LINK})\n\n\
             Press {} or {} to close this. \
             Full documentation is on [GitHub](https://github.com/wmahfoudh/oryx).\n\n\
             The icons of the status bar:\n\n",
            env!("CARGO_PKG_VERSION"),
            keymap::display("F1"),
            keymap::display("Escape"),
        );
        assert!(
            text.starts_with(&top),
            "{}",
            text.lines().take(8).collect::<Vec<_>>().join("\n")
        );
        let tip = TIPS
            .iter()
            .find(|tip| tip.text.contains("the Math link"))
            .map(|tip| tip.text);
        assert_eq!(
            tip,
            Some("To learn how to write formulas, press `F1` and follow the Math link.")
        );
    }

    /// The legend of the status bar's icons is under the close line
    /// and before the shortcuts: each icon once, as a picture at the
    /// page's own address, after the words that open its bullet. An
    /// icon a later task adds fails here until the legend has it.
    #[test]
    fn the_legend_shows_each_icon_of_the_status_bar_once() {
        let text = page();
        let from = text
            .find("The icons of the status bar:\n\n")
            .expect("the legend");
        let to = text.find("\n## Shortcuts\n").expect("the shortcuts");
        assert!(from < to, "the legend is before the shortcuts");
        assert!(text[..from].ends_with("oryx).\n\n"), "under the close line");
        let legend = &text[from..to];
        for icon in Icon::ALL {
            let picture = format!(
                "<img src=\"{}\" width=\"22\" height=\"22\" alt=\"\">",
                icon_address(icon)
            );
            assert_eq!(legend.matches(&picture).count(), 1, "{icon:?}");
        }
        assert_eq!(legend.matches("<img ").count(), Icon::ALL.len());
        let bullets: Vec<_> = legend
            .lines()
            .filter(|line| line.starts_with("- "))
            .collect();
        assert_eq!(bullets.len(), Icon::ALL.len(), "a bullet per icon");
        for bullet in bullets {
            assert!(!bullet.starts_with("- <img"), "a picture opens {bullet:?}");
            assert_eq!(bullet.matches("<img ").count(), 1, "{bullet:?}");
        }
    }

    /// A row of the legend whose state a key changes names that key,
    /// and the key is one of the shortcut table: the pane that has the
    /// keys, the mode, focus mode, typewriter mode and the direction.
    #[test]
    fn the_legend_names_the_key_that_changes_each_state() {
        let legend = bar_legend();
        for (icon, key) in [
            (Icon::PaneSidebar, "Right"),
            (Icon::PaneDocument, "Left"),
            (Icon::PaneAlone, "Ctrl+Shift+B"),
            (Icon::Reading, "Ctrl+E"),
            (Icon::Editing, "Ctrl+E"),
            (Icon::Focus, "F8"),
            (Icon::Typewriter, "F9"),
            (Icon::DirectionLtr, "Ctrl+D"),
            (Icon::DirectionRtl, "Ctrl+D"),
        ] {
            let bullet = legend
                .lines()
                .find(|line| line.contains(&icon_address(icon)))
                .expect("the icon's bullet");
            let shown = format!("`{}`", keymap::display(key));
            assert!(bullet.contains(&shown), "{bullet:?} names {shown}");
            assert_eq!(bullet.matches('`').count(), 2, "one key in {bullet:?}");
            assert!(
                keymap::SHORTCUTS
                    .iter()
                    .any(|shortcut| shortcut.keys.split(" / ").any(|keys| keys == key)),
                "{key} is a key of the shortcut table"
            );
        }
    }

    /// The layout puts each icon on a line of its bullet, at the size
    /// of the body text, with words before it and its meaning after it
    /// on that line.
    #[test]
    fn each_icon_of_the_legend_is_on_a_line_with_its_meaning() {
        use crate::doc::images::MediaCache;
        use crate::layout::{self, ViewConfig};
        use crate::style::fonts::FontStore;
        use crate::style::theme::Theme;
        let doc = crate::doc::markdown::parse(bar_legend());
        let theme = Theme::default_dark();
        let mut fonts = FontStore::new();
        let mut media = MediaCache::offline(std::path::PathBuf::from("."));
        for icon in Icon::ALL {
            let picture = crate::ui::icons::picture(icon, ICON_SIDE, theme.text.body)
                .expect("the icon renders");
            media.pin(icon_address(icon), picture);
        }
        let cfg = ViewConfig::default();
        let lay = layout::layout(&doc, &theme, &mut fonts, &mut media, &cfg, 1000.0);
        let places: Vec<_> = lay
            .images
            .iter()
            .filter(|place| place.src().is_some_and(|src| src.starts_with("help:icon/")))
            .collect();
        assert_eq!(
            places
                .iter()
                .map(|place| place.src().unwrap().to_string())
                .collect::<Vec<_>>(),
            Icon::ALL.map(icon_address),
            "each icon, in the bar's order"
        );
        let side = ICON_SHOWN as f32 * cfg.body_size * cfg.zoom / 22.0;
        for place in places {
            assert_eq!(
                (place.width, place.height),
                (side, side),
                "{:?}",
                place.src()
            );
            let (top, bottom) = (place.y, place.y + f64::from(place.height));
            let on_its_line: Vec<_> = lay
                .runs
                .iter()
                .filter(|run| run.y < bottom && top < run.y + f64::from(run.line_height))
                .collect();
            assert!(
                on_its_line.iter().any(|run| run.x + run.width <= place.x),
                "no words before {:?}",
                place.src()
            );
            assert!(
                on_its_line.iter().any(|run| run.x >= place.x + place.width),
                "no meaning after {:?}",
                place.src()
            );
        }
    }

    /// A list at the top of the page is a list for the parser: three
    /// items, a link each, and the close line a paragraph after them.
    #[test]
    fn the_three_links_are_a_list_of_three_items() {
        let doc = crate::doc::markdown::parse(page());
        let source: &str = &doc.source;
        let mut items = Vec::new();
        for block in &doc.blocks[1..4] {
            let BlockKind::ListItem { depth, spans, .. } = &block.kind else {
                panic!("not a list item: {:?}", block.kind);
            };
            assert_eq!(*depth, 0);
            let text: String = spans.iter().map(|span| span.text(source)).collect();
            let target = spans
                .iter()
                .map(|span| span.link.clone())
                .reduce(|a, b| if a == b { a } else { None })
                .flatten();
            items.push((target.unwrap_or_default(), text));
        }
        assert_eq!(
            items
                .iter()
                .map(|(target, text)| (target.as_str(), text.as_str()))
                .collect::<Vec<_>>(),
            [
                ("#shortcuts", "Oryx navigation and shortcuts"),
                ("#markdown-syntax", "Markdown syntax with examples"),
                (MATH_LINK, "Math tutorial and LaTeX reference"),
            ]
        );
        assert!(
            matches!(&doc.blocks[4].kind, BlockKind::Paragraph { .. }),
            "{:?}",
            doc.blocks[4].kind
        );
    }

    /// The syntax part's pointer to `MATH.md` reaches the math page of
    /// the help, not a file the page has none of.
    #[test]
    fn the_syntax_part_points_at_the_math_page_inside_the_help() {
        let text = page();
        assert!(text.contains(&format!("]({MATH_LINK})")), "{text}");
        assert!(!text.contains("](MATH.md"), "a file link survived");
    }

    /// The math page is `MATH.md` with a way back, less the sentences
    /// that send the reader to Oryx: the reader is already there.
    #[test]
    fn the_math_page_is_the_reference_with_a_way_back() {
        let text = math_page();
        assert!(
            text.starts_with(&format!(
                "Back to the [quick reference]({QUICK_LINK}). Press {} or {} to close this.\n\n# Math in Oryx\n",
                keymap::display("F1"),
                keymap::display("Escape")
            )),
            "{}",
            text.lines().next().unwrap_or("")
        );
        assert!(
            MATH.contains(OPEN_IN_ORYX),
            "the page's sentences moved: {OPEN_IN_ORYX:?}"
        );
        assert!(!text.contains("open it there"), "{text}");
        assert!(text.contains("\n## Tutorial\n") && text.contains("\n## Reference\n"));
    }

    /// The page's own links jump within it, as the quick reference's do.
    #[test]
    fn the_math_page_s_two_parts_resolve_to_headings() {
        let doc = crate::doc::markdown::parse(math_page());
        for slug in ["tutorial", "reference"] {
            assert!(
                doc.blocks.iter().any(
                    |b| matches!(&b.kind, BlockKind::Heading { anchor, .. } if anchor == slug)
                ),
                "no heading with the anchor {slug}"
            );
        }
    }

    #[test]
    fn both_pages_point_at_the_documentation_the_same_way() {
        let link = "Full documentation is on [GitHub](https://github.com/wmahfoudh/oryx).";
        assert!(welcome(0).contains(link), "{}", welcome(0));
        let text = page();
        assert!(
            text.contains(&format!(
                "Press {} or {} to close this. {link}",
                keymap::display("F1"),
                keymap::display("Escape")
            )),
            "{}",
            text.lines().nth(2).unwrap_or("")
        );
    }

    /// The reader of the F1 page is already in Oryx: the syntax part
    /// never sends them there.
    #[test]
    fn the_syntax_part_does_not_ask_to_open_the_file_in_oryx() {
        assert!(!page().contains("Open this file in Oryx"));
    }
}
