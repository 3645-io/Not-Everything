//! Folder rules applied in place (run 2.29): the rules the index follows,
//! the entries their patterns pruned, and the progress reports of a change
//! of rules.
//!
//! The writer keeps the index to the [`FolderRules`] in effect: the walks
//! never enter a left-out folder or an entry a pattern matches, and every
//! path a change source reports is checked against them
//! ([`fx_fs::Exclusions::path_verdict`]). A change of rules
//! ([`Engine::set_folder_rules`](crate::Engine::set_folder_rules), or other
//! rules at launch than the store was saved with) is applied in place:
//!
//! 1. Newly left-out entries are taken out of the index at once, with no
//!    walk: each left-out folder's indexed subtree is visited down to the
//!    folders added back inside it, and new patterns are checked against
//!    every indexed name in one pass, the path built only for a name a
//!    pattern with a `/` could match.
//! 2. What the new rules bring back is scanned, and only that: a folder no
//!    longer left out, a folder newly added back (from the first folder on
//!    its path that is not indexed, which the rules keep to that path), and
//!    the entries a dropped pattern had pruned. The walks remember the
//!    topmost entries a pattern pruned ([`Pruned`], saved with the index),
//!    so dropping `node_modules` rescans exactly the `node_modules` folders
//!    it kept out, not the volume.
//!
//! The published snapshot carries the rules the index follows
//! ([`EngineSnapshot::folder_rules`](crate::EngineSnapshot::folder_rules)),
//! saved with the store as blobs ([`BLOB_RULES`], [`BLOB_PRUNED`]); none are
//! written without rules, so such a store is the file 0.6.0 wrote.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};

use fx_fs::FolderRules;

/// The fx-store blob key code of the rules the saved index follows
/// ([`FolderRules::encode`]).
pub(crate) const BLOB_RULES: u8 = 1;
/// The fx-store blob key code of the saved [`Pruned`] list.
pub(crate) const BLOB_PRUNED: u8 = 2;

/// The most pruned entries remembered. Past it the list is marked
/// overflowed and a dropped pattern rescans the volume instead: a pattern
/// such as `*.pyc` prunes every file it matches one by one, which can run
/// to hundreds of thousands on a disk with Python installs. About 5 MB at
/// 80 B a path.
pub(crate) const MAX_PRUNED: usize = 65_536;

/// The topmost entries a pattern kept out of the index, by path, each with
/// whether it is a folder: where a dropped pattern's entries are found
/// again without walking the volume.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Pruned {
    items: BTreeMap<PathBuf, bool>,
    /// More than [`MAX_PRUNED`] were pruned: the list is incomplete.
    overflow: bool,
}

/// The first bytes of [`Pruned::encode`]'s output.
const PRUNED_MAGIC: &[u8; 4] = b"FXP1";

