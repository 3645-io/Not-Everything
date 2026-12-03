//! Folder-rule name patterns (run 2.29): a simplified gitignore.
//!
//! Clean-room: written from docs/PLAN.md's plan for run 2.29 ("Include and
//! exclude folders": "Patterns, a simplified gitignore") and the crate's
//! own code only.
//!
//! # Syntax
//!
//! - A pattern without `/` (other than a trailing one) matches a name in
//!   every indexed folder: `node_modules` matches every file or folder of
//!   that name.
//! - A trailing `/` matches folders only: `build/` leaves out folders named
//!   `build`, not files.
//! - `*` matches any run of characters within a name and `?` exactly one;
//!   `**` as a whole folder name matches any number of folders (`src/**/gen`,
//!   `logs/**` for everything inside `logs`); anywhere else `**` is `*`.
//! - A pattern with `/` inside, such as `Library/Caches/`, matches that
//!   path in any folder: `/Users/me/Library/Caches` and `/Library/Caches`
//!   alike. In git it would be tied to the folder holding the `.gitignore`;
//!   a global list has no such folder, so it means "at any depth", as a
//!   leading `**/` would.
//! - A leading `/` ties a pattern to one place: `/Applications/Xcode.app`
//!   is that absolute path only.
//! - `\` makes the next character literal (`\*`, `\?`). Brackets are
//!   literal: macOS names often hold them (`file[1].txt`), and the plan
//!   names only `*`, `?` and `**`.
//! - Case is ignored, as in search. Spaces around a pattern are trimmed.
//! - There is no `!`: adding back is done with folders.
//!
//! Refused, with a [`PatternError`]: an empty pattern, a leading `!`, a
//! pattern that matches every item (`*`, `**/`, `/*`, `/`), an empty or
//! `.`/`..` folder name, a trailing lone `\`, and patterns longer than
//! [`MAX_PATTERN_LEN`] bytes.
//!
//! # Compiled form
//!
//! Literal names go in a hash set, so a profile's patterns cost one lookup
//! per entry, not a scan. Patterns of the form `*.ext` are suffix checks;
//! other name globs go in one regex set. A pattern with `/` is matched
//! against the entry's full path, but only after its last name matched
//! the entry's name, so most entries never reach its regex.

use std::collections::HashSet;
use std::fmt;
use std::hash::{BuildHasherDefault, Hasher};

use regex::{Regex, RegexBuilder, RegexSet, RegexSetBuilder};

/// The longest pattern accepted, in bytes.
pub const MAX_PATTERN_LEN: usize = 1024;

/// Where a pattern matches; part of [`PatternInfo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PatternScope {
    /// A name, in every indexed folder (`node_modules`, `*.pyc`, `build/`).
    Name,
    /// A path of names, inside any folder (`Library/Caches/`, `src/**/gen`).
    AnyFolder,
    /// One absolute path (a leading `/`: `/Applications/Xcode.app`).
    OnePlace,
}

/// What a valid pattern matches, from [`parse_pattern`]: what the Settings
/// window needs to say it in words.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PatternInfo {
    /// The pattern as it is stored: trimmed.
    pub pattern: String,
    /// Where it matches.
    pub scope: PatternScope,
    /// Matches folders only (a trailing `/`).
    pub folders_only: bool,
    /// Holds `*`, `?` or `**` (otherwise it is an exact name or path).
    pub wildcards: bool,
}

/// Why a pattern is refused by [`parse_pattern`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PatternError {
    /// Nothing but spaces.
    Empty,
    /// Starts with `!`, gitignore's "add back": not supported.
    Negation,
    /// Would leave out every item (`*`, `**`, `/*`, `/`).
    MatchesEverything,
    /// Two `/` in a row: an empty folder name.
    EmptyName,
    /// A `.` or `..` folder name.
    DotName,
    /// Ends with a `\` that escapes nothing.
    TrailingBackslash,
    /// Longer than [`MAX_PATTERN_LEN`] bytes.
    TooLong,
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PatternError::Empty => "the pattern is empty",
            PatternError::Negation => {
                "patterns can't start with \"!\": add the folder back under Folders instead"
            }
            PatternError::MatchesEverything => "the pattern would leave out every item",
            PatternError::EmptyName => "the pattern has two \"/\" in a row",
            PatternError::DotName => "\".\" and \"..\" can't be folder names in a pattern",
            PatternError::TrailingBackslash => "the pattern ends with a lone \"\\\"",
            PatternError::TooLong => "the pattern is too long",
        })
    }
}

