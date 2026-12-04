//! The writer never stats a network path (macOS only; runs 6.1 and 6.2).
//!
//! `MacPathStat` refuses a path on a network mount without a system call
//! on it, and the writer, told a change there, leaves the index as it is:
//! a share that stopped answering can't stall it, and what a share holds
//! is the network walker's to change. Here a local folder stands in for
//! the share (`MacPathStat::with_network_mounts`): its files are deleted
//! on disk, the writer is told, and they stay in the index, while the same
//! change next to it, outside the share, is applied.

#![cfg(target_os = "macos")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{FakeSource, wait_for};
use fx_engine::{Engine, EngineConfig, EngineSnapshot};
use fx_fs_macos::enumerator::MacScanner;
use fx_fs_macos::path_stat::MacPathStat;
use fx_fs_macos::scan::ScanOptions;
use fx_index::Index;
use fx_model::{Change, StartOutcome};
use fx_testkit::disk_image::Scratch;

fn names(snap: &EngineSnapshot) -> Vec<String> {
    let idx: &fx_index::Snapshot = snap.index();
    idx.live_ids().map(|id| idx.name(id).to_string()).collect()
}

fn has(snap: &EngineSnapshot, name: &str) -> bool {
    names(snap).iter().any(|n| n == name)
}

#[test]
fn the_writer_leaves_a_share_alone_and_applies_the_rest() {
    let scratch = Scratch::new("netguard-engine").unwrap();
    let root: PathBuf = scratch.path().to_path_buf();
    let share = root.join("Media");
    let local = root.join("Documents");
    fs::create_dir_all(share.join("Movies")).unwrap();
    fs::create_dir_all(&local).unwrap();
    fs::write(share.join("Movies").join("share-film.mkv"), b"x").unwrap();
    fs::write(share.join("share-notes.txt"), b"x").unwrap();
    fs::write(local.join("local-notes.txt"), b"x").unwrap();

    let source = FakeSource::new(StartOutcome::Resumed);
    let stat = MacPathStat::with_network_mounts(vec![share.clone()]);
    let scanner = MacScanner::new(ScanOptions {
        threads: 1,
        ..ScanOptions::default()
    });
    let config = EngineConfig::new(&root).with_batch_window(std::time::Duration::from_millis(50));
    let engine = Engine::start(Index::new(), config, source.clone(), stat, scanner).unwrap();
    // The first scan (here the local scanner lists the stand-in share
    // too; on a Mac it would be the network walker's).
    wait_for(&engine, "the first scan", |s| {
        has(s, "share-film.mkv") && has(s, "local-notes.txt")
    });

    fs::remove_file(share.join("Movies").join("share-film.mkv")).unwrap();
    fs::remove_file(share.join("share-notes.txt")).unwrap();
    fs::remove_file(local.join("local-notes.txt")).unwrap();
    let path = |p: &Path| Change::CheckPath(p.to_path_buf());
    source.push(vec![
        path(&share.join("Movies").join("share-film.mkv")),
        path(&share.join("share-notes.txt")),
        Change::RescanSubtree(share.join("Movies")),
        Change::RescanSubtree(share.clone()),
        path(&local.join("local-notes.txt")),
    ]);
    let snap = wait_for(&engine, "the local change applied", |s| {
        !has(s, "local-notes.txt")
    });
    assert!(has(&snap, "share-film.mkv"), "{:?}", names(&snap));
    assert!(has(&snap, "share-notes.txt"));
    drop(snap);
    engine.shutdown();
}