impl Pruned {
    /// An incomplete list: what a dropped pattern pruned is found by a
    /// full rescan.
    pub(crate) fn unknown() -> Pruned {
        Pruned {
            items: BTreeMap::new(),
            overflow: true,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty() && !self.overflow
    }

    pub(crate) fn overflowed(&self) -> bool {
        self.overflow
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    /// Remembers `path`; returns whether the list changed.
    pub(crate) fn insert(&mut self, path: PathBuf, is_dir: bool) -> bool {
        if self.items.get(&path) == Some(&is_dir) {
            return false;
        }
        if self.items.len() >= MAX_PRUNED && !self.items.contains_key(&path) {
            let changed = !self.overflow;
            self.overflow = true;
            return changed;
        }
        self.items.insert(path, is_dir);
        true
    }

    /// Forgets `path`; returns whether it was there.
    pub(crate) fn remove(&mut self, path: &Path) -> bool {
        self.items.remove(path).is_some()
    }

    /// Forgets `folder` and everything below it; returns whether the list
    /// changed. Paths sort component by component, so what lies below a
    /// folder follows it.
    pub(crate) fn clear_under(&mut self, folder: &Path) -> bool {
        let below: Vec<PathBuf> = self
            .items
            .range(folder.to_path_buf()..)
            .take_while(|(p, _)| p.starts_with(folder))
            .map(|(p, _)| p.clone())
            .collect();
        for p in &below {
            self.items.remove(p);
        }
        !below.is_empty()
    }

    /// Every remembered entry.
    pub(crate) fn items(&self) -> Vec<(PathBuf, bool)> {
        self.items.iter().map(|(p, &d)| (p.clone(), d)).collect()
    }

    /// The list from one walk of the whole volume.
    pub(crate) fn from_walk(found: Vec<(PathBuf, bool)>) -> Pruned {
        let mut pruned = Pruned::default();
        for (path, is_dir) in found {
            pruned.insert(path, is_dir);
        }
        pruned
    }

    /// The list as bytes: a 4-byte tag, a `u8` overflow flag, a `u32`
    /// count, then each entry as a `u8` folder flag, a `u32` length and its
    /// path's UTF-8 bytes, little-endian. A path that is not UTF-8 is
    /// saved lossily; rescanning it then finds nothing, which is harmless.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(9 + self.items.len() * 64);
        out.extend_from_slice(PRUNED_MAGIC);
        out.push(u8::from(self.overflow));
        out.extend_from_slice(&(self.items.len() as u32).to_le_bytes());
        for (path, &is_dir) in &self.items {
            let text = path.to_string_lossy();
            out.push(u8::from(is_dir));
            out.extend_from_slice(&(text.len() as u32).to_le_bytes());
            out.extend_from_slice(text.as_bytes());
        }
        out
    }

    /// Reads [`encode`](Self::encode)'s bytes; `None` for anything else.
    pub(crate) fn decode(bytes: &[u8]) -> Option<Pruned> {
        let rest = bytes.strip_prefix(PRUNED_MAGIC)?;
        let (&flag, rest) = rest.split_first()?;
        let mut rest = rest;
        let count = take_u32(&mut rest)?;
        let mut pruned = Pruned {
            items: BTreeMap::new(),
            overflow: match flag {
                0 => false,
                1 => true,
                _ => return None,
            },
        };
        for _ in 0..count {
            let (&dir, tail) = rest.split_first()?;
            rest = tail;
            let len = take_u32(&mut rest)?;
            if rest.len() < len {
                return None;
            }
            let (text, tail) = rest.split_at(len);
            rest = tail;
            let path = PathBuf::from(std::str::from_utf8(text).ok()?);
            pruned.items.insert(
                path,
                match dir {
                    0 => false,
                    1 => true,
                    _ => return None,
                },
            );
        }
        rest.is_empty().then_some(pruned)
    }
}

fn take_u32(rest: &mut &[u8]) -> Option<usize> {
    let (head, tail) = rest.split_first_chunk::<4>()?;
    *rest = tail;
    Some(u32::from_le_bytes(*head) as usize)
}

/// The rules a published index follows and what their patterns pruned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RulesRecord {
    pub(crate) rules: FolderRules,
    pub(crate) pruned: Pruned,
}

impl RulesRecord {
    /// The blobs a checkpoint saves: none without rules or pruned entries,
    /// so such a store is byte for byte the file 0.6.0 wrote.
    pub(crate) fn blobs(&self) -> Vec<(u8, Vec<u8>)> {
        if self.rules == FolderRules::default() && self.pruned.is_empty() {
            return Vec::new();
        }
        vec![
            (BLOB_RULES, self.rules.encode()),
            (BLOB_PRUNED, self.pruned.encode()),
        ]
    }

    /// The record of a loaded store from its blobs; `None` when the rules
    /// can't be read, so the index's rules are unknown. A store without
    /// blobs (0.6.0's, or saved without rules) follows no rules.
    pub(crate) fn from_blobs(rules: Option<&[u8]>, pruned: Option<&[u8]>) -> Option<RulesRecord> {
        let Some(rules) = rules else {
            return Some(RulesRecord {
                rules: FolderRules::default(),
                // Pruned entries without rules can't be: unknown.
                pruned: pruned.map_or_else(Pruned::default, |_| Pruned::unknown()),
            });
        };
        let rules = FolderRules::decode(rules)?;
        // Without a readable list, a dropped pattern rescans the volume.
        let pruned = pruned
            .and_then(Pruned::decode)
            .unwrap_or_else(Pruned::unknown);
        Some(RulesRecord { rules, pruned })
    }
}

/// What the writer is doing about a change of folder rules
/// ([`Engine::set_folder_rules`](crate::Engine::set_folder_rules), or
/// other rules at launch than the store was saved with). See
/// [`Engine::rules_progress`](crate::Engine::rules_progress).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RulesProgress {
    /// The index follows the rules in effect. `removed` and `added` count
    /// the entries the last change of rules took out of the index and
    /// brought into it (both 0 before any).
    Done {
        /// Entries taken out.
        removed: usize,
        /// Entries brought in.
        added: usize,
    },
    /// Working out what the new rules change ("Applying folder rules…").
    Applying,
    /// Taking `items` entries out of the index ("Leaving 12,408 items out
    /// of search…"); searches show the result within moments.
    LeavingOut {
        /// Entries being taken out.
        items: usize,
    },
    /// Scanning what the new rules bring back: `done` of `total` folders
    /// and files, which have brought `items` entries back so far
    /// ("Searching 1,204 items again…"). Published with `Done`.
    AddingBack {
        /// Folders and files scanned so far.
        done: usize,
        /// Folders and files to scan.
        total: usize,
        /// Entries the scanned ones brought back.
        items: usize,
    },
}

