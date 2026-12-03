//! Tests for `fx_ui_macos::folder_rules`: the Exclude tab's folder lists
//! (left out, added back) and the settings file's escaping of paths.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use fx_ui_macos::folder_rules::{
    AddBack, add_back, add_left_out, display_path, escape, escape_path, folder_name, inside_text,
    is_inside, is_left_out_text, left_out_parent, not_inside_text, remove_left_out, unescape,
    unescape_bytes, unescape_path,
};

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

fn round(path: &Path) -> String {
    let text = escape_path(path, &[]);
    assert!(!text.contains('\n') && !text.contains('\r'), "{text}");
    assert_eq!(text.trim(), text, "the file's reader trims values");
    assert_eq!(unescape_path(&text), path, "{text}");
    text
}

#[test]
fn plain_paths_are_written_as_they_are() {
    assert_eq!(
        round(&p("/Volumes/Media/Archive")),
        "/Volumes/Media/Archive"
    );
    assert_eq!(
        round(&p("/Users/me/Virtual Machines")),
        "/Users/me/Virtual Machines"
    );
    assert_eq!(
        round(&p("/Users/me/Caf\u{e9} \u{65e5}\u{672c}")),
        "/Users/me/Caf\u{e9} \u{65e5}\u{672c}"
    );
}

#[test]
fn awkward_paths_round_trip() {
    for path in [
        "/a%b",
        "/a%41b",
        "/a=b",
        "/a|b",
        "/with\nnewline",
        "/with\rreturn\ttab",
        " /leading space",
        "/trailing space ",
        "/trailing\u{a0}",
        "/ends with percent%",
        "/#hash",
        "",
    ] {
        round(Path::new(path));
    }
    assert_eq!(escape_path(Path::new("/a%b"), &[]), "/a%25b");
    assert_eq!(escape_path(Path::new("/a\nb"), &[]), "/a%0Ab");
    assert_eq!(escape_path(Path::new(" /a"), &[]), "%20/a");
    assert_eq!(escape_path(Path::new("/a "), &[]), "/a%20");
}

#[test]
fn paths_that_are_not_utf8_round_trip() {
    let bytes = b"/Users/me/bad\xff\xfe name\x80".to_vec();
    let path = PathBuf::from(OsString::from_vec(bytes.clone()));
    let text = round(&path);
    assert!(text.contains("%FF%FE"), "{text}");
    assert_eq!(unescape_bytes(&text), bytes);
    let trailing = PathBuf::from(OsString::from_vec(b"/x \xff".to_vec()));
    round(&trailing);
}

#[test]
fn escape_takes_extra_characters_and_unescape_leaves_bad_escapes() {
    assert_eq!(escape("a|b", &['|']), "a%7Cb");
    assert_eq!(unescape("a%7Cb"), "a|b");
    assert_eq!(unescape("100%"), "100%");
    assert_eq!(unescape("%zz%4"), "%zz%4");
    assert_eq!(unescape("%e2%82%ac"), "\u{20ac}");
}

#[test]
fn a_folder_is_not_inside_itself_and_names_compare_by_component() {
    assert!(is_inside(Path::new("/a/b/c"), Path::new("/a/b")));
    assert!(!is_inside(Path::new("/a/b"), Path::new("/a/b")));
    assert!(!is_inside(Path::new("/a/bc"), Path::new("/a/b")));
    let left = [p("/a"), p("/a/b")];
    assert_eq!(
        left_out_parent(Path::new("/a/b/c"), &left),
        Some(Path::new("/a/b"))
    );
    assert_eq!(
        left_out_parent(Path::new("/a/x"), &left),
        Some(Path::new("/a"))
    );
    assert_eq!(left_out_parent(Path::new("/z"), &left), None);
}

#[test]
fn leaving_out_a_folder_twice_adds_it_once() {
    let mut out = vec![];
    assert!(add_left_out(&mut out, Path::new("/a")));
    assert!(!add_left_out(&mut out, Path::new("/a")));
    assert!(add_left_out(&mut out, Path::new("/b")));
    assert_eq!(out, [p("/a"), p("/b")]);
}

#[test]
fn adding_back_needs_a_left_out_folder_above() {
    let out = vec![p("/Volumes/Media/Archive")];
    let mut back = vec![];
    assert_eq!(
        add_back(&out, &mut back, Path::new("/Volumes/Media/Archive/2026")),
        AddBack::Added
    );
    assert_eq!(
        add_back(&out, &mut back, Path::new("/Volumes/Media/Archive/2026")),
        AddBack::AlreadyThere
    );
    assert_eq!(
        add_back(&out, &mut back, Path::new("/Users/me/Projects")),
        AddBack::NotInsideLeftOut
    );
    assert_eq!(
        add_back(&out, &mut back, Path::new("/Volumes/Media/Archive")),
        AddBack::IsLeftOut
    );
    assert_eq!(back, [p("/Volumes/Media/Archive/2026")]);
    let mut none = vec![];
    assert_eq!(
        add_back(&[], &mut none, Path::new("/Volumes/Media/Archive/2026")),
        AddBack::NotInsideLeftOut
    );
    assert!(none.is_empty());
}

#[test]
fn removing_a_left_out_folder_removes_the_folders_added_back_inside_it() {
    let mut out = vec![p("/a"), p("/b")];
    let mut back = vec![p("/a/x"), p("/b/y")];
    assert!(remove_left_out(&mut out, &mut back, Path::new("/a")));
    assert_eq!(out, [p("/b")]);
    assert_eq!(back, [p("/b/y")]);
    assert!(!remove_left_out(&mut out, &mut back, Path::new("/a")));
}

#[test]
fn a_folder_still_covered_by_another_left_out_folder_stays_added_back() {
    let mut out = vec![p("/a"), p("/a/b")];
    let mut back = vec![p("/a/b/c"), p("/a/x")];
    remove_left_out(&mut out, &mut back, Path::new("/a"));
    assert_eq!(out, [p("/a/b")]);
    assert_eq!(back, [p("/a/b/c")]);
}

#[test]
fn rows_name_and_place_a_folder() {
    assert_eq!(folder_name(Path::new("/Users/me/Library/Caches")), "Caches");
    assert_eq!(folder_name(Path::new("/")), "/");
    let home = Some(Path::new("/Users/me"));
    assert_eq!(
        display_path(Path::new("/Users/me/Library/Caches"), home),
        "~/Library/Caches"
    );
    assert_eq!(
        display_path(Path::new("/Volumes/Media/Archive"), home),
        "/Volumes/Media/Archive"
    );
    assert_eq!(
        display_path(Path::new("/Users/me/Library"), None),
        "/Users/me/Library"
    );
    let out = [p("/Volumes/Media/Archive")];
    assert_eq!(
        inside_text(Path::new("/Volumes/Media/Archive/2026"), &out),
        "inside Archive"
    );
    assert_eq!(inside_text(Path::new("/elsewhere"), &out), "");
}

#[test]
fn the_callouts_say_why_the_folder_was_not_added() {
    assert_eq!(
        not_inside_text(Path::new("/Users/me/Projects")),
        "Projects isn\u{2019}t inside a left-out folder, so it\u{2019}s already searched."
    );
    assert_eq!(
        is_left_out_text(Path::new("/Volumes/Media/Archive")),
        "Archive is left out itself. Remove it from the folders left out to search it again."
    );
}
