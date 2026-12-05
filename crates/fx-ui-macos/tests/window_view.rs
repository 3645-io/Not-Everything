//! Contract tests for `fx_ui_macos::window_view`: what the search window
//! shows in each state (the Main, NoMatches and Components boards).

// Highlights are lists of ranges; many lists here hold one.
#![allow(clippy::single_range_in_vec_init)]

use fx_sort::Direction;
use fx_ui_macos::columns::Column;
use fx_ui_macos::file_glyph::Glyph;
use fx_ui_macos::surface::Surface;
use fx_ui_macos::theme::Token;
use fx_ui_macos::window_view::{
    Body, MAX_KEPT_ROW_CHANGE, body, button_surface, folder_highlights, glyph_tint, header_text,
    is_numeric, keeps_row_views, row_surface, rows_to_refresh, sort_glyph, with_example,
};

/// The card shows rows, "No matches for …" with a query and no rows, the
/// invalid regular expression message when the search could not run, and
/// nothing (the header only) without a query or rows.
#[test]
fn what_the_card_shows() {
    assert_eq!(body(true, 8, false), Body::Rows);
    assert_eq!(body(false, 2_014_377, false), Body::Rows);
    assert_eq!(body(true, 0, false), Body::NoMatches);
    assert_eq!(body(true, 0, true), Body::InvalidRegex);
    assert_eq!(body(false, 0, false), Body::Blank);
    // Spaces alone are no query.
    assert_eq!(body(false, 0, false), Body::Blank);
}

/// `.ne-row:hover { background: well }` and `[aria-pressed=true]`: washed,
/// rimmed and pressed; selection wins over hover.
#[test]
fn rows_at_rest_hover_and_selected() {
    assert_eq!(row_surface(false, false), None);
    assert_eq!(row_surface(false, true), Some(Surface::RowHover));
    assert_eq!(row_surface(true, false), Some(Surface::RowSelected));
    assert_eq!(row_surface(true, true), Some(Surface::RowSelected));
}

#[test]
fn file_glyphs_are_muted_or_green_ink_when_selected() {
    assert_eq!(glyph_tint(false), Token::Muted);
    assert_eq!(glyph_tint(true), Token::GreenInk);
}

/// `.ne-th { color: muted }`, `:hover { color: ink-strong }`,
/// `[data-active=true] { color: green-ink }` (later, so it wins).
#[test]
fn header_colours() {
    assert_eq!(header_text(false, false), Token::Muted);
    assert_eq!(header_text(false, true), Token::InkStrong);
    assert_eq!(header_text(true, false), Token::GreenInk);
    assert_eq!(header_text(true, true), Token::GreenInk);
    assert_eq!(sort_glyph(Direction::Ascending), Glyph::SortUp);
    assert_eq!(sort_glyph(Direction::Descending), Glyph::SortDown);
}

/// `.ne-th.num` and `.ne-num`: only Size is set right.
#[test]
fn only_the_size_column_is_right_aligned() {
    let numeric: Vec<Column> = Column::ALL.into_iter().filter(|c| is_numeric(*c)).collect();
    assert_eq!(numeric, [Column::Size]);
}

/// `.btn`, `.btn.primary` and `.btn:active`.
#[test]
fn buttons_press_in() {
    assert_eq!(button_surface(false, false), Surface::Button);
    assert_eq!(button_surface(false, true), Surface::ButtonDown);
    assert_eq!(button_surface(true, false), Surface::PrimaryButton);
    assert_eq!(button_surface(true, true), Surface::PrimaryButtonDown);
}

/// A click on a syntax example types it at the end of the search, after a
/// space ("add one of these"), or alone into an empty field.
#[test]
fn a_syntax_example_is_added_to_the_search() {
    assert_eq!(
        with_example("quarterly reprot", "ext:pdf"),
        "quarterly reprot ext:pdf"
    );
    assert_eq!(
        with_example("invoice  ", "dm:thisweek"),
        "invoice dm:thisweek"
    );
    assert_eq!(with_example("", "size:>=10mb"), "size:>=10mb");
    assert_eq!(with_example("   ", "\"tax return\""), "\"tax return\"");
}

