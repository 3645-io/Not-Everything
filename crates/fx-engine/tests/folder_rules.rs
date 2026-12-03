//! Folder rules applied in place (run 2.29): leaving folders out, adding
//! folders back inside them and leaving names out by pattern take effect
//! on the running engine without a full re-index, and a relaunch with
//! other rules applies only the difference.
//!
//! API under test:
//! - `EngineConfig::with_folder_rules(fx_fs::FolderRules)`: the rules the
//!   engine starts with;
//! - `Engine::set_folder_rules(&self, FolderRules) -> Result<(),
//!   fx_fs::ExclusionError>`: hands new rules to the writer, which takes
//!   newly left-out entries out at once (no walk) and rescans only what
//!   the new rules bring back;
//! - `Engine::rescan_path(&self, path)`: the writer re-reads one folder;
//! - `Engine::rules_progress()` and `Engine::subscribe_rules()`:
//!   `RulesProgress::{Applying, LeavingOut { items }, AddingBack { done,
//!   total, items }, Done { removed, added }}`, `Applying` from the moment
//!   `set_folder_rules` returns (or the engine launches with other rules
//!   than the store's) until `Done` for the latest rules;
//! - `EngineSnapshot::folder_rules()`: the rules the published index
//!   follows, saved with the store and compared at the next launch.

mod common;

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::*;
use fx_engine::{Engine, EngineConfig, RulesProgress};
use fx_fs::{ExclusionError, FolderRules, VolumeEnumerator};
use fx_index::Index;
use fx_model::{Change, Entry, FileKey, StartOutcome};
use fx_store::MappedIndex;

/// The fake tree, recording every folder it is asked to walk.
#[derive(Clone)]
struct Counting {
    tree: FakeTree,
    walks: Arc<Mutex<Vec<PathBuf>>>,
}

impl VolumeEnumerator for Counting {
    fn enumerate(&self, root: &Path, sink: &mut dyn FnMut(Entry)) -> io::Result<()> {
        self.walks.lock().unwrap().push(root.to_path_buf());
        self.tree.enumerate(root, sink)
    }
}

