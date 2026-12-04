//! Tests for `fx_ui_macos::pattern_text` and `fx_ui_macos::profiles`: what a
//! pattern matches in words (the Settings boards' `meaning()`), the line
//! under the Add field, and the seven profiles.

use fx_fs::{MAX_PATTERN_LEN, PatternError, parse_pattern};
use fx_ui_macos::pattern_text::{
    ALREADY_IN_LIST, TABS_AND_LINE_BREAKS, can_add, draft_meaning, is_valid, meaning, refusal,
    refusal_text, remove_label,
};
use fx_ui_macos::profiles::PROFILES;

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn meanings_are_the_boards_words() {
    let cases = [
        ("node_modules/", "Folders named node_modules, anywhere"),
        (".git/", "Folders named .git, anywhere"),
        ("@eaDir/", "Folders named @eaDir, anywhere"),
        ("#recycle/", "Folders named #recycle, anywhere"),
        ("@Recycle/", "Folders named @Recycle, anywhere"),
        (".snapshot/", "Folders named .snapshot, anywhere"),
        ("*.tmp", "Names ending in .tmp, anywhere"),
        ("*.log", "Names ending in .log, anywhere"),
        ("build/", "Folders named build, anywhere"),
        (
            "node_modules",
            "Files and folders named node_modules, anywhere",
        ),
        ("*.t*", "Files and folders with names like *.t*, anywhere"),
        ("tmp?/", "Folders with names like tmp?, anywhere"),
        (
            "Library/Caches/",
            "Paths ending in Library/Caches, anywhere",
        ),
        ("logs/**/*.gz", "Paths like this, at any depth"),
        ("/Volumes/Media/Temp/", "This folder only"),
        ("/Volumes/Media/notes.txt", "This path only"),
        ("/", "Matches nothing"),
        ("//", "Matches nothing"),
    ];
    for (pattern, words) in cases {
        assert_eq!(meaning(pattern), words, "{pattern}");
    }
}

#[test]
fn the_line_under_the_field_has_a_full_stop_or_says_it_is_a_duplicate() {
    let existing = list(&["node_modules/", "*.tmp"]);
    assert_eq!(draft_meaning("", &existing), None);
    assert_eq!(draft_meaning("   ", &existing), None);
    assert_eq!(
        draft_meaning("build/", &existing).as_deref(),
        Some("Folders named build, anywhere.")
    );
    assert_eq!(
        draft_meaning("  build/ ", &existing).as_deref(),
        Some("Folders named build, anywhere.")
    );
    assert_eq!(
        draft_meaning("*.tmp", &existing).as_deref(),
        Some(ALREADY_IN_LIST)
    );
    assert_eq!(ALREADY_IN_LIST, "Already in the list.");
}

#[test]
fn add_works_for_a_new_valid_pattern_only() {
    let existing = list(&["*.tmp"]);
    assert!(can_add("build/", &existing));
    assert!(can_add(" build/ ", &existing));
    assert!(!can_add("", &existing));
    assert!(!can_add("   ", &existing));
    assert!(!can_add("*.tmp", &existing));
    assert!(!can_add("!keep", &existing));
    assert!(!can_add("/", &existing));
}

#[test]
fn validity() {
    for ok in ["a", "a/", "/a", "*.log", "a b", "#recycle/", "@eaDir/"] {
        assert!(is_valid(ok), "{ok}");
    }
    for bad in [
        "", " ", "!a", "/", "///", "a\nb", "a\tb", "*", "**", "/*", "a//b", "..", "a/./b", "a\\",
    ] {
        assert!(!is_valid(bad), "{bad:?}");
    }
}

/// Every pattern the tab can add is one the engine takes, and the other way
/// round (less tabs and line breaks, which the tab refuses as well).
#[test]
fn the_tab_refuses_what_the_engine_refuses() {
    let long = "x".repeat(MAX_PATTERN_LEN + 1);
    let longest = "x".repeat(MAX_PATTERN_LEN);
    for p in [
        "a",
        "a/",
        "/a",
        "*.log",
        "a b",
        "#recycle/",
        "@eaDir/",
        "logs/**/*.gz",
        "a\\*",
        "a\\/",
        "",
        " ",
        "!a",
        "/",
        "//",
        "///",
        "*",
        "**",
        "/*",
        "*/",
        "**/*",
        "a//b",
        ".",
        "..",
        "a/./b",
        "a/../b",
        "a\\",
        &long,
        &longest,
        " a ",
    ] {
        assert_eq!(is_valid(p), parse_pattern(p).is_ok(), "{p:?}");
        assert_eq!(
            refusal(p),
            parse_pattern(p).err().map(refusal_text),
            "{p:?}"
        );
    }
    assert_eq!(refusal("a\tb"), Some(TABS_AND_LINE_BREAKS));
    assert_eq!(refusal("a\nb"), Some(TABS_AND_LINE_BREAKS));
}