impl std::error::Error for PatternError {}

/// One name of a pattern, split into its pieces.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Lit(char),
    Star,
    One,
}

/// One `/`-separated part of a pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    /// `**` on its own: any number of folders.
    Any,
    Name(Vec<Piece>),
}

/// A parsed pattern.
#[derive(Debug, Clone)]
struct Parsed {
    info: PatternInfo,
    parts: Vec<Part>,
}

/// Checks one pattern and says what it matches, for the Settings window's
/// Add field. See the [module documentation](self) for the syntax.
///
/// # Errors
///
/// A [`PatternError`] naming what is wrong.
pub fn parse_pattern(text: &str) -> Result<PatternInfo, PatternError> {
    parse(text).map(|p| p.info)
}

fn parse(text: &str) -> Result<Parsed, PatternError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(PatternError::Empty);
    }
    if trimmed.len() > MAX_PATTERN_LEN {
        return Err(PatternError::TooLong);
    }
    if trimmed.starts_with('!') {
        return Err(PatternError::Negation);
    }
    let mut body = trimmed;
    let anchored = body.starts_with('/');
    if anchored {
        body = &body[1..];
    }
    // A trailing `/` (not an escaped one) means folders only.
    let folders_only = body.ends_with('/') && !ends_escaped(&body[..body.len() - 1]);
    if folders_only {
        body = &body[..body.len() - 1];
    }
    if body.is_empty() {
        // `/` alone, or `//`.
        return Err(if anchored || folders_only {
            PatternError::MatchesEverything
        } else {
            PatternError::Empty
        });
    }
    let mut parts = Vec::new();
    let mut wildcards = false;
    for raw in split_unescaped(body) {
        if raw.is_empty() {
            return Err(PatternError::EmptyName);
        }
        if raw == "." || raw == ".." {
            return Err(PatternError::DotName);
        }
        if raw == "**" {
            wildcards = true;
            parts.push(Part::Any);
            continue;
        }
        let pieces = pieces(raw)?;
        wildcards |= pieces.iter().any(|p| !matches!(p, Piece::Lit(_)));
        parts.push(Part::Name(pieces));
    }
    let everything = parts.iter().all(|p| match p {
        Part::Any => true,
        Part::Name(pieces) => pieces.iter().all(|p| *p == Piece::Star),
    });
    if everything {
        return Err(PatternError::MatchesEverything);
    }
    let scope = if anchored {
        PatternScope::OnePlace
    } else if parts.len() > 1 {
        PatternScope::AnyFolder
    } else {
        PatternScope::Name
    };
    if scope == PatternScope::Name {
        // `**` alone was refused above, so a lone part is a name; a `**`
        // inside a name is `*`.
        debug_assert!(matches!(parts[0], Part::Name(_)));
    }
    Ok(Parsed {
        info: PatternInfo {
            pattern: trimmed.to_string(),
            scope,
            folders_only,
            wildcards,
        },
        parts,
    })
}

/// Whether `s` ends with an odd number of backslashes (so the character
/// after it is escaped).
fn ends_escaped(s: &str) -> bool {
    s.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

/// Splits on every `/` that is not escaped.
fn split_unescaped(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '/' {
            out.push(&s[start..i]);
            start = i + 1;
        }
    }
    out.push(&s[start..]);
    out
}

/// The pieces of one name: literal characters, `*` (runs of stars count
/// as one) and `?`.
fn pieces(name: &str) -> Result<Vec<Piece>, PatternError> {
    let mut out = Vec::new();
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(next) => out.push(Piece::Lit(next)),
                None => return Err(PatternError::TrailingBackslash),
            },
            '*' => {
                if out.last() != Some(&Piece::Star) {
                    out.push(Piece::Star);
                }
            }
            '?' => out.push(Piece::One),
            c => out.push(Piece::Lit(c)),
        }
    }
    Ok(out)
}