impl Counting {
    fn new(tree: &FakeTree) -> Counting {
        Counting {
            tree: tree.clone(),
            walks: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// The folders walked since the last call, sorted.
    fn take(&self) -> Vec<PathBuf> {
        let mut walks = std::mem::take(&mut *self.walks.lock().unwrap());
        walks.sort();
        walks
    }
}

/// The fake tree, stopping in every walk of `folder` until the test lets
/// it go ([`Gate`]), so the test can look at the engine meanwhile.
struct Gated {
    tree: FakeTree,
    folder: PathBuf,
    reached: Mutex<Sender<()>>,
    release: Mutex<Receiver<()>>,
}

/// The test's end of a [`Gated`] scanner. Dropping it lets every walk go.
struct Gate {
    reached: Receiver<()>,
    release: Sender<()>,
}

impl Gate {
    /// Waits until the writer is inside the walk of the gated folder.
    fn wait_reached(&self) {
        self.reached
            .recv_timeout(WAIT)
            .expect("the writer walks the gated folder");
    }

    /// Lets the walk the writer is in go on.
    fn release(&self) {
        let _ = self.release.send(());
    }
}

fn gated(tree: &FakeTree, folder: &str) -> (Gated, Gate) {
    let (reached_tx, reached) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let scanner = Gated {
        tree: tree.clone(),
        folder: PathBuf::from(folder),
        reached: Mutex::new(reached_tx),
        release: Mutex::new(release_rx),
    };
    (scanner, Gate { reached, release })
}

impl VolumeEnumerator for Gated {
    fn enumerate(&self, root: &Path, sink: &mut dyn FnMut(Entry)) -> io::Result<()> {
        if root == self.folder {
            let _ = self.reached.lock().unwrap().send(());
            let _ = self.release.lock().unwrap().recv_timeout(WAIT);
        }
        self.tree.enumerate(root, sink)
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "fx-engine-rules-{name}-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create scratch dir");
        TempDir(dir)
    }

    fn store(&self) -> PathBuf {
        self.0.join("store").join("index.fxdb")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A project with two `node_modules` and a `Library` holding a folder to
/// add back.
fn sample_tree() -> FakeTree {
    let t = FakeTree::new();
    for d in [
        "/vol/a",
        "/vol/a/node_modules",
        "/vol/a/node_modules/dep",
        "/vol/b",
        "/vol/b/node_modules",
        "/vol/Library",
        "/vol/Library/Caches",
        "/vol/Library/x",
        "/vol/Library/x/Keep",
        "/vol/Library/x/other",
    ] {
        t.mkdir(d);
    }
    for f in [
        "/vol/a/x.txt",
        "/vol/a/node_modules/dep/i.js",
        "/vol/b/node_modules/q.js",
        "/vol/b/y.txt",
        "/vol/Library/prefs.plist",
        "/vol/Library/Caches/c.bin",
        "/vol/Library/x/Keep/doc.txt",
        "/vol/Library/x/other/o.bin",
    ] {
        t.touch(f, 1);
    }
    t
}

fn rules(left_out: &[&str], added_back: &[&str], patterns: &[&str]) -> FolderRules {
    FolderRules {
        left_out: left_out.iter().map(PathBuf::from).collect(),
        added_back: added_back.iter().map(PathBuf::from).collect(),
        patterns: patterns.iter().map(|s| s.to_string()).collect(),
    }
}

/// The tree's entries whose path relative to the root passes `keep` (the
/// root itself always stays).
fn expected(tree: &FakeTree, keep: impl Fn(&str) -> bool) -> HashMap<FileKey, Entry> {
    let all = tree.entries();
    let rel = |e: &Entry| {
        let mut names = Vec::new();
        let mut cur = e;
        while let Some(p) = cur.parent.filter(|&p| p != cur.key) {
            names.push(cur.name.clone());
            match all.get(&p) {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        names.reverse();
        names.join("/")
    };
    all.iter()
        .filter(|(_, e)| {
            let r = rel(e);
            r.is_empty() || keep(&r)
        })
        .map(|(k, e)| (*k, e.clone()))
        .collect()
}

fn under(rel: &str, folder: &str) -> bool {
    rel == folder || rel.starts_with(&format!("{folder}/"))
}

/// Waits until the published entries are `want`.
fn wait_for_entries(engine: &Engine, want: &HashMap<FileKey, Entry>, what: &str) {
    wait_for(engine, what, |s| snapshot_entries(s) == *want);
}

/// Progress reports until the first `Done`.
fn until_done(rx: &Receiver<RulesProgress>) -> Vec<RulesProgress> {
    let mut seen = Vec::new();
    loop {
        let p = rx.recv_timeout(WAIT).expect("a progress report");
        let done = matches!(p, RulesProgress::Done { .. });
        seen.push(p);
        if done {
            return seen;
        }
    }
}

fn store_config(path: &Path) -> EngineConfig {
    config()
        .with_store_path(path)
        .with_checkpoint_idle(Duration::from_secs(3600))
}

#[test]
fn a_new_exclusion_takes_entries_out_without_a_walk() {
    let tree = sample_tree();
    let source = FakeSource::new(StartOutcome::Resumed);
    let scanner = Counting::new(&tree);
    let engine = Engine::start(
        tree.build_index(),
        config(),
        source.clone(),
        tree.clone(),
        scanner.clone(),
    )
    .expect("engine starts");
    wait_for_tree(&engine, &tree, "the index as built");
    assert_eq!(
        engine.rules_progress(),
        RulesProgress::Done {
            removed: 0,
            added: 0
        }
    );
    let progress = engine.subscribe_rules();

    let new = rules(&["/vol/Library"], &[], &["node_modules"]);
    engine.set_folder_rules(new.clone()).expect("valid rules");
    let want = expected(&tree, |r| {
        !under(r, "Library") && !r.split('/').any(|n| n == "node_modules")
    });
    let removed = tree.entries().len() - want.len();
    assert_eq!(removed, 14);
    wait_for_entries(&engine, &want, "the left-out entries gone");
    let snap = wait_for(&engine, "the new rules published", |s| {
        s.folder_rules().same_as(&new)
    });
    assert_orders_match(&snap);
    assert!(scanner.take().is_empty(), "leaving out walks nothing");

    let seen = until_done(&progress);
    assert_eq!(seen.first(), Some(&RulesProgress::Applying), "{seen:?}");
    assert!(
        seen.contains(&RulesProgress::LeavingOut { items: removed }),
        "{seen:?}"
    );
    assert_eq!(
        seen.last(),
        Some(&RulesProgress::Done { removed, added: 0 })
    );
    assert_eq!(
        engine.rules_progress(),
        RulesProgress::Done { removed, added: 0 }
    );
}

#[test]
fn an_added_back_folder_comes_back_through_its_path_only() {
    let tree = sample_tree();
    let source = FakeSource::new(StartOutcome::Resumed);
    let scanner = Counting::new(&tree);
    let engine = Engine::start(
        Index::new(),
        config().with_folder_rules(rules(&["/vol/Library"], &[], &[])),
        source.clone(),
        tree.clone(),
        scanner.clone(),
    )
    .expect("engine starts");
    let without = expected(&tree, |r| !under(r, "Library"));
    wait_for_entries(&engine, &without, "the first scan without Library");
    assert_eq!(scanner.take(), [PathBuf::from("/vol")]);

    engine
        .set_folder_rules(rules(&["/vol/Library"], &["/vol/Library/x/Keep"], &[]))
        .expect("valid rules");
    let with_keep = expected(&tree, |r| {
        !under(r, "Library")
            || [
                "Library",
                "Library/x",
                "Library/x/Keep",
                "Library/x/Keep/doc.txt",
            ]
            .contains(&r)
    });
    wait_for_entries(&engine, &with_keep, "the added-back folder and its path");
    assert_orders_match(&engine.snapshot());
    // One walk, of the first folder on the way that is not indexed; the
    // rules keep it to the path down to the added-back folder.
    assert_eq!(scanner.take(), [PathBuf::from("/vol/Library")]);

    // Taking the folder off the list leaves it out again, with no walk.
    engine
        .set_folder_rules(rules(&["/vol/Library"], &[], &[]))
        .expect("valid rules");
    wait_for_entries(&engine, &without, "the added-back folder left out again");
    assert!(scanner.take().is_empty());
}

#[test]
fn removing_a_pattern_rescans_only_the_folders_it_pruned() {
    let tree = sample_tree();
    let source = FakeSource::new(StartOutcome::Resumed);
    let scanner = Counting::new(&tree);
    let engine = Engine::start(
        Index::new(),
        config().with_folder_rules(rules(&[], &[], &["node_modules"])),
        source.clone(),
        tree.clone(),
        scanner.clone(),
    )
    .expect("engine starts");
    let without = expected(&tree, |r| !r.split('/').any(|n| n == "node_modules"));
    wait_for_entries(&engine, &without, "the first scan without node_modules");
    assert_eq!(scanner.take(), [PathBuf::from("/vol")]);

    let progress = engine.subscribe_rules();
    engine
        .set_folder_rules(FolderRules::default())
        .expect("valid rules");
    wait_for_tree(&engine, &tree, "node_modules back");
    assert_eq!(
        scanner.take(),
        [
            PathBuf::from("/vol/a/node_modules"),
            PathBuf::from("/vol/b/node_modules")
        ]
    );
    let seen = until_done(&progress);
    // The items found so far, after each folder: `a`'s holds three.
    for report in [
        RulesProgress::AddingBack {
            done: 0,
            total: 2,
            items: 0,
        },
        RulesProgress::AddingBack {
            done: 1,
            total: 2,
            items: 3,
        },
    ] {
        assert!(seen.contains(&report), "{seen:?}");
    }
    assert_eq!(
        seen.last(),
        Some(&RulesProgress::Done {
            removed: 0,
            added: 5
        })
    );
    assert_orders_match(&engine.snapshot());
}

#[test]
fn a_live_change_a_pattern_matches_stays_out() {
    let tree = sample_tree();
    let source = FakeSource::new(StartOutcome::Resumed);
    let scanner = Counting::new(&tree);
    let engine = Engine::start(
        Index::new(),
        config().with_folder_rules(rules(&[], &[], &["*.tmp", "build/"])),
        source.clone(),
        tree.clone(),
        scanner.clone(),
    )
    .expect("engine starts");
    wait_for_tree(&engine, &tree, "the first scan");
    scanner.take();

    tree.mkdir("/vol/a/build");
    tree.touch("/vol/a/build/o.o", 1);
    tree.touch("/vol/a/new.tmp", 1);
    tree.touch("/vol/a/ok.txt", 1);
    tree.mkdir("/vol/c");
    // A file named like a folder-only pattern stays in.
    tree.touch("/vol/c/build", 1);
    tree.touch("/vol/c/x.TMP", 1);
    source.push(vec![
        check("/vol/a/build"),
        check("/vol/a/build/o.o"),
        check("/vol/a/new.tmp"),
        check("/vol/a/ok.txt"),
        Change::RescanSubtree("/vol/c".into()),
    ]);
    let want = expected(&tree, |r| {
        !r.to_lowercase().ends_with(".tmp") && !under(r, "a/build")
    });
    wait_for_entries(&engine, &want, "the new entries, patterns left out");
    assert_orders_match(&engine.snapshot());

    // What the live changes pruned is remembered: dropping the pattern
    // brings the files back without a walk.
    scanner.take();
    engine
        .set_folder_rules(rules(&[], &[], &["build/"]))
        .expect("valid rules");
    let want = expected(&tree, |r| !under(r, "a/build"));
    wait_for_entries(&engine, &want, "the .tmp files back");
    assert!(scanner.take().is_empty(), "files come back without a walk");
}

#[test]
fn a_full_rescan_keeps_to_the_rules() {
    let tree = sample_tree();
    let source = FakeSource::new(StartOutcome::Resumed);
    let scanner = Counting::new(&tree);
    // An index built without rules, started with rules: the difference is
    // applied at once.
    let engine = Engine::start(
        tree.build_index(),
        config().with_folder_rules(rules(
            &["/vol/Library"],
            &["/vol/Library/x/Keep"],
            &["node_modules"],
        )),
        source.clone(),
        tree.clone(),
        scanner.clone(),
    )
    .expect("engine starts");
    let want = expected(&tree, |r| {
        let kept_path = [
            "Library",
            "Library/x",
            "Library/x/Keep",
            "Library/x/Keep/doc.txt",
        ]
        .contains(&r);
        (!under(r, "Library") || kept_path) && !r.split('/').any(|n| n == "node_modules")
    });
    wait_for_entries(&engine, &want, "the rules applied at the start");
    assert!(scanner.take().is_empty(), "applied without a walk");

    source.push(vec![Change::RescanVolume]);
    wait_for(&engine, "a full rescan", |_| !scanner.take().is_empty());
    engine.rescan_path("/vol/a");
    thread_wait();
    wait_for_entries(&engine, &want, "the same entries after a full rescan");
    assert_orders_match(&engine.snapshot());
}

#[test]
fn a_change_of_rules_reports_applying_at_once_and_done_only_for_the_latest() {
    let tree = sample_tree();
    let source = FakeSource::new(StartOutcome::Resumed);
    let (scanner, gate) = gated(&tree, "/vol/Library");
    let engine = Engine::start(
        Index::new(),
        config().with_folder_rules(rules(&["/vol/Library"], &[], &[])),
        source.clone(),
        tree.clone(),
        scanner,
    )
    .expect("engine starts");
    let without = expected(&tree, |r| !under(r, "Library"));
    wait_for_entries(&engine, &without, "the first scan without Library");
    let progress = engine.subscribe_rules();

    // Reported before `set_folder_rules` returns, not when the writer
    // takes the rules.
    engine
        .set_folder_rules(FolderRules::default())
        .expect("valid rules");
    let now = engine.rules_progress();
    assert!(!matches!(now, RulesProgress::Done { .. }), "{now:?}");

    // The writer walks `Library` back in; newer rules come meanwhile.
    gate.wait_reached();
    assert_eq!(
        engine.rules_progress(),
        RulesProgress::AddingBack {
            done: 0,
            total: 1,
            items: 0
        }
    );
    let latest = rules(&[], &[], &["*.plist"]);
    engine
        .set_folder_rules(latest.clone())
        .expect("valid rules");
    assert_eq!(engine.rules_progress(), RulesProgress::Applying);
    gate.release();

    // No `Done` for the rules the newer ones replaced.
    let seen = until_done(&progress);
    assert!(
        seen.contains(&RulesProgress::AddingBack {
            done: 0,
            total: 1,
            items: 0
        }),
        "{seen:?}"
    );
    assert_eq!(
        seen.last(),
        Some(&RulesProgress::Done {
            removed: 1,
            added: 0
        }),
        "{seen:?}"
    );
    let want = expected(&tree, |r| !r.ends_with(".plist"));
    wait_for_entries(&engine, &want, "the latest rules applied");
    let snap = wait_for(&engine, "the latest rules published", |s| {
        s.folder_rules().same_as(&latest)
    });
    assert_orders_match(&snap);
}

#[test]
fn a_launch_with_other_rules_reports_applying_until_they_are_applied() {
    let dir = TempDir::new("launch-progress");
    let store = dir.store();
    let tree = sample_tree();
    let left_out = rules(&["/vol/Library"], &[], &[]);
    {
        let source = FakeSource::new(StartOutcome::Resumed);
        let engine = Engine::open(
            store_config(&store).with_folder_rules(left_out.clone()),
            source,
            tree.clone(),
            tree.clone(),
        )
        .expect("engine opens");
        let without = expected(&tree, |r| !under(r, "Library"));
        wait_for_entries(&engine, &without, "the first scan");
        wait_for(&engine, "the rules published", |s| {
            s.folder_rules().same_as(&left_out)
        });
        engine.close().expect("saved");
    }

    // Without rules now: `Library` comes back, and until it has, the
    // progress never says `Done`.
    let (scanner, gate) = gated(&tree, "/vol/Library");
    let source = FakeSource::new(StartOutcome::Resumed);
    let engine =
        Engine::open(store_config(&store), source, tree.clone(), scanner).expect("engine opens");
    let now = engine.rules_progress();
    assert!(!matches!(now, RulesProgress::Done { .. }), "{now:?}");
    gate.wait_reached();
    assert_eq!(
        engine.rules_progress(),
        RulesProgress::AddingBack {
            done: 0,
            total: 1,
            items: 0
        }
    );
    let progress = engine.subscribe_rules();
    gate.release();
    let added = tree.entries().len() - expected(&tree, |r| !under(r, "Library")).len();
    assert_eq!(
        until_done(&progress).last(),
        Some(&RulesProgress::Done { removed: 0, added })
    );
    wait_for_tree(&engine, &tree, "Library back");
}

/// Lets the writer take a queued command.
fn thread_wait() {
    std::thread::sleep(Duration::from_millis(200));
}

#[test]
fn rescan_path_reads_a_folder_again() {
    let tree = sample_tree();
    let source = FakeSource::new(StartOutcome::Resumed);
    let engine = start(&tree, &source, tree.build_index(), config());
    wait_for_tree(&engine, &tree, "the index as built");
    // Changed with no event for it.
    tree.touch("/vol/a/late.txt", 3);
    tree.remove("/vol/b/y.txt");
    engine.rescan_path("/vol/a");
    engine.rescan_path(PathBuf::from("/vol/b"));
    wait_for_tree(&engine, &tree, "the folders read again");
    assert_orders_match(&engine.snapshot());
}

#[test]
fn invalid_rules_are_refused() {
    let tree = sample_tree();
    let source = FakeSource::new(StartOutcome::Resumed);
    let engine = start(&tree, &source, tree.build_index(), config());
    let err = engine
        .set_folder_rules(rules(&[], &[], &["!keep"]))
        .expect_err("a negated pattern");
    assert!(
        matches!(err, ExclusionError::InvalidPattern { .. }),
        "{err:?}"
    );
    let err = Engine::start(
        Index::new(),
        config().with_folder_rules(rules(&[], &[], &["*"])),
        source.clone(),
        tree.clone(),
        tree.clone(),
    )
    .expect_err("a pattern matching everything");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn a_relaunch_with_other_rules_applies_the_difference() {
    let dir = TempDir::new("relaunch");
    let store = dir.store();
    let tree = sample_tree();
    let first = rules(&[], &[], &["node_modules"]);
    {
        let source = FakeSource::new(StartOutcome::Resumed);
        let engine = Engine::open(
            store_config(&store).with_folder_rules(first.clone()),
            source,
            tree.clone(),
            tree.clone(),
        )
        .expect("engine opens");
        let want = expected(&tree, |r| !r.split('/').any(|n| n == "node_modules"));
        wait_for_entries(&engine, &want, "the first scan");
        wait_for(&engine, "the rules published", |s| {
            s.folder_rules().same_as(&first)
        });
        engine.close().expect("saved");
    }
    let mapped = MappedIndex::open(&store).expect("store");
    assert!(mapped.blob(1).is_some(), "the rules are saved");
    assert!(mapped.blob(2).is_some(), "so are the pruned folders");
    drop(mapped);

    // Other rules: `b` left out, `node_modules` no longer.
    let second = rules(&["/vol/b"], &[], &[]);
    let scanner = Counting::new(&tree);
    {
        let source = FakeSource::new(StartOutcome::Resumed);
        let engine = Engine::open(
            store_config(&store).with_folder_rules(second.clone()),
            source,
            tree.clone(),
            scanner.clone(),
        )
        .expect("engine opens");
        let want = expected(&tree, |r| !under(r, "b"));
        wait_for_entries(&engine, &want, "the difference applied");
        wait_for(&engine, "the new rules published", |s| {
            s.folder_rules().same_as(&second)
        });
        // Only the folder the old pattern pruned outside `b`.
        assert_eq!(scanner.take(), [PathBuf::from("/vol/a/node_modules")]);
        engine.close().expect("saved");
    }

    // The same rules again: nothing to do.
    let source = FakeSource::new(StartOutcome::Resumed);
    let engine = Engine::open(
        store_config(&store).with_folder_rules(second.clone()),
        source,
        tree.clone(),
        scanner.clone(),
    )
    .expect("engine opens");
    assert_eq!(
        engine.rules_progress(),
        RulesProgress::Done {
            removed: 0,
            added: 0
        },
        "the rules the store was saved with"
    );
    let want = expected(&tree, |r| !under(r, "b"));
    wait_for_entries(&engine, &want, "the index as saved");
    thread_wait();
    assert!(scanner.take().is_empty());
}

#[test]
fn an_index_saved_without_rules_loads_as_before() {
    let dir = TempDir::new("no-rules");
    let store = dir.store();
    let tree = sample_tree();
    {
        let source = FakeSource::new(StartOutcome::Resumed);
        let engine = Engine::open(store_config(&store), source, tree.clone(), tree.clone())
            .expect("engine opens");
        wait_for_tree(&engine, &tree, "the first scan");
        assert_eq!(engine.snapshot().folder_rules(), &FolderRules::default());
        engine.close().expect("saved");
    }
    let mapped = MappedIndex::open(&store).expect("store");
    assert_eq!(mapped.blob(1), None, "no rules, no blob: the 0.6.0 file");
    assert_eq!(mapped.blob(2), None);
    drop(mapped);

    let scanner = Counting::new(&tree);
    {
        let source = FakeSource::new(StartOutcome::Resumed);
        let engine = Engine::open(store_config(&store), source, tree.clone(), scanner.clone())
            .expect("engine opens");
        wait_for_tree(&engine, &tree, "loaded as saved");
        thread_wait();
        assert!(scanner.take().is_empty());
        engine.close().expect("saved");
    }

    // Rules set since: applied to the loaded index, with no walk.
    let source = FakeSource::new(StartOutcome::Resumed);
    let engine = Engine::open(
        store_config(&store).with_folder_rules(rules(&[], &[], &["*.txt"])),
        source,
        tree.clone(),
        scanner.clone(),
    )
    .expect("engine opens");
    let want = expected(&tree, |r| !r.ends_with(".txt"));
    wait_for_entries(&engine, &want, "the pattern applied to the loaded index");
    assert!(scanner.take().is_empty());
}
