//! Platform-agnostic exclusion engine.
//!
//! An [`ExclusionConfig`] lists what to leave out of the index; it is
//! compiled once into [`Exclusions`], which a walker asks about every entry
//! with [`Exclusions::check`] *before* descending into a directory.
//!
//! Clean-room: written from docs/PLAN.md (the "Exclusions (hidden, system,
//! folders, wildcards, regex) and include-only folders" feature row) and
//! voidtools' public Indexes support page only.
//!
//! # Rules
//!
//! An entry is excluded when any of these holds:
//!
//! - it is hidden and [`ExclusionConfig::exclude_hidden`] is set;
//! - it is a system entry and [`ExclusionConfig::exclude_system`] is set;
//! - its path equals, or lies under, one of
//!   [`ExclusionConfig::excluded_folders`];
//! - one of [`ExclusionConfig::wildcard_patterns`] matches it;
//! - one of [`ExclusionConfig::regex_patterns`] matches its name.
//!
//! When [`ExclusionConfig::include_only`] is not empty, only entries equal to
//! or under one of its roots are indexed. Directories that are ancestors of a
//! root are traversed (so the walker can reach the root) but not emitted:
//! [`Verdict::TraverseOnly`]. Everything else is skipped. Exclusions always
//! win over traverse-only, and they also apply inside include-only roots.
//!
//! An excluded directory gives [`Verdict::SkipSubtree`]; an excluded file
//! gives [`Verdict::SkipEntry`].
//!
//! # Folder rules (run 2.29)
//!
//! [`ExclusionConfig::added_back`] lists folders inside excluded folders
//! that are indexed again, and [`ExclusionConfig::patterns`] holds the
//! user's name patterns (a simplified gitignore, see
//! [`parse_pattern`](crate::parse_pattern)); the app builds both, with the
//! excluded folders, from a [`FolderRules`](crate::FolderRules). The
//! deepest folder rule wins ([`Exclusions::folder_state`]): an entry
//! inside an excluded folder is included again when an added-back folder
//! at least as deep holds it. The folders on the path down to an
//! added-back folder are emitted and descended into
//! ([`FolderState::PathOnly`]) so the walker can reach it, reading only
//! them; their other contents stay out. An excluded folder and an
//! added-back folder at the same path: the exclusion wins. Patterns win
//! over added-back folders.
//!
//! A walker asks [`Exclusions::check`] (or [`Exclusions::decide`], which
//! also says whether a pattern was the reason) before descending. A change
//! source reports one path out of walk order, whose folders above may be
//! excluded too: [`Exclusions::path_verdict`] checks the patterns on every
//! folder of the path below the index root.
//!
//! # Path matching
//!
//! Excluded folders and include-only roots match by path component, so
//! `/a/b` covers `/a/b` and `/a/b/c` but not `/a/bc`. Because they compare
//! prefixes, they also give the right answer for a single path checked
//! out of walk order (for example a path reported by a change source).
//! Config paths should be absolute and free of `..`; `.` components and
//! trailing or repeated separators are ignored.
//!
//! Wildcard and regex patterns test the entry itself only, not its
//! ancestors: a walker never descends into an excluded directory, so its
//! descendants are pruned with it.
//!
//! # Wildcards
//!
//! A wildcard pattern must match the whole name: `*` matches any run of
//! characters and `?` exactly one; every other character is literal. A
//! pattern containing `/` is matched against the full path instead of the
//! name. In such a pattern `*` and `?` do not cross `/`, while `**` does:
//! `**/node_modules` matches a `node_modules` entry at any depth,
//! `/data/**/cache` matches `/data/cache` and `/data/x/y/cache`, and
//! `/scratch/**` matches everything under `/scratch`.
//!
//! # Regex
//!
//! Regex patterns use the Rust `regex` dialect (no look-around or
//! back-references) and search the entry name, unanchored: use `^` and `$`
//! to anchor.
//!
//! # Case
//!
//! Matching is case-insensitive by default because APFS volumes are
//! case-insensitive by default; set [`ExclusionConfig::case_sensitive`] for
//! case-sensitive volumes.
//!
//! Matching folds case but does not normalise Unicode. APFS is
//! normalisation-insensitive but preserves the spelling a name was created
//! with, so the same name can be stored, or typed into a rule, as NFC
//! (`Café` with a precomposed `é`, U+00E9) or NFD (`e` followed by the
//! combining acute accent U+0301). Those two spellings don't match each
//! other in [`excluded_folders`](ExclusionConfig::excluded_folders),
//! [`include_only`](ExclusionConfig::include_only),
//! [wildcard](ExclusionConfig::wildcard_patterns) or
//! [regex](ExclusionConfig::regex_patterns) rules: a rule only matches
//! names spelled in the same normalisation form as the rule.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use std::sync::Arc;