/// The literal text of a name without wildcards, or `None`.
fn literal(pieces: &[Piece]) -> Option<String> {
    pieces
        .iter()
        .map(|p| match p {
            Piece::Lit(c) => Some(*c),
            _ => None,
        })
        .collect()
}

/// A name's regex body (no anchors).
fn name_regex(pieces: &[Piece]) -> String {
    let mut out = String::new();
    let mut buf = [0u8; 4];
    for p in pieces {
        match p {
            Piece::Lit(c) => out.push_str(&regex::escape(c.encode_utf8(&mut buf))),
            Piece::Star => out.push_str("[^/]*"),
            Piece::One => out.push_str("[^/]"),
        }
    }
    out
}

/// The regex a path pattern's parts make, matched against a full path.
fn path_regex(parts: &[Part], anchored: bool) -> String {
    let mut out = String::from(if anchored { "^/" } else { "(?:^|/)" });
    let last = parts.len() - 1;
    // Whether the next name needs a `/` before it.
    let mut need_sep = false;
    for (i, part) in parts.iter().enumerate() {
        match part {
            Part::Any if i == last => {
                // Everything inside the folder before it, not the folder.
                out.push_str(if need_sep { "/.+" } else { ".+" });
            }
            Part::Any => {
                if need_sep {
                    out.push('/');
                }
                out.push_str("(?:.*/)?");
                need_sep = false;
            }
            Part::Name(pieces) => {
                if need_sep {
                    out.push('/');
                }
                out.push_str(&name_regex(pieces));
                need_sep = true;
            }
        }
    }
    out.push('$');
    out
}

/// FNV-1a (public domain, Fowler/Noll/Vo) over the bytes a `str` hashes:
/// faster than the default hasher on the short names patterns look up.
#[derive(Default)]
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.0
        };
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        self.0 = h;
    }
}

type NameSet = HashSet<Box<str>, BuildHasherDefault<Fnv>>;

/// How a path pattern's last name is matched before its full regex runs.
#[derive(Debug)]
enum LastName {
    /// A literal name, folded when matching ignores case.
    Lit(Box<str>),
    /// A name glob.
    Glob(Regex),
    /// The pattern ends in `**`: every name.
    Any,
}

/// One compiled path pattern.
#[derive(Debug)]
struct PathPattern {
    last: LastName,
    full: Regex,
    folders_only: bool,
}

/// The compiled patterns of one rule set. Cheap to query, `Send + Sync`.
#[derive(Debug, Default)]
pub(crate) struct PatternSet {
    case_sensitive: bool,
    /// Literal names, files and folders.
    names: NameSet,
    /// Literal names, folders only.
    dir_names: NameSet,
    /// Bit `n` is set when a literal name of `n` bytes exists (`n` below
    /// 63; bit 63 for any longer one): most names are rejected without
    /// hashing.
    name_lens: u64,
    /// `*suffix` patterns with an ASCII suffix, folded, and whether they
    /// match folders only.
    suffixes: Vec<(Box<str>, bool)>,
    /// Other name globs, files and folders.
    globs: Option<RegexSet>,
    /// Other name globs, folders only.
    dir_globs: Option<RegexSet>,
    /// Patterns with a `/`.
    paths: Vec<PathPattern>,
}

