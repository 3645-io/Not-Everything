//! Folder rules end to end on macOS (run 2.29): the engine with the real
//! scanner, path stat and FSEvents source keeps a left-out folder and the
//! names a pattern matches out of the index, brings an added-back folder
//! in through its path, keeps new files a pattern matches out as they are
//! made, and brings a dropped pattern's entries back.
//!
//! The test only creates and removes its own temporary folder.

#![cfg(target_os = "macos")]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fx_engine::{Engine, EngineConfig, EngineSnapshot};
use fx_fs::FolderRules;
use fx_fs_macos::enumerator::MacScanner;
use fx_fs_macos::fsevents::source::FsEventsSource;
use fx_fs_macos::fsevents::stream::StreamConfig;
use fx_fs_macos::path_stat::MacPathStat;
use fx_fs_macos::scan::ScanOptions;
use fx_index::Index;

/// Far above what a quiet Mac needs, so a loaded machine or a debug build
/// does not fail the test.
const LIMIT: Duration = Duration::from_secs(30);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "fx-engine-macos-rules-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("scratch folder");
        // Canonical, as FSEvents reports `/private/var/...`.
        TempDir(fs::canonicalize(&dir).expect("canonical"))
    }

    fn touch(&self, rel: &str) {
        let p = self.0.join(rel);
        fs::create_dir_all(p.parent().unwrap()).expect("folders");
        fs::write(p, b"x").expect("file");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Every indexed path below the root, relative to it.
fn paths(snap: &EngineSnapshot) -> BTreeSet<String> {
    let idx = snap.index();
    idx.live_ids()
        .filter_map(|id| {
            let mut names = Vec::new();
            let mut cur = id;
            loop {
                let p = idx.parent(cur);
                if p.is_none() || p == cur {
                    break;
                }
                names.push(idx.name(cur).to_string());
                cur = p;
            }
            names.reverse();
            (!names.is_empty()).then(|| names.join("/"))
        })
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn wait_for_paths(engine: &Engine, want: &BTreeSet<String>, what: &str) {
    let end = Instant::now() + LIMIT;
    loop {
        let got = paths(&engine.snapshot());
        if got == *want {
            return;
        }
        assert!(
            Instant::now() < end,
            "timed out waiting for {what}: got {got:?}, want {want:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn rules(root: &Path, left_out: &[&str], added_back: &[&str], patterns: &[&str]) -> FolderRules {
    FolderRules {
        left_out: left_out.iter().map(|p| root.join(p)).collect(),
        added_back: added_back.iter().map(|p| root.join(p)).collect(),
        patterns: patterns.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn folder_rules_apply_in_place_with_the_real_scanner_and_events() {
    let t = TempDir::new();
    let root = &t.0;
    t.touch("a/main.js");
    t.touch("a/node_modules/dep/index.js");
    t.touch("Library/prefs.plist");
    t.touch("Library/x/Keep/doc.txt");
    t.touch("Library/x/other/o.bin");

    let mut stream = StreamConfig::new(root.to_path_buf());
    stream.path_filter = Some(root.to_path_buf());
    stream.no_defer = true;
    let config = EngineConfig::new(root)
        .with_batch_window(Duration::from_millis(50))
        .with_folder_rules(rules(root, &["Library"], &[], &["node_modules"]));
    let engine = Engine::start(
        Index::new(),
        config,
        FsEventsSource::new(stream),
        MacPathStat::new(),
        MacScanner::new(ScanOptions::default()),
    )
    .expect("engine");
    wait_for_paths(&engine, &set(&["a", "a/main.js"]), "the first scan");

    // Added back inside the left-out folder: only its path comes with it.
    engine
        .set_folder_rules(rules(
            root,
            &["Library"],
            &["Library/x/Keep"],
            &["node_modules"],
        ))
        .expect("valid rules");
    let with_keep = set(&[
        "a",
        "a/main.js",
        "Library",
        "Library/x",
        "Library/x/Keep",
        "Library/x/Keep/doc.txt",
    ]);
    wait_for_paths(&engine, &with_keep, "the added-back folder");

    // New files: a pattern's stay out, others come in.
    t.touch("a/node_modules/new/x.js");
    t.touch("a/b.js");
    t.touch("Library/later.txt");
    t.touch("Library/x/Keep/new.txt");
    let mut want = with_keep.clone();
    want.insert("a/b.js".into());
    want.insert("Library/x/Keep/new.txt".into());
    wait_for_paths(&engine, &want, "the new files under the rules");

    // Dropping the pattern brings node_modules back, new files included.
    engine
        .set_folder_rules(rules(root, &["Library"], &["Library/x/Keep"], &[]))
        .expect("valid rules");
    for p in [
        "a/node_modules",
        "a/node_modules/dep",
        "a/node_modules/dep/index.js",
        "a/node_modules/new",
        "a/node_modules/new/x.js",
    ] {
        want.insert(p.into());
    }
    wait_for_paths(&engine, &want, "node_modules back");
    engine.shutdown();
}