use regex::{RegexBuilder, RegexSet, RegexSetBuilder};

use crate::pattern::{PatternError, PatternSet};

/// What to leave out of the index. [`Default`] excludes nothing.
///
/// Matching folds case (unless [`case_sensitive`](Self::case_sensitive) is
/// set) but does not normalise Unicode. APFS is normalisation-insensitive,
/// so the NFC and NFD spellings of the same name (e.g. `Café` with a
/// precomposed `é` versus `e` plus a combining accent) are the same file on
/// disk, yet they won't match each other in `excluded_folders`,
/// `include_only`, wildcard or regex rules. See the module documentation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExclusionConfig {
    /// Skip entries flagged hidden (and, for directories, their subtrees).
    pub exclude_hidden: bool,
    /// Skip entries flagged as system entries (and their subtrees).
    pub exclude_system: bool,
    /// Folders whose whole subtree, the folder included, is skipped.
    pub excluded_folders: Vec<PathBuf>,
    /// When not empty, only these folders and their contents are indexed.
    /// Empty means everything.
    pub include_only: Vec<PathBuf>,
    /// Wildcard patterns (`*`, `?`, and `**` in patterns containing `/`).
    /// See the module documentation.
    pub wildcard_patterns: Vec<String>,
    /// Regex patterns searched in the entry name.
    pub regex_patterns: Vec<String>,
    /// Folders inside [`excluded_folders`](Self::excluded_folders) that are
    /// indexed again (run 2.29). The deepest folder rule wins; see the
    /// module documentation.
    pub added_back: Vec<PathBuf>,
    /// Folder-rule name patterns (run 2.29), a simplified gitignore: see
    /// [`parse_pattern`](crate::parse_pattern).
    pub patterns: Vec<String>,
    /// Match names and paths case-sensitively. Off by default, as APFS is
    /// case-insensitive by default.
    ///
    /// Case-insensitive matching folds case only; it does not normalise
    /// Unicode, so NFC and NFD spellings of the same name (e.g. `Café`)
    /// still don't match each other, although APFS treats them as the same
    /// name.
    pub case_sensitive: bool,
}

/// The answer for one entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// Emit the entry, and descend into it if it is a directory.
    Include,
    /// Don't emit this entry (a file, or anything that is not descended
    /// into).
    SkipEntry,
    /// Don't emit this directory and don't descend into it.
    SkipSubtree,
    /// A directory that is an ancestor of an include-only root: descend into
    /// it but don't emit it.
    TraverseOnly,
}

impl Verdict {
    /// Whether the entry itself should be emitted.
    pub fn emits(self) -> bool {
        self == Verdict::Include
    }

    /// Whether a walker should descend into the entry (if it is a directory).
    pub fn descends(self) -> bool {
        matches!(self, Verdict::Include | Verdict::TraverseOnly)
    }
}