/// The current [`RulesProgress`] and the channels told about every report.
pub(crate) struct ProgressState {
    current: Mutex<RulesProgress>,
    subscribers: Mutex<Vec<Sender<RulesProgress>>>,
}

impl ProgressState {
    /// Starts at `Done`, or at `Applying` when the writer starts by
    /// applying other rules than the index follows (`applying`).
    pub(crate) fn new(applying: bool) -> ProgressState {
        ProgressState {
            current: Mutex::new(if applying {
                RulesProgress::Applying
            } else {
                RulesProgress::Done {
                    removed: 0,
                    added: 0,
                }
            }),
            subscribers: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn get(&self) -> RulesProgress {
        self.current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Reports `progress` to every subscriber.
    pub(crate) fn set(&self, progress: RulesProgress) {
        self.update(|| Some(progress));
    }

    /// Reports what `decide` returns, if anything. `decide` runs under the
    /// lock that orders the reports, so no other report comes between the
    /// decision and its report.
    pub(crate) fn update(&self, decide: impl FnOnce() -> Option<RulesProgress>) {
        let mut current = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(progress) = decide() else {
            return;
        };
        *current = progress.clone();
        // Sent while `current` is held, so subscribers see reports in order.
        let mut subs = self
            .subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        subs.retain(|tx| tx.send(progress.clone()).is_ok());
    }

    pub(crate) fn subscribe(&self) -> Receiver<RulesProgress> {
        let (tx, rx) = mpsc::channel();
        self.subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(tx);
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pruned_list_round_trips_and_rejects_damage() {
        let mut p = Pruned::default();
        assert!(p.insert("/Users/me/a/node_modules".into(), true));
        assert!(!p.insert("/Users/me/a/node_modules".into(), true));
        assert!(p.insert("/Users/me/a/x.pyc".into(), false));
        assert!(p.insert("/Users/me/b/node_modules".into(), true));
        let bytes = p.encode();
        assert_eq!(Pruned::decode(&bytes), Some(p.clone()));
        for cut in 0..bytes.len() {
            assert_eq!(Pruned::decode(&bytes[..cut]), None, "cut at {cut}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(Pruned::decode(&longer), None);
        assert!(Pruned::decode(&Pruned::unknown().encode()).is_some_and(|u| u.overflowed()));
    }

    #[test]
    fn clearing_a_folder_forgets_only_what_lies_below_it() {
        let mut p = Pruned::default();
        for path in ["/r/a", "/r/a/b/c", "/r/a0", "/r/a b", "/r/b"] {
            p.insert(path.into(), true);
        }
        assert!(p.clear_under(Path::new("/r/a")));
        let left: Vec<PathBuf> = p.items().into_iter().map(|(p, _)| p).collect();
        assert_eq!(
            left,
            [
                PathBuf::from("/r/a b"),
                PathBuf::from("/r/a0"),
                PathBuf::from("/r/b")
            ]
        );
        assert!(!p.clear_under(Path::new("/r/zz")));
    }

    #[test]
    fn past_the_limit_the_list_is_marked_incomplete() {
        let mut p = Pruned::default();
        for i in 0..MAX_PRUNED {
            p.insert(PathBuf::from(format!("/r/{i}")), false);
        }
        assert!(!p.overflowed());
        assert!(p.insert("/r/one-more".into(), false));
        assert!(p.overflowed());
        assert_eq!(p.len(), MAX_PRUNED);
    }

    #[test]
    fn a_store_without_blobs_follows_no_rules() {
        let none = RulesRecord::from_blobs(None, None).expect("no rules");
        assert_eq!(none, RulesRecord::default());
        assert!(none.blobs().is_empty());
        let rules = FolderRules {
            patterns: vec!["node_modules".into()],
            ..FolderRules::default()
        };
        let record = RulesRecord {
            rules: rules.clone(),
            pruned: Pruned::default(),
        };
        let blobs = record.blobs();
        assert_eq!(
            RulesRecord::from_blobs(Some(&blobs[0].1), Some(&blobs[1].1)),
            Some(record)
        );
        assert_eq!(RulesRecord::from_blobs(Some(b"junk"), None), None);
        assert!(
            RulesRecord::from_blobs(Some(&blobs[0].1), None).is_some_and(|r| r.pruned.overflowed())
        );
    }
}
