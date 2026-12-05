//! What the search window shows in each state (the Main, NoMatches and
//! Components boards), as pure rules the AppKit layer
//! applies: what the results card holds ([`body`]), the look of a row
//! ([`row_surface`], [`glyph_tint`]), of a column header ([`header_text`],
//! [`sort_glyph`]) and of a button ([`button_surface`]), what a click on a
//! syntax example types ([`with_example`]), where matches are
//! highlighted in a folder shown from "~" ([`folder_highlights`]), and
//! how the table shows a new page ([`keeps_row_views`],
//! [`rows_to_refresh`]).

#![forbid(unsafe_code)]

use std::ops::Range;

use fx_query::highlight::replace_prefix;
use fx_sort::Direction;

use crate::columns::Column;
use crate::file_glyph::Glyph;
use crate::formats::display_folder;
use crate::surface::Surface;
use crate::theme::Token;

/// What the results card shows under its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Body {
    /// The result rows.
    Rows,
    /// "No matches for “…”" with the syntax examples.
    NoMatches,
    /// "That isn't a valid regular expression".
    InvalidRegex,
    /// Nothing: no query and no rows (an empty index).
    Blank,
}

/// The card's body for a search field that holds a query (`has_query`:
/// anything but spaces) or not, the result count, and whether the search
/// failed on an invalid regular expression.
pub const fn body(has_query: bool, rows: usize, invalid_regex: bool) -> Body {
    if invalid_regex {
        Body::InvalidRegex
    } else if rows > 0 {
        Body::Rows
    } else if has_query {
        Body::NoMatches
    } else {
        Body::Blank
    }
}

/// A row's surface: selected (washed, rimmed, pressed) over hovered
/// (`well`); `None` at rest.
pub const fn row_surface(selected: bool, hovered: bool) -> Option<Surface> {
    if selected {
        Some(Surface::RowSelected)
    } else if hovered {
        Some(Surface::RowHover)
    } else {
        None
    }
}

/// A row's file glyph colour: `green-ink` on the selected row, else
/// `muted`.
pub const fn glyph_tint(selected: bool) -> Token {
    if selected {
        Token::GreenInk
    } else {
        Token::Muted
    }
}

/// A column header's colour: `green-ink` for the sorted column, else
/// `ink-strong` under the pointer and `muted` at rest.
pub const fn header_text(sorted: bool, hovered: bool) -> Token {
    if sorted {
        Token::GreenInk
    } else if hovered {
        Token::InkStrong
    } else {
        Token::Muted
    }
}

/// The chevron after the sorted column's title.
pub const fn sort_glyph(direction: Direction) -> Glyph {
    match direction {
        Direction::Ascending => Glyph::SortUp,
        Direction::Descending => Glyph::SortDown,
    }
}

/// Whether `column` is set right (figures): only Size.
pub const fn is_numeric(column: Column) -> bool {
    matches!(column, Column::Size)
}

/// A button's surface: the primary (green) one or not, being pressed or
/// not.
pub const fn button_surface(primary: bool, pressed: bool) -> Surface {
    match (primary, pressed) {
        (false, false) => Surface::Button,
        (false, true) => Surface::ButtonDown,
        (true, false) => Surface::PrimaryButton,
        (true, true) => Surface::PrimaryButtonDown,
    }
}

/// The search after a click on the syntax example `example`: the example
/// typed at the end of `query`, after one space, or alone when `query` is
/// blank. "No matches" offers the examples to narrow a search, so they add
/// to it rather than replace it.
pub fn with_example(query: &str, example: &str) -> String {
    let kept = query.trim_end();
    if kept.trim_start().is_empty() {
        example.to_owned()
    } else {
        format!("{kept} {example}")
    }
}

/// The most rows a new page may add or remove and still be shown in the
/// table's kept row and cell views ([`keeps_row_views`]). Telling the table
/// its row count changed costs time in proportion to the rows it gains or
/// loses: about 90 ns a row removed on the measuring Mac, so a keystroke
/// that narrows 2.4M results to 1.1M spent 115 ms there. Reloading the
/// table costs about the same for any count (some 8 ms: it builds the
/// visible cells again), so past this many rows, under 1 ms of the former,
/// a page reloads the table.
pub const MAX_KEPT_ROW_CHANGE: usize = 10_000;

/// Whether a page that takes the table from `old_rows` to `new_rows` rows
/// keeps its row and cell views, refreshing their contents
/// ([`rows_to_refresh`]), rather than reloading the table: when the count
/// changes by at most [`MAX_KEPT_ROW_CHANGE`] rows, as for a re-sort, a
/// refresh after file changes, or a keystroke that narrows a search a
/// little.
pub fn keeps_row_views(old_rows: usize, new_rows: usize) -> bool {
    old_rows.abs_diff(new_rows) <= MAX_KEPT_ROW_CHANGE
}

/// The rows whose cells a new page of `rows` rows refreshes: the rows the
/// table holds views for, its `prepared` rows and its `visible` ones (which
/// the prepared ones take in, once laid out), that the page still has.
/// Rows past the page's end lose their views, and rows it adds get theirs
/// when they are shown. An empty range adds no rows.
pub fn rows_to_refresh(prepared: Range<usize>, visible: Range<usize>, rows: usize) -> Range<usize> {
    let mut held = [prepared, visible].into_iter().filter(|r| !r.is_empty());
    let Some(first) = held.next() else {
        return 0..0;
    };
    let span = held.fold(first, |a, b| a.start.min(b.start)..a.end.max(b.end));
    span.start.min(rows)..span.end.min(rows)
}

/// The highlighted `ranges` of `folder` (UTF-16 units, as the search's
/// highlighter gives them) moved onto the Path column's text, which shows
/// the `home` folder as "~" ([`display_folder`]): a range inside the home
/// folder's part highlights the "~".
pub fn folder_highlights(
    folder: &str,
    home: Option<&str>,
    ranges: &[Range<usize>],
) -> Vec<Range<usize>> {
    if ranges.is_empty() {
        return Vec::new();
    }
    let shown = display_folder(folder, home);
    if shown == folder {
        return ranges.to_vec();
    }
    let home = home.map(|h| h.trim_end_matches('/')).unwrap_or("");
    replace_prefix(ranges, home.encode_utf16().count(), 1)
}