#[test]
fn each_refusal_is_one_plain_line() {
    let lines = [
        (PatternError::Empty, "Type a name or a pattern."),
        (
            PatternError::Negation,
            "Patterns can\u{2019}t start with \u{201c}!\u{201d}.",
        ),
        (
            PatternError::MatchesEverything,
            "This pattern would leave out every item.",
        ),
        (
            PatternError::EmptyName,
            "Patterns can\u{2019}t have two \u{201c}/\u{201d} in a row.",
        ),
        (
            PatternError::DotName,
            "\u{201c}.\u{201d} and \u{201c}..\u{201d} can\u{2019}t be names in a pattern.",
        ),
        (
            PatternError::TrailingBackslash,
            "Patterns can\u{2019}t end with a lone \u{201c}\\\u{201d}.",
        ),
        (PatternError::TooLong, "This pattern is too long."),
    ];
    for (error, line) in lines {
        assert_eq!(refusal_text(error), line, "{error:?}");
    }
    assert_eq!(
        TABS_AND_LINE_BREAKS,
        "Patterns can\u{2019}t have tabs or line breaks."
    );
    for line in lines
        .iter()
        .map(|(_, l)| *l)
        .chain([TABS_AND_LINE_BREAKS, ALREADY_IN_LIST])
    {
        assert!(line.ends_with('.'), "{line}");
        assert!(!line.contains(['\n', '\'']), "{line}");
        assert!(line.chars().count() <= 60, "{line}");
    }
}

/// A refused pattern shows why where a duplicate shows "Already in the
/// list.", and Add stays off.
#[test]
fn a_refused_pattern_shows_why_and_cannot_be_added() {
    let existing = list(&["*.tmp"]);
    let long = "x".repeat(MAX_PATTERN_LEN + 1);
    let cases = [
        ("!keep", PatternError::Negation),
        ("  !keep ", PatternError::Negation),
        ("*", PatternError::MatchesEverything),
        ("/", PatternError::MatchesEverything),
        ("**/*", PatternError::MatchesEverything),
        ("a//b", PatternError::EmptyName),
        ("a/../b", PatternError::DotName),
        ("a\\", PatternError::TrailingBackslash),
        (long.as_str(), PatternError::TooLong),
    ];
    for (draft, error) in cases {
        assert_eq!(
            draft_meaning(draft, &existing).as_deref(),
            Some(refusal_text(error)),
            "{draft}"
        );
        assert!(!can_add(draft, &existing), "{draft}");
    }
    assert_eq!(
        draft_meaning("a\tb", &existing).as_deref(),
        Some(TABS_AND_LINE_BREAKS)
    );
    assert!(!can_add("a\tb", &existing));
    assert_eq!(refusal("build/"), None);
    assert_eq!(refusal("*.tmp"), None);
}

#[test]
fn the_remove_button_is_named_for_its_pattern() {
    assert_eq!(remove_label("*.tmp"), "Remove *.tmp");
}

#[test]
fn there_are_seven_profiles_in_the_boards_order() {
    let names: Vec<_> = PROFILES.iter().map(|p| p.name).collect();
    assert_eq!(
        names,
        [
            "JavaScript",
            "Python",
            "Rust",
            "Xcode",
            "Version control",
            "NAS",
            "Caches"
        ]
    );
}

#[test]
fn the_profiles_are_the_boards_lists_and_hints() {
    let hints: Vec<_> = PROFILES.iter().map(|p| p.hint()).collect();
    assert_eq!(
        hints,
        [
            "node_modules, .next, .turbo, .parcel-cache",
            "__pycache__, .venv, .pytest_cache, .mypy_cache",
            "target",
            "DerivedData, xcuserdata, .build",
            ".git, .svn, .hg",
            "@eaDir, #recycle, @Recycle, .snapshot",
            "Caches, .cache",
        ]
    );
    assert_eq!(
        PROFILES[5].patterns,
        ["@eaDir/", "#recycle/", "@Recycle/", ".snapshot/"]
    );
}

#[test]
fn every_profile_pattern_is_valid_and_a_folder_pattern() {
    for profile in PROFILES {
        for pattern in profile.patterns {
            assert!(is_valid(pattern), "{} {pattern}", profile.name);
            assert!(pattern.ends_with('/'), "{} {pattern}", profile.name);
            assert!(meaning(pattern).starts_with("Folders named"), "{pattern}");
        }
    }
}

#[test]
fn a_profile_adds_what_is_missing_and_shows_a_check_when_all_are_there() {
    let nas = PROFILES[5];
    let start = list(&["node_modules/", ".git/", "@eaDir/", "#recycle/", "*.tmp"]);
    assert!(!nas.is_added(&start));
    let next = nas.added_to(&start);
    assert_eq!(
        next,
        list(&[
            "node_modules/",
            ".git/",
            "@eaDir/",
            "#recycle/",
            "*.tmp",
            "@Recycle/",
            ".snapshot/"
        ])
    );
    assert!(nas.is_added(&next));
    assert_eq!(nas.added_to(&next), next);
    assert!(!PROFILES[0].is_added(&[]));
}
