//! The user's folder rules (run 2.29): the type the app builds from its
//! settings, compiled into [`Exclusions`] and saved with the index.
//!
//! Clean-room: written from docs/PLAN.md's plan for run 2.29 ("Include and
//! exclude folders") and the crate's own code only.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use crate::exclude::{ExclusionConfig, ExclusionError, Exclusions};

/// What the user leaves out of the index, and adds back. Rules are global:
/// they apply to every indexed folder and volume.
///
/// - [`left_out`](Self::left_out): folders left out with everything inside.
/// - [`added_back`](Self::added_back): folders inside left-out ones that
///   are indexed again. The deepest folder rule wins, so a folder can be
///   left out inside an added-back one, and added back inside that. To
///   reach an added-back folder, a walk reads only the folders on the path
///   down to it, and those folders are indexed themselves (so the
///   added-back folder has a path); nothing else in them is. A folder that
///   is both left out and added back stays out.
/// - [`patterns`](Self::patterns): names left out wherever they are, a
///   simplified gitignore (see [`parse_pattern`](crate::parse_pattern)).
///   Patterns win over added-back folders: a `node_modules` inside an
///   added-back folder stays out.
///
/// Paths are absolute. [`Default`] leaves nothing out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct FolderRules {
    /// Folders left out of the index, with everything inside.
    pub left_out: Vec<PathBuf>,
    /// Folders inside left-out ones that are indexed again.
    pub added_back: Vec<PathBuf>,
    /// Name patterns left out in every folder.
    pub patterns: Vec<String>,
}

/// What changes from one set of [`FolderRules`] to another
/// ([`FolderRules::diff`]): the items of each list that only one of them
/// has, compared as [`FolderRules::same_as`] compares them (case and
/// trailing slashes ignored), each as the set that has it writes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RulesDiff {
    /// Folders the new rules leave out and the old did not.
    pub left_out_added: Vec<PathBuf>,
    /// Folders the old rules left out and the new do not.
    pub left_out_removed: Vec<PathBuf>,
    /// Folders the new rules add back and the old did not.
    pub added_back_added: Vec<PathBuf>,
    /// Folders the old rules added back and the new do not.
    pub added_back_removed: Vec<PathBuf>,
    /// Patterns the new rules have and the old did not.
    pub patterns_added: Vec<String>,
    /// Patterns the old rules had and the new do not.
    pub patterns_removed: Vec<String>,
}

impl RulesDiff {
    /// Whether the two sets are the same.
    pub fn is_empty(&self) -> bool {
        self.left_out_added.is_empty()
            && self.left_out_removed.is_empty()
            && self.added_back_added.is_empty()
            && self.added_back_removed.is_empty()
            && self.patterns_added.is_empty()
            && self.patterns_removed.is_empty()
    }
}

/// The items of `a` whose normal form `b` lacks, first of each kept.
fn only_in<T: Clone>(a: &[T], b: &[T], normal: impl Fn(&T) -> String) -> Vec<T> {
    let theirs: BTreeSet<String> = b.iter().map(&normal).collect();
    let mut seen = BTreeSet::new();
    a.iter()
        .filter(|x| {
            let n = normal(x);
            !theirs.contains(&n) && seen.insert(n)
        })
        .cloned()
        .collect()
}

/// The first bytes of [`FolderRules::encode`]'s output: a name and a
/// version.
const MAGIC: &[u8; 4] = b"FXR1";

impl FolderRules {
    /// Whether the rules leave nothing out.
    pub fn is_empty(&self) -> bool {
        self.left_out.is_empty() && self.patterns.is_empty()
    }

    /// The exclusion config these rules make: case is ignored.
    pub fn to_config(&self) -> ExclusionConfig {
        ExclusionConfig {
            excluded_folders: self.left_out.clone(),
            added_back: self.added_back.clone(),
            patterns: self.patterns.clone(),
            ..ExclusionConfig::default()
        }
    }

    /// Compiles the rules.
    ///
    /// # Errors
    ///
    /// [`ExclusionError::InvalidPattern`] for the first invalid pattern,
    /// [`ExclusionError::EmptyFolder`] for an empty folder path.
    pub fn compile(&self) -> Result<Exclusions, ExclusionError> {
        Exclusions::new(self.to_config())
    }

