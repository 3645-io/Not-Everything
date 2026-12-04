//! Platform-independent file-system layer.
//!
//! This crate defines the platform traits that the per-OS scanners and
//! change sources implement ([`VolumeEnumerator`], [`ChangeSource`],
//! [`PermissionProbe`] with its [`AccessState`]), built on the shared
//! `fx-model` types (`Entry`, `ResumeCursor`, `Change`, `StartOutcome`).
//!
//! It also holds the platform-agnostic exclusion engine ([`Exclusions`],
//! compiled from an [`ExclusionConfig`]): hidden and system entries,
//! excluded folders, wildcard and regex patterns, and include-only folders.
//! Its [`Verdict`] tells a walker whether to emit an entry, skip just that
//! entry, skip a whole subtree, or traverse a directory without emitting it.
//!
//! The user's folder rules (run 2.29) build on it: [`FolderRules`] holds
//! the folders left out, the folders added back inside them and the name
//! patterns ([`parse_pattern`], a simplified gitignore), compiles into
//! [`Exclusions`] and saves itself as bytes with the index.
//! [`VolumeEnumerator::enumerate_with_rules`] walks with them and reports
//! what a pattern pruned.
//!
//! The network folders (runs 6.1 and 6.2) are walked by [`network::walk`]
//! under a watchdog, through a platform [`network::DirReader`], never by
//! the writer.
//!
//! Finally it holds the shared reconcile logic the engine applies to change
//! batches: [`PathStat`] resolves one path on disk (lstat semantics),
//! [`reconcile_path`] turns that result plus the indexed entry into a
//! [`PathReconcile`] (upsert, remove, and whether to re-scan a replaced
//! directory), and [`diff_subtree`] compares an indexed folder with a fresh
//! enumeration into a minimal [`SubtreeDiff`] that also lists moved entries.
//!
//! Clean-room: written from docs/PLAN.md ("Proposed architecture",
//! "Platform traits", the "Exclusions ... and include-only folders" feature
//! row, the plan for run 2.29) and voidtools' public Indexes support page
//! only.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod exclude;
pub mod network;
pub mod pattern;
mod reconcile;
mod rules;
mod traits;

pub use exclude::{
    Cause, ExclusionConfig, ExclusionError, Exclusions, FolderState, PathVerdict, Verdict,
};
pub use pattern::{MAX_PATTERN_LEN, PatternError, PatternInfo, PatternScope, parse_pattern};
pub use reconcile::{PathReconcile, SubtreeDiff, diff_subtree, reconcile_path};
pub use rules::{FolderRules, RulesDiff};
pub use traits::{AccessState, ChangeSource, PathStat, PermissionProbe, Result, VolumeEnumerator};