impl PatternSet {
    /// Compiles `patterns`. Errors name the first invalid pattern.
    pub(crate) fn new(
        patterns: &[String],
        case_sensitive: bool,
    ) -> Result<PatternSet, (String, PatternError)> {
        let mut set = PatternSet {
            case_sensitive,
            ..PatternSet::default()
        };
        let mut globs = Vec::new();
        let mut dir_globs = Vec::new();
        for text in patterns {
            let parsed = parse(text).map_err(|e| (text.clone(), e))?;
            let info = &parsed.info;
            match (info.scope, parsed.parts.as_slice()) {
                (PatternScope::Name, [Part::Name(pieces)]) => {
                    set.add_name(pieces, info.folders_only, &mut globs, &mut dir_globs);
                }
                (_, parts) => {
                    let anchored = info.scope == PatternScope::OnePlace;
                    let full = build_regex(&path_regex(parts, anchored), case_sensitive)
                        .map_err(|_| (text.clone(), PatternError::TooLong))?;
                    let last = match parts.last() {
                        Some(Part::Name(pieces)) => match literal(pieces) {
                            Some(lit) => LastName::Lit(set.fold(&lit).into()),
                            None => LastName::Glob(
                                build_regex(&format!("^{}$", name_regex(pieces)), case_sensitive)
                                    .map_err(|_| (text.clone(), PatternError::TooLong))?,
                            ),
                        },
                        _ => LastName::Any,
                    };
                    set.paths.push(PathPattern {
                        last,
                        full,
                        folders_only: info.folders_only,
                    });
                }
            }
        }
        set.globs = build_set(&globs, case_sensitive).map_err(|e| (String::new(), e))?;
        set.dir_globs = build_set(&dir_globs, case_sensitive).map_err(|e| (String::new(), e))?;
        Ok(set)
    }

    fn add_name(
        &mut self,
        pieces: &[Piece],
        folders_only: bool,
        globs: &mut Vec<String>,
        dir_globs: &mut Vec<String>,
    ) {
        if let Some(lit) = literal(pieces) {
            let folded = self.fold(&lit);
            self.name_lens |= len_bit(folded.len());
            if folders_only {
                self.dir_names.insert(folded.into());
            } else {
                self.names.insert(folded.into());
            }
            return;
        }
        // `*.ext`: a suffix check, when the suffix is ASCII (so folding
        // keeps its length and a byte comparison is exact).
        if let [Piece::Star, rest @ ..] = pieces {
            if let Some(suffix) = literal(rest).filter(|s| s.is_ascii() && !s.is_empty()) {
                self.suffixes
                    .push((self.fold(&suffix).into(), folders_only));
                return;
            }
        }
        let re = format!("^{}$", name_regex(pieces));
        if folders_only {
            dir_globs.push(re);
        } else {
            globs.push(re);
        }
    }

    fn fold(&self, s: &str) -> String {
        if self.case_sensitive {
            s.to_string()
        } else {
            s.to_lowercase()
        }
    }

    /// Whether there is nothing to match.
    pub(crate) fn is_empty(&self) -> bool {
        self.names.is_empty()
            && self.dir_names.is_empty()
            && self.suffixes.is_empty()
            && self.globs.is_none()
            && self.dir_globs.is_none()
            && self.paths.is_empty()
    }

    /// Whether a pattern matches the entry `name` at `path` (its full
    /// path, `name` included). `path` is only read when a path pattern's
    /// last name matches `name`.
    pub(crate) fn matches(&self, path: &str, name: &str, is_dir: bool) -> bool {
        self.matches_lazy(name, is_dir, &mut || std::borrow::Cow::Borrowed(path))
    }