/// Why an [`ExclusionConfig`] could not be compiled.
#[derive(Debug)]
pub enum ExclusionError {
    /// A regex pattern failed to compile.
    InvalidRegex {
        /// The offending pattern.
        pattern: String,
        /// The parser's error.
        source: regex::Error,
    },
    /// A wildcard pattern is invalid.
    InvalidWildcard {
        /// The offending pattern.
        pattern: String,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// A folder list contains an empty path, which would match everything.
    EmptyFolder {
        /// The config field holding the empty path.
        field: &'static str,
    },
    /// A folder-rule pattern is invalid (run 2.29).
    InvalidPattern {
        /// The offending pattern, as given.
        pattern: String,
        /// What is wrong with it.
        error: PatternError,
    },
    /// The patterns are valid one by one but too large to compile together.
    TooComplex {
        /// Which pattern list is too large.
        field: &'static str,
        /// The compiler's error.
        source: regex::Error,
    },
}

impl fmt::Display for ExclusionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExclusionError::InvalidRegex { pattern, source } => {
                write!(f, "invalid regex exclusion {pattern:?}: {source}")
            }
            ExclusionError::InvalidWildcard { pattern, reason } => {
                write!(f, "invalid wildcard exclusion {pattern:?}: {reason}")
            }
            ExclusionError::EmptyFolder { field } => {
                write!(f, "empty path in {field}")
            }
            ExclusionError::InvalidPattern { pattern, error } => {
                write!(f, "invalid pattern {pattern:?}: {error}")
            }
            ExclusionError::TooComplex { field, source } => {
                write!(f, "{field} too large to compile: {source}")
            }
        }
    }
}

impl std::error::Error for ExclusionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ExclusionError::InvalidRegex { source, .. }
            | ExclusionError::TooComplex { source, .. } => Some(source),
            ExclusionError::InvalidPattern { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// A compiled [`ExclusionConfig`]. Cheap to query, `Send + Sync`, so one
/// instance can serve parallel walkers.
#[derive(Debug, Clone)]
pub struct Exclusions {
    exclude_hidden: bool,
    exclude_system: bool,
    case_sensitive: bool,
    /// Nothing to check: every entry is included.
    trivial: bool,
    /// Excluded folders.
    excluded_folders: Vec<FolderRule>,
    /// Folders added back inside excluded ones (run 2.29).
    added_back: Vec<FolderRule>,
    /// Include-only roots.
    include_only: Vec<FolderRule>,
    /// Wildcards without `/`, matched against the name.
    name_wildcards: Option<RegexSet>,
    /// Wildcards with `/`, matched against the full path.
    path_wildcards: Option<RegexSet>,
    /// User regexes, searched in the name.
    name_regexes: Option<RegexSet>,
    /// Folder-rule patterns (run 2.29).
    patterns: Option<Arc<PatternSet>>,
}

/// Where an entry stands with the folder rules alone (excluded and
/// added-back folders, run 2.29); see [`Exclusions::folder_state`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FolderState {
    /// No excluded folder holds it, or an added-back folder deeper than
    /// the deepest excluded folder holding it does.
    Included,
    /// Inside an excluded folder, on the path down to a folder added back
    /// below it: emitted and descended into, so a walker can reach the
    /// added-back folder, while its other contents stay out.
    PathOnly,
    /// Left out with the excluded folder holding it.
    LeftOut,
}

/// Why [`Exclusions::decide`] left an entry out (or didn't).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cause {
    /// Not left out.
    Included,
    /// Its hidden or system flag.
    Flags,
    /// A folder rule: an excluded folder, or outside the include-only
    /// roots.
    Folder,
    /// A name or path pattern (wildcard, regex or folder-rule pattern).
    Pattern,
}

/// The answer for one path checked out of walk order, from
/// [`Exclusions::path_verdict`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PathVerdict {
    /// The path is indexed.
    Included,
    /// A folder rule leaves it out (an excluded folder, or outside the
    /// include-only roots).
    LeftOut,
    /// A pattern leaves it out: it matches the entry at this path (the
    /// path itself, or the highest folder above it that a pattern
    /// matches), the one a walker would have skipped.
    Pruned(PathBuf),
}

