//! The writer's command queue (run 2.29): work the engine handle asks the
//! writer thread to do between two change batches, so it is applied in
//! order with the changes and never while a batch is half applied.
//!
//! The handle pushes a [`Command`] ([`CommandQueue::push`]) and wakes the
//! writer; the writer takes every queued command before it reads the change
//! source again ([`CommandQueue::take`]), so a command waits at most one
//! batch window (100 ms with a window showing, 2 s without). Searches keep
//! running on the published snapshot meanwhile.
//!
//! # Adding a command
//!
//! This is the extension point for work that is not a change the source
//! reports, such as the network folders' chunked scans (run 6.1):
//!
//! 1. add a variant to [`Command`], holding everything the writer needs
//!    (paths, a job ID, a compiled rule set: anything costly to prepare is
//!    prepared on the caller's thread, as [`Command::ApplyRules`] compiles
//!    its rules there);
//! 2. say in [`CommandQueue::take`] whether a later command replaces an
//!    earlier one (only the latest rules count) or each one runs;
//! 3. handle it in `Writer::run_commands`. A long job should do one chunk
//!    and queue the next ([`CommandQueue::push`] from the writer is fine):
//!    before a command queued meanwhile runs, the writer applies the
//!    changes the source already holds, without waiting for more, or runs
//!    a due recovery step (`Writer::serve_between_chunks`), and other
//!    commands take their turn in the queue. Whatever a chunk changes in
//!    the index is published by the commit that follows it.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use fx_fs::{Exclusions, FolderRules};

/// One piece of work for the writer thread. See the module docs.
pub(crate) enum Command {
    /// Apply new folder rules in place (`Engine::set_folder_rules`).
    ApplyRules {
        /// The rules, as given.
        rules: FolderRules,
        /// `rules` compiled on the caller's thread.
        compiled: Arc<Exclusions>,
    },
    /// Read one folder again, as a `RescanSubtree` change would
    /// (`Engine::rescan_path`).
    RescanPath(PathBuf),
    /// A network folder's walk or visibility (runs 6.1 and 6.2): each one
    /// runs, in order; a walk's chunks are published together when several
    /// wait.
    Network(crate::writer::NetworkCommand),
}

/// The queue between the engine handle and the writer thread.
#[derive(Default)]
pub(crate) struct CommandQueue {
    queue: Mutex<VecDeque<Command>>,
}

impl CommandQueue {
    /// Queues `command` behind the others.
    pub(crate) fn push(&self, command: Command) {
        self.lock().push_back(command);
    }

    /// Whether nothing is queued.
    pub(crate) fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// Whether new folder rules wait in the queue.
    pub(crate) fn has_rules(&self) -> bool {
        self.lock()
            .iter()
            .any(|c| matches!(c, Command::ApplyRules { .. }))
    }

    /// Takes every queued command, in order. Only the last
    /// [`Command::ApplyRules`] is kept, in its place: the rules it carries
    /// replace any given before.
    pub(crate) fn take(&self) -> Vec<Command> {
        let queued: Vec<Command> = self.lock().drain(..).collect();
        let last_rules = queued
            .iter()
            .rposition(|c| matches!(c, Command::ApplyRules { .. }));
        queued
            .into_iter()
            .enumerate()
            .filter(|(i, c)| !matches!(c, Command::ApplyRules { .. }) || Some(*i) == last_rules)
            .map(|(_, c)| c)
            .collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<Command>> {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(pattern: &str) -> Command {
        let rules = FolderRules {
            patterns: vec![pattern.to_string()],
            ..FolderRules::default()
        };
        let compiled = Arc::new(rules.compile().expect("valid"));
        Command::ApplyRules { rules, compiled }
    }

    #[test]
    fn only_the_latest_rules_are_applied_and_rescans_keep_their_order() {
        let q = CommandQueue::default();
        q.push(rules("a"));
        q.push(Command::RescanPath("/x".into()));
        q.push(rules("b"));
        q.push(Command::RescanPath("/y".into()));
        let taken = q.take();
        assert!(q.is_empty());
        let shape: Vec<String> = taken
            .iter()
            .map(|c| match c {
                Command::ApplyRules { rules, .. } => format!("rules {}", rules.patterns[0]),
                Command::RescanPath(p) => format!("rescan {}", p.display()),
                Command::Network(_) => "network".to_string(),
            })
            .collect();
        assert_eq!(shape, ["rescan /x", "rules b", "rescan /y"]);
    }

    #[test]
    fn has_rules_sees_only_queued_rules() {
        let q = CommandQueue::default();
        assert!(!q.has_rules());
        q.push(Command::RescanPath("/x".into()));
        assert!(!q.has_rules());
        q.push(rules("a"));
        assert!(q.has_rules());
        q.take();
        assert!(!q.has_rules());
    }
}