/// The Path column shows the home folder as "~": highlights found in the
/// full folder move onto the shorter text (UTF-16 offsets).
#[test]
fn folder_highlights_follow_the_tilde() {
    let home = Some("/Users/user");
    // "/Users/user/Documents/Finance" shown as "~/Documents/Finance";
    // "Finance" at 22..29 moves to 12..19.
    assert_eq!(
        folder_highlights("/Users/user/Documents/Finance", home, &[22..29]),
        vec![12..19]
    );
    // A hit inside the replaced part highlights the "~".
    assert_eq!(
        folder_highlights("/Users/user/Documents", home, &[7..11, 12..15]),
        vec![0..1, 2..5]
    );
    // Folders outside home keep their ranges.
    assert_eq!(
        folder_highlights("/Volumes/Backup/Finance", home, &[16..23]),
        vec![16..23]
    );
    assert_eq!(folder_highlights("/Users/user", home, &[1..5]), vec![0..1]);
    // No home: unchanged.
    assert_eq!(
        folder_highlights("/Users/user/Docs", None, &[12..16]),
        vec![12..16]
    );
    // Non-ASCII home: the prefix is counted in UTF-16 units.
    assert_eq!(
        folder_highlights("/Users/zoë/Docs", Some("/Users/zoë"), &[11..15]),
        vec![2..6]
    );
    assert!(folder_highlights("/Users/user/Docs", home, &[]).is_empty());
}

/// A new page refreshes the rows the table holds views for (its prepared
/// rows, which take in the visible ones) that the page still has: rows past
/// its end lose their views, and rows it adds get new views when shown.
#[test]
fn a_new_page_refreshes_the_rows_with_views_that_it_still_has() {
    // Same rows (a re-sort): every prepared row.
    assert_eq!(rows_to_refresh(100..160, 110..150, 2_000_000), 100..160);
    // Fewer rows: the prepared rows the page still has.
    assert_eq!(rows_to_refresh(100..160, 110..150, 120), 100..120);
    // More rows than before: the rows with views, the new ones come later.
    assert_eq!(rows_to_refresh(0..12, 0..10, 2_000_000), 0..12);
    // The page ends before the prepared rows, or has none: nothing.
    assert!(rows_to_refresh(100..160, 110..150, 50).is_empty());
    assert!(rows_to_refresh(0..60, 0..40, 0).is_empty());
    assert!(rows_to_refresh(0..0, 0..0, 100).is_empty());
}

/// The visible rows are refreshed even outside the prepared ones (a table
/// not yet laid out reports none prepared), and an empty range adds none.
#[test]
fn the_visible_rows_are_refreshed_even_outside_the_prepared_ones() {
    assert_eq!(rows_to_refresh(0..0, 0..20, 100), 0..20);
    assert_eq!(rows_to_refresh(10..30, 25..40, 100), 10..40);
    assert_eq!(rows_to_refresh(50..50, 10..20, 100), 10..20);
    assert_eq!(rows_to_refresh(10..20, 70..70, 100), 10..20);
}

/// A page keeps the table's views when it changes the row count by at most
/// `MAX_KEPT_ROW_CHANGE` rows (a re-sort, a refresh, a keystroke that
/// narrows a search a little); a larger change reloads the table, which
/// costs the same for any count.
#[test]
fn a_page_keeps_the_views_unless_the_row_count_changes_a_lot() {
    assert_eq!(MAX_KEPT_ROW_CHANGE, 10_000);
    // A re-sort or a refresh with the same rows.
    assert!(keeps_row_views(2_392_304, 2_392_304));
    // Small changes either way, up to the limit.
    assert!(keeps_row_views(4_685, 4_662));
    assert!(keeps_row_views(374, 682));
    assert!(keeps_row_views(0, 15));
    assert!(keeps_row_views(20_000, 10_000));
    assert!(keeps_row_views(10_000, 20_000));
    // Past it: the first keystrokes of a search, clearing it, a first page.
    assert!(!keeps_row_views(20_001, 10_000));
    assert!(!keeps_row_views(10_000, 20_001));
    assert!(!keeps_row_views(2_392_304, 1_100_899));
    assert!(!keeps_row_views(4_662, 1_278_262));
    assert!(!keeps_row_views(0, 2_392_304));
}