/// One folder rule: a path, as names and, when every name is ASCII, as
/// bytes compared directly.
#[derive(Debug, Clone)]
struct FolderRule {
    /// The path's names, folded when matching ignores case.
    comps: Vec<String>,
    /// `/a/b` (`/` for the root), folded, when the path is absolute and
    /// ASCII.
    bytes: Option<Box<[u8]>>,
}

/// How a path relates to a folder rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Relation {
    /// The path is the folder or lies under it.
    Inside,
    /// The path is a strict ancestor of the folder.
    Ancestor,
    /// Neither.
    Unrelated,
}

impl Exclusions {
    /// Compiles `cfg`. An invalid regex, wildcard or pattern, or an empty
    /// folder path, is an error.
    pub fn new(cfg: ExclusionConfig) -> Result<Exclusions, ExclusionError> {
        let cs = cfg.case_sensitive;
        let excluded_folders = folder_rules(&cfg.excluded_folders, cs, "excluded_folders")?;
        let added_back = folder_rules(&cfg.added_back, cs, "added_back")?;
        let include_only = folder_rules(&cfg.include_only, cs, "include_only")?;

        let mut name_wc = Vec::new();
        let mut path_wc = Vec::new();
        for pattern in &cfg.wildcard_patterns {
            if pattern.is_empty() {
                return Err(ExclusionError::InvalidWildcard {
                    pattern: pattern.clone(),
                    reason: "empty pattern",
                });
            }
            if pattern.contains('/') {
                path_wc.push(wildcard_to_regex(pattern, true));
            } else {
                name_wc.push(wildcard_to_regex(pattern, false));
            }
        }

        // Validate each user regex on its own so the error names it.
        for pattern in &cfg.regex_patterns {
            RegexBuilder::new(pattern)
                .case_insensitive(!cs)
                .build()
                .map_err(|source| ExclusionError::InvalidRegex {
                    pattern: pattern.clone(),
                    source,
                })?;
        }

        let patterns = PatternSet::new(&cfg.patterns, cs)
            .map_err(|(pattern, error)| ExclusionError::InvalidPattern { pattern, error })?;
        let patterns = (!patterns.is_empty()).then(|| Arc::new(patterns));

        let mut ex = Exclusions {
            exclude_hidden: cfg.exclude_hidden,
            exclude_system: cfg.exclude_system,
            case_sensitive: cs,
            trivial: false,
            excluded_folders,
            added_back,
            include_only,
            name_wildcards: build_set(&name_wc, cs, true, "wildcard_patterns")?,
            path_wildcards: build_set(&path_wc, cs, true, "wildcard_patterns")?,
            name_regexes: build_set(&cfg.regex_patterns, cs, false, "regex_patterns")?,
            patterns,
        };
        ex.trivial = !ex.exclude_hidden
            && !ex.exclude_system
            && ex.excluded_folders.is_empty()
            && ex.include_only.is_empty()
            && !ex.has_name_rules();
        Ok(ex)
    }

    /// Whether nothing is left out: every entry is included. A walker can
    /// skip asking.
    pub fn is_empty(&self) -> bool {
        self.trivial
    }

    /// Whether any wildcard, regex or folder-rule pattern is set.
    fn has_name_rules(&self) -> bool {
        self.name_wildcards.is_some()
            || self.path_wildcards.is_some()
            || self.name_regexes.is_some()
            || self.patterns.is_some()
    }

    /// Decides what to do with one entry.
    ///
    /// `path` is the full path of the entry, its own `name` included;
    /// `hidden` and `system` are the entry's platform flags.
    pub fn check(
        &self,
        path: &Path,
        name: &str,
        is_dir: bool,
        hidden: bool,
        system: bool,
    ) -> Verdict {
        self.decide(path, name, is_dir, hidden, system).0
    }