    /// Whether `self` and `other` leave out and add back exactly the same
    /// items: the same folders, compared without case, trailing slashes
    /// and order, and the same patterns, trimmed and compared without
    /// case and order.
    pub fn same_as(&self, other: &FolderRules) -> bool {
        self.normal() == other.normal()
    }

    /// What changes from these rules to `new` (see [`RulesDiff`]).
    pub fn diff(&self, new: &FolderRules) -> RulesDiff {
        let path = |p: &PathBuf| normal_path(p);
        let pattern = |p: &String| normal_pattern(p);
        RulesDiff {
            left_out_added: only_in(&new.left_out, &self.left_out, path),
            left_out_removed: only_in(&self.left_out, &new.left_out, path),
            added_back_added: only_in(&new.added_back, &self.added_back, path),
            added_back_removed: only_in(&self.added_back, &new.added_back, path),
            patterns_added: only_in(&new.patterns, &self.patterns, pattern)
                .into_iter()
                .map(|p| p.trim().to_string())
                .collect(),
            patterns_removed: only_in(&self.patterns, &new.patterns, pattern)
                .into_iter()
                .map(|p| p.trim().to_string())
                .collect(),
        }
    }

    /// The comparable form [`same_as`](Self::same_as) uses.
    fn normal(&self) -> (BTreeSet<String>, BTreeSet<String>, BTreeSet<String>) {
        (
            self.left_out.iter().map(|p| normal_path(p)).collect(),
            self.added_back.iter().map(|p| normal_path(p)).collect(),
            self.patterns.iter().map(|p| normal_pattern(p)).collect(),
        )
    }

    /// The rules as bytes, for saving with the index: a 4-byte tag, then
    /// the three lists, each a `u32` count and every item as a `u32`
    /// length and its UTF-8 bytes, all little-endian. A path that is not
    /// UTF-8 is saved lossily; it then reads back as a different rule, and
    /// the engine applies the difference, which is harmless.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(MAGIC);
        let paths = |list: &[PathBuf]| -> Vec<String> {
            list.iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect()
        };
        for list in [
            paths(&self.left_out),
            paths(&self.added_back),
            self.patterns.clone(),
        ] {
            put_u32(&mut out, list.len());
            for item in list {
                put_u32(&mut out, item.len());
                out.extend_from_slice(item.as_bytes());
            }
        }
        out
    }

    /// Reads rules written by [`encode`](Self::encode); `None` for
    /// anything else, a damaged or cut-short blob included.
    pub fn decode(bytes: &[u8]) -> Option<FolderRules> {
        let mut rest = bytes.strip_prefix(MAGIC)?;
        let mut lists: [Vec<String>; 3] = Default::default();
        for list in &mut lists {
            let count = take_u32(&mut rest)?;
            // Each item takes at least its 4-byte length.
            if count > rest.len() / 4 {
                return None;
            }
            for _ in 0..count {
                let len = take_u32(&mut rest)?;
                if len > rest.len() {
                    return None;
                }
                let (item, tail) = rest.split_at(len);
                list.push(String::from_utf8(item.to_vec()).ok()?);
                rest = tail;
            }
        }
        if !rest.is_empty() {
            return None;
        }
        let [left_out, added_back, patterns] = lists;
        Some(FolderRules {
            left_out: left_out.into_iter().map(PathBuf::from).collect(),
            added_back: added_back.into_iter().map(PathBuf::from).collect(),
            patterns,
        })
    }
}

/// A folder rule's path in comparable form: its names joined by `/`,
/// lowercased, without `.` names or trailing slashes.
pub(crate) fn normal_path(p: &Path) -> String {
    let mut out = String::new();
    for c in p.components() {
        match c {
            Component::RootDir => out.push('/'),
            Component::CurDir => {}
            c => {
                if !out.is_empty() && !out.ends_with('/') {
                    out.push('/');
                }
                out.push_str(&c.as_os_str().to_string_lossy().to_lowercase());
            }
        }
    }
    out
}

/// A pattern in comparable form: trimmed and lowercased.
fn normal_pattern(p: &str) -> String {
    p.trim().to_lowercase()
}

fn put_u32(out: &mut Vec<u8>, n: usize) {
    let n = u32::try_from(n).unwrap_or(u32::MAX);
    out.extend_from_slice(&n.to_le_bytes());
}

fn take_u32(rest: &mut &[u8]) -> Option<usize> {
    let (head, tail) = rest.split_first_chunk::<4>()?;
    *rest = tail;
    Some(u32::from_le_bytes(*head) as usize)
}
