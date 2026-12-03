//! What an exclude pattern matches, in words: the line the Exclude tab's
//! Names list shows beside each pattern, and the line under the Add field
//! while a pattern is typed (the Settings boards' `meaning()`).
//!
//! The pattern syntax is Not-Everything's simplified gitignore, matched by
//! the engine's own pattern code, not here; this module only describes a
//! pattern:
//!
//! - a bare name (`node_modules`) matches a file or folder of that name in
//!   any folder;
//! - a trailing `/` (`build/`) matches folders only;
//! - `*` matches any characters within a name and `?` one character
//!   (`*.log`);
//! - `**` matches any number of folders (`logs/**/*.gz`);
//! - a `/` inside a pattern (`Library/Caches/`) matches that path in any
//!   folder (a global list has no folder to tie it to, as a `.gitignore`
//!   does);
//! - a leading `/` ties a pattern to one place (`/Volumes/Media/Temp/`);
//! - there is no `!`; case is ignored when matching.
//!
//! Whether a pattern can be added is the engine's call
//! ([`fx_fs::parse_pattern`]), so the tab never takes a pattern the engine
//! would drop; [`refusal`] says why one is refused, in one line.

#![forbid(unsafe_code)]

use fx_fs::{PatternError, parse_pattern};

/// The line shown under the Add field for a pattern that is already in the
/// list.
pub const ALREADY_IN_LIST: &str = "Already in the list.";

/// The line shown under the Add field for a pattern with a tab or a line
/// break in it (a pasted one): the settings file keeps one pattern a line.
pub const TABS_AND_LINE_BREAKS: &str = "Patterns can\u{2019}t have tabs or line breaks.";

/// The line shown under the Add field for a pattern the engine refuses.
pub fn refusal_text(error: PatternError) -> &'static str {
    match error {
        PatternError::Empty => "Type a name or a pattern.",
        PatternError::Negation => "Patterns can\u{2019}t start with \u{201c}!\u{201d}.",
        PatternError::MatchesEverything => "This pattern would leave out every item.",
        PatternError::EmptyName => "Patterns can\u{2019}t have two \u{201c}/\u{201d} in a row.",
        PatternError::DotName => {
            "\u{201c}.\u{201d} and \u{201c}..\u{201d} can\u{2019}t be names in a pattern."
        }
        PatternError::TrailingBackslash => {
            "Patterns can\u{2019}t end with a lone \u{201c}\\\u{201d}."
        }
        PatternError::TooLong => "This pattern is too long.",
    }
}

/// Why `pattern` can't be added, as the line under the Add field: the
/// engine's refusal ([`refusal_text`]) or [`TABS_AND_LINE_BREAKS`]; `None`
/// for a pattern the engine takes.
pub fn refusal(pattern: &str) -> Option<&'static str> {
    if let Err(error) = parse_pattern(pattern) {
        return Some(refusal_text(error));
    }
    pattern
        .trim()
        .chars()
        .any(char::is_control)
        .then_some(TABS_AND_LINE_BREAKS)
}

/// Whether `pattern` can be added: the engine takes it
/// ([`fx_fs::parse_pattern`]) and it is on one line.
pub fn is_valid(pattern: &str) -> bool {
    refusal(pattern).is_none()
}

/// What `pattern` matches, in words, without a full stop: "Folders named
/// node_modules, anywhere". `pattern` is used as given (the caller trims).
pub fn meaning(pattern: &str) -> String {
    let anchored = pattern.starts_with('/');
    let folders = pattern.chars().count() > 1 && pattern.ends_with('/');
    let core = pattern.trim_start_matches('/').trim_end_matches('/');
    let what = if folders {
        "Folders"
    } else {
        "Files and folders"
    };
    if core.is_empty() {
        return "Matches nothing".to_owned();
    }
    if anchored {
        return if folders {
            "This folder only"
        } else {
            "This path only"
        }
        .to_owned();
    }
    if core.contains("**") {
        return "Paths like this, at any depth".to_owned();
    }
    if core.contains('/') {
        return format!("Paths ending in {core}, anywhere");
    }
    if let Some(extension) = core.strip_prefix("*.") {
        if !extension.is_empty() && !extension.contains(['*', '?', '/']) {
            return format!("Names ending in .{extension}, anywhere");
        }
    }
    if core.contains(['*', '?']) {
        return format!("{what} with names like {core}, anywhere");
    }
    format!("{what} named {core}, anywhere")
}

/// The line under the Add field for the typed `draft`: what it would match,
/// with a full stop; why it can't be added ([`refusal`]); or
/// [`ALREADY_IN_LIST`] when `existing` has it. `None` while nothing is
/// typed.
pub fn draft_meaning(draft: &str, existing: &[String]) -> Option<String> {
    let draft = draft.trim();
    if draft.is_empty() {
        return None;
    }
    if let Some(line) = refusal(draft) {
        return Some(line.to_owned());
    }
    if existing.iter().any(|p| p == draft) {
        return Some(ALREADY_IN_LIST.to_owned());
    }
    Some(format!("{}.", meaning(draft)))
}

/// Whether the Add button works for `draft`: a valid pattern not in the
/// list yet.
pub fn can_add(draft: &str, existing: &[String]) -> bool {
    let draft = draft.trim();
    is_valid(draft) && !existing.iter().any(|p| p == draft)
}

/// The accessibility label of a pattern's remove button.
pub fn remove_label(pattern: &str) -> String {
    format!("Remove {pattern}")
}