    /// [`check`](Self::check), also saying why an entry is left out: a
    /// walker records the entries a pattern pruned, so removing the
    /// pattern can bring exactly those back.
    pub fn decide(
        &self,
        path: &Path,
        name: &str,
        is_dir: bool,
        hidden: bool,
        system: bool,
    ) -> (Verdict, Cause) {
        if self.trivial {
            return (Verdict::Include, Cause::Included);
        }
        let skip = if is_dir {
            Verdict::SkipSubtree
        } else {
            Verdict::SkipEntry
        };

        if (self.exclude_hidden && hidden) || (self.exclude_system && system) {
            return (skip, Cause::Flags);
        }

        let fast = fast_bytes(path);

        // Include-only first: outside every root is a skip either way.
        let mut traverse_only = false;
        if !self.include_only.is_empty() {
            let mut ancestor = false;
            let mut inside = false;
            for root in &self.include_only {
                match self.relation(path, fast, root) {
                    Relation::Inside => {
                        inside = true;
                        break;
                    }
                    Relation::Ancestor => ancestor = true,
                    Relation::Unrelated => {}
                }
            }
            if !inside {
                if ancestor && is_dir {
                    traverse_only = true;
                } else {
                    return (skip, Cause::Folder);
                }
            }
        }

        if self.folder_state_with(path, fast) == FolderState::LeftOut {
            return (skip, Cause::Folder);
        }

        if self.has_name_rules() && self.name_rules_match(path, name, is_dir) {
            return (skip, Cause::Pattern);
        }

        if traverse_only {
            (Verdict::TraverseOnly, Cause::Included)
        } else {
            (Verdict::Include, Cause::Included)
        }
    }

    /// Whether a wildcard, regex or folder-rule pattern matches the entry
    /// `name` at `path`.
    fn name_rules_match(&self, path: &Path, name: &str, is_dir: bool) -> bool {
        if let Some(set) = &self.name_wildcards {
            if set.is_match(name) {
                return true;
            }
        }
        if let Some(set) = &self.name_regexes {
            if set.is_match(name) {
                return true;
            }
        }
        if self.path_wildcards.is_none() && self.patterns.is_none() {
            return false;
        }
        let full = path.to_string_lossy();
        if let Some(set) = &self.path_wildcards {
            if set.is_match(&full) {
                return true;
            }
        }
        if let Some(patterns) = &self.patterns {
            if patterns.matches(&full, name, is_dir) {
                return true;
            }
        }
        false
    }

    /// Whether a folder-rule pattern ([`ExclusionConfig::patterns`])
    /// matches the entry `name`, a folder when `is_dir`. `path` gives the
    /// entry's full path; it is called at most once, and only when a
    /// pattern with a `/` could match `name`. Folder rules and the other
    /// settings are not checked.
    ///
    /// For a writer that checks every name of an index against patterns
    /// just added (run 2.29) without building every entry's path.
    pub fn pattern_matches(
        &self,
        name: &str,
        is_dir: bool,
        path: &mut dyn FnMut() -> PathBuf,
    ) -> bool {
        match &self.patterns {
            Some(patterns) => patterns.matches_lazy(name, is_dir, &mut || {
                Cow::Owned(path().to_string_lossy().into_owned())
            }),
            None => false,
        }
    }

    /// Where `path` stands with the excluded and added-back folders alone:
    /// the deepest folder rule holding it wins, an exclusion winning a tie.
    /// See [`FolderState`].
    pub fn folder_state(&self, path: &Path) -> FolderState {
        self.folder_state_with(path, fast_bytes(path))
    }

    fn folder_state_with(&self, path: &Path, fast: Option<&[u8]>) -> FolderState {
        if self.excluded_folders.is_empty() {
            return FolderState::Included;
        }
        let mut deepest = None;
        for rule in &self.excluded_folders {
            if self.relation(path, fast, rule) == Relation::Inside {
                deepest = deepest.max(Some(rule.comps.len()));
            }
        }
        let Some(depth) = deepest else {
            return FolderState::Included;
        };
        let mut path_only = false;
        for rule in &self.added_back {
            if rule.comps.len() <= depth {
                continue;
            }
            match self.relation(path, fast, rule) {
                Relation::Inside => return FolderState::Included,
                Relation::Ancestor => path_only = true,
                Relation::Unrelated => {}
            }
        }
        if path_only {
            FolderState::PathOnly
        } else {
            FolderState::LeftOut
        }
    }