    /// [`matches`](Self::matches) with the full path given by `path`,
    /// called at most once and only when a path pattern's last name
    /// matches `name`.
    pub(crate) fn matches_lazy<'p>(
        &self,
        name: &str,
        is_dir: bool,
        path: &mut dyn FnMut() -> std::borrow::Cow<'p, str>,
    ) -> bool {
        if self.matches_name(name, is_dir) {
            return true;
        }
        if self.paths.is_empty() {
            return false;
        }
        let mut full: Option<std::borrow::Cow<'p, str>> = None;
        let mut folded: Option<String> = None;
        for p in &self.paths {
            if p.folders_only && !is_dir {
                continue;
            }
            let last = match &p.last {
                LastName::Any => true,
                LastName::Glob(re) => re.is_match(name),
                LastName::Lit(lit) => {
                    let f = folded.get_or_insert_with(|| self.fold(name));
                    **lit == **f
                }
            };
            if last && p.full.is_match(full.get_or_insert_with(&mut *path)) {
                return true;
            }
        }
        false
    }

    /// The name patterns only (no `/`).
    fn matches_name(&self, name: &str, is_dir: bool) -> bool {
        let has_names = !self.names.is_empty() || (is_dir && !self.dir_names.is_empty());
        if has_names {
            let ascii = name.is_ascii();
            // Folding an ASCII name keeps its length: most names are
            // rejected by their length alone.
            if !ascii || self.name_lens & len_bit(name.len()) != 0 {
                let hit = if ascii && !self.case_sensitive {
                    let mut buf = [0u8; 64];
                    if name.len() <= buf.len() {
                        let b = &mut buf[..name.len()];
                        b.copy_from_slice(name.as_bytes());
                        b.make_ascii_lowercase();
                        // ASCII stays valid UTF-8 when lowercased.
                        let key = std::str::from_utf8(b).unwrap_or(name);
                        self.lookup(key, is_dir)
                    } else {
                        self.lookup(&name.to_ascii_lowercase(), is_dir)
                    }
                } else {
                    self.lookup(&self.fold(name), is_dir)
                };
                if hit {
                    return true;
                }
            }
        }
        for (suffix, folders_only) in &self.suffixes {
            if (*folders_only && !is_dir) || name.len() < suffix.len() {
                continue;
            }
            let tail = &name.as_bytes()[name.len() - suffix.len()..];
            let hit = if self.case_sensitive {
                tail == suffix.as_bytes()
            } else {
                tail.eq_ignore_ascii_case(suffix.as_bytes())
            };
            if hit {
                return true;
            }
        }
        if let Some(set) = &self.globs {
            if set.is_match(name) {
                return true;
            }
        }
        if is_dir {
            if let Some(set) = &self.dir_globs {
                if set.is_match(name) {
                    return true;
                }
            }
        }
        false
    }

    fn lookup(&self, key: &str, is_dir: bool) -> bool {
        self.names.contains(key) || (is_dir && self.dir_names.contains(key))
    }
}

/// The bit of `name_lens` for a name of `len` bytes.
fn len_bit(len: usize) -> u64 {
    1u64 << len.min(63)
}

fn build_regex(re: &str, case_sensitive: bool) -> Result<Regex, regex::Error> {
    RegexBuilder::new(re)
        .case_insensitive(!case_sensitive)
        .dot_matches_new_line(true)
        .build()
}

fn build_set(res: &[String], case_sensitive: bool) -> Result<Option<RegexSet>, PatternError> {
    if res.is_empty() {
        return Ok(None);
    }
    RegexSetBuilder::new(res)
        .case_insensitive(!case_sensitive)
        .dot_matches_new_line(true)
        .build()
        .map(Some)
        .map_err(|_| PatternError::TooLong)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(text: &str) -> (Vec<Part>, bool) {
        let p = parse(text).unwrap();
        (p.parts, p.info.scope == PatternScope::OnePlace)
    }

    #[test]
    fn path_patterns_translate_to_anchored_regexes() {
        let re = |t: &str| {
            let (p, a) = parts(t);
            path_regex(&p, a)
        };
        assert_eq!(re("Library/Caches"), "(?:^|/)Library/Caches$");
        assert_eq!(re("/Applications/X.app"), r"^/Applications/X\.app$");
        assert_eq!(re("src/**/gen"), "(?:^|/)src/(?:.*/)?gen$");
        assert_eq!(re("**/Caches"), "(?:^|/)(?:.*/)?Caches$");
        assert_eq!(re("logs/**"), "(?:^|/)logs/.+$");
        assert_eq!(re("/Users/*/Library"), "^/Users/[^/]*/Library$");
    }

    #[test]
    fn stars_in_a_row_are_one_star() {
        let p = parse("a**z").unwrap();
        assert_eq!(p.info.scope, PatternScope::Name);
        assert_eq!(
            p.parts,
            vec![Part::Name(vec![
                Piece::Lit('a'),
                Piece::Star,
                Piece::Lit('z')
            ])]
        );
    }

    #[test]
    fn an_escaped_trailing_slash_is_a_name() {
        let p = parse(r"odd\/").unwrap();
        assert!(!p.info.folders_only);
    }
}