    /// Checks one path out of walk order, such as a path a change source
    /// reported: the folder rules on the whole path, and the patterns on
    /// the entry and on every folder above it that lies below `root` (the
    /// index root: neither it nor the folders above it are entries a
    /// walker checks). `is_dir` tells whether the entry itself is a
    /// folder. The hidden and system flags are not checked: the flags of
    /// the folders above the entry are not known here.
    pub fn path_verdict(&self, root: &Path, path: &Path, is_dir: bool) -> PathVerdict {
        if self.trivial {
            return PathVerdict::Included;
        }
        let fast = fast_bytes(path);
        if !self.include_only.is_empty()
            && !self
                .include_only
                .iter()
                .any(|r| self.relation(path, fast, r) == Relation::Inside)
        {
            return PathVerdict::LeftOut;
        }
        if self.folder_state_with(path, fast) == FolderState::LeftOut {
            return PathVerdict::LeftOut;
        }
        if !self.has_name_rules() {
            return PathVerdict::Included;
        }
        let (mut prefix, rel) = match path.strip_prefix(root) {
            Ok(rel) => (root.to_path_buf(), rel),
            Err(_) => (PathBuf::new(), path),
        };
        let names: Vec<Component<'_>> = rel
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .collect();
        let last = names.len().saturating_sub(1);
        for (i, comp) in names.iter().enumerate() {
            prefix.push(comp.as_os_str());
            let name = comp.as_os_str().to_string_lossy();
            if self.name_rules_match(&prefix, &name, i < last || is_dir) {
                return PathVerdict::Pruned(prefix);
            }
        }
        PathVerdict::Included
    }

    /// How `path` relates to the folder rule `rule`. `fast` is `path` as
    /// bytes when [`fast_bytes`] accepts it.
    fn relation(&self, path: &Path, fast: Option<&[u8]>, rule: &FolderRule) -> Relation {
        if let (Some(p), Some(r)) = (fast, rule.bytes.as_deref()) {
            return relation_bytes(p, r, self.case_sensitive);
        }
        let mut comps = significant_components(path);
        for want in &rule.comps {
            match comps.next() {
                None => return Relation::Ancestor,
                Some(c) if self.component_eq(c, want) => {}
                Some(_) => return Relation::Unrelated,
            }
        }
        Relation::Inside
    }

    /// Whether path component `comp` equals rule component `want`, which is
    /// already folded when matching is case-insensitive.
    fn component_eq(&self, comp: &OsStr, want: &str) -> bool {
        let s = comp.to_string_lossy();
        if self.case_sensitive {
            s == want
        } else if s.is_ascii() && want.is_ascii() {
            s.eq_ignore_ascii_case(want)
        } else {
            fold(&s) == want
        }
    }
}

/// `path` as bytes when it can be compared with a folder rule's bytes
/// directly: absolute, ASCII, and clean (no empty, `.` or `..` names and
/// no trailing `/`), as the paths walkers and change sources give.
/// `None` sends the comparison down the slower path by names.
fn fast_bytes(path: &Path) -> Option<&[u8]> {
    let b = path.as_os_str().as_encoded_bytes();
    if b.first() != Some(&b'/') || !b.is_ascii() {
        return None;
    }
    if b.len() == 1 {
        return Some(b);
    }
    for name in b[1..].split(|&c| c == b'/') {
        if name.is_empty() || name == b"." || name == b".." {
            return None;
        }
    }
    Some(b)
}

/// [`Exclusions::relation`] on bytes: `p` a path from [`fast_bytes`], `r`
/// a rule's `/a/b` (or `/`).
fn relation_bytes(p: &[u8], r: &[u8], case_sensitive: bool) -> Relation {
    let eq = |a: &[u8], b: &[u8]| {
        if case_sensitive {
            a == b
        } else {
            a.eq_ignore_ascii_case(b)
        }
    };
    if r == b"/" {
        return Relation::Inside;
    }
    if p.len() >= r.len() {
        if eq(&p[..r.len()], r) && (p.len() == r.len() || p[r.len()] == b'/') {
            Relation::Inside
        } else {
            Relation::Unrelated
        }
    } else if eq(p, &r[..p.len()]) && (p == b"/" || r[p.len()] == b'/') {
        Relation::Ancestor
    } else {
        Relation::Unrelated
    }
}

/// The components of `path` that matter for matching (`.` dropped).
fn significant_components(path: &Path) -> impl Iterator<Item = &OsStr> {
    path.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(Component::as_os_str)
}

/// Case-folds `s` for case-insensitive comparison.
fn fold(s: &str) -> Cow<'_, str> {
    if s.chars().any(char::is_uppercase) {
        Cow::Owned(s.to_lowercase())
    } else {
        Cow::Borrowed(s)
    }
}

/// Turns folder paths into rules, folded when case-insensitive.
fn folder_rules(
    folders: &[PathBuf],
    case_sensitive: bool,
    field: &'static str,
) -> Result<Vec<FolderRule>, ExclusionError> {
    folders
        .iter()
        .map(|p| {
            let comps: Vec<String> = significant_components(p)
                .map(|c| {
                    let s = c.to_string_lossy();
                    if case_sensitive {
                        s.into_owned()
                    } else {
                        fold(&s).into_owned()
                    }
                })
                .collect();
            if comps.is_empty() {
                return Err(ExclusionError::EmptyFolder { field });
            }
            let absolute = comps.first().is_some_and(|c| c == "/");
            let bytes = (absolute && comps.iter().all(|c| c.is_ascii())).then(|| {
                let mut s = String::from("/");
                s.push_str(&comps[1..].join("/"));
                s.into_bytes().into_boxed_slice()
            });
            Ok(FolderRule { comps, bytes })
        })
        .collect()
}
/// Translates a wildcard pattern into an anchored regex.
///
/// `*` becomes `[^/]*` and `?` becomes `[^/]`. With `crosses_slash` (the
/// pattern contains `/`), `**` matches across `/`: a `**/` at the start or
/// after `/` matches zero or more whole directories, any other `**` matches
/// any run of characters. Without it, `**` is the same as `*`.
fn wildcard_to_regex(pattern: &str, crosses_slash: bool) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() * 2 + 2);
    out.push('^');
    let mut i = 0;
    let mut buf = [0u8; 4];
    while i < chars.len() {
        match chars[i] {
            '*' => {
                let start = i;
                while i < chars.len() && chars[i] == '*' {
                    i += 1;
                }
                let double = i - start >= 2;
                if double && crosses_slash {
                    let after_sep = start == 0 || chars[start - 1] == '/';
                    if after_sep && chars.get(i) == Some(&'/') {
                        // `**/`: zero or more whole directories.
                        out.push_str("(?:.*/)?");
                        i += 1;
                    } else {
                        out.push_str(".*");
                    }
                } else {
                    out.push_str("[^/]*");
                }
                continue;
            }
            '?' => out.push_str("[^/]"),
            c => out.push_str(&regex::escape(c.encode_utf8(&mut buf))),
        }
        i += 1;
    }
    out.push('$');
    out
}

/// Compiles `patterns` into one set, or `None` when there are none.
fn build_set<S: AsRef<str>>(
    patterns: &[S],
    case_sensitive: bool,
    dot_all: bool,
    field: &'static str,
) -> Result<Option<RegexSet>, ExclusionError> {
    if patterns.is_empty() {
        return Ok(None);
    }
    RegexSetBuilder::new(patterns.iter().map(AsRef::as_ref))
        .case_insensitive(!case_sensitive)
        .dot_matches_new_line(dot_all)
        .build()
        .map(Some)
        .map_err(|source| ExclusionError::TooComplex { field, source })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_translation() {
        assert_eq!(wildcard_to_regex("*.tmp", false), r"^[^/]*\.tmp$");
        assert_eq!(wildcard_to_regex("a?c", false), "^a[^/]c$");
        assert_eq!(wildcard_to_regex("a**b", false), "^a[^/]*b$");
        assert_eq!(
            wildcard_to_regex("**/node_modules", true),
            "^(?:.*/)?node_modules$"
        );
        assert_eq!(
            wildcard_to_regex("/data/**/cache", true),
            "^/data/(?:.*/)?cache$"
        );
        assert_eq!(wildcard_to_regex("/scratch/**", true), "^/scratch/.*$");
        assert_eq!(wildcard_to_regex("/a/x**", true), "^/a/x.*$");
    }

    #[test]
    fn double_star_matches_zero_directories() {
        let ex = Exclusions::new(ExclusionConfig {
            wildcard_patterns: vec!["/data/**/cache".into()],
            ..Default::default()
        })
        .unwrap();
        let p = Path::new("/data/cache");
        assert_eq!(
            ex.check(p, "cache", true, false, false),
            Verdict::SkipSubtree
        );
    }

    #[test]
    fn folder_matching_is_case_insensitive_by_default() {
        let ex = Exclusions::new(ExclusionConfig {
            excluded_folders: vec!["/Users/Me/Ünïcode".into()],
            ..Default::default()
        })
        .unwrap();
        let p = Path::new("/users/me/üNÏcode/x");
        assert_eq!(ex.check(p, "x", false, false, false), Verdict::SkipEntry);

        let ex = Exclusions::new(ExclusionConfig {
            excluded_folders: vec!["/Users/Me".into()],
            case_sensitive: true,
            ..Default::default()
        })
        .unwrap();
        let p = Path::new("/Users/me/x");
        assert_eq!(ex.check(p, "x", false, false, false), Verdict::Include);
    }

    #[test]
    fn empty_inputs_are_errors() {
        let empty_folder = Exclusions::new(ExclusionConfig {
            excluded_folders: vec![PathBuf::new()],
            ..Default::default()
        });
        assert!(matches!(
            empty_folder,
            Err(ExclusionError::EmptyFolder { .. })
        ));
        let empty_root = Exclusions::new(ExclusionConfig {
            include_only: vec![PathBuf::from(".")],
            ..Default::default()
        });
        assert!(matches!(
            empty_root,
            Err(ExclusionError::EmptyFolder { .. })
        ));
        let empty_wildcard = Exclusions::new(ExclusionConfig {
            wildcard_patterns: vec![String::new()],
            ..Default::default()
        });
        assert!(matches!(
            empty_wildcard,
            Err(ExclusionError::InvalidWildcard { .. })
        ));
    }

    #[test]
    fn literal_regex_metacharacters_in_wildcards() {
        let ex = Exclusions::new(ExclusionConfig {
            wildcard_patterns: vec!["a+(b).[c]".into()],
            ..Default::default()
        })
        .unwrap();
        let p = Path::new("/x/a+(b).[c]");
        assert_eq!(
            ex.check(p, "a+(b).[c]", false, false, false),
            Verdict::SkipEntry
        );
        let p = Path::new("/x/aa(b)x[c]");
        assert_eq!(
            ex.check(p, "aa(b)x[c]", false, false, false),
            Verdict::Include
        );
    }

    #[test]
    fn include_only_root_at_filesystem_root_includes_everything() {
        let ex = Exclusions::new(ExclusionConfig {
            include_only: vec!["/".into()],
            ..Default::default()
        })
        .unwrap();
        let p = Path::new("/a/b");
        assert_eq!(ex.check(p, "b", false, false, false), Verdict::Include);
        assert_eq!(
            ex.check(Path::new("/"), "", true, false, false),
            Verdict::Include
        );
    }
}
