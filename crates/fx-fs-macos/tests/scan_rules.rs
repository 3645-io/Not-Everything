//! The macOS walker with folder rules (run 2.29): it reaches a folder added
//! back inside a left-out one by reading only the folders on the path down
//! to it, prunes what the patterns match, and reports what they pruned.
//!
//! Tests only ever create and remove their own temporary directory.

#![cfg(target_os = "macos")]

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fx_fs::{Exclusions, FolderRules, VolumeEnumerator};
use fx_fs_macos::enumerator::MacScanner;
use fx_fs_macos::scan::{ScanOptions, relative_path, scan, scan_with_rules};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> TempDir {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "fx-scan-rules-{tag}-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).expect("create unique temp dir");
        let path = fs::canonicalize(&path).expect("canonicalize temp dir");
        TempDir { path }
    }

    fn mkdir(&self, rel: &str) {
        fs::create_dir_all(self.path.join(rel)).expect("mkdir");
    }

    fn touch(&self, rel: &str) {
        let p = self.path.join(rel);
        fs::create_dir_all(p.parent().unwrap()).expect("mkdir parent");
        fs::write(p, b"x").expect("write file");
    }

    fn abs(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        for entry in walk(&self.path) {
            let _ = fs::set_permissions(&entry, fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![dir.to_path_buf()];
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                out.extend(walk(&e.path()));
            }
        }
    }
    out
}

fn rules(t: &TempDir, left_out: &[&str], added_back: &[&str], patterns: &[&str]) -> Exclusions {
    FolderRules {
        left_out: left_out.iter().map(|p| t.abs(p)).collect(),
        added_back: added_back.iter().map(|p| t.abs(p)).collect(),
        patterns: patterns.iter().map(|s| s.to_string()).collect(),
    }
    .compile()
    .expect("rules compile")
}

fn opts(threads: usize) -> ScanOptions {
    ScanOptions {
        threads,
        ..ScanOptions::default()
    }
}

/// The relative paths a scan with `rules` emits.
fn emitted(t: &TempDir, threads: usize, ex: &Exclusions) -> BTreeSet<String> {
    let result = scan_with_rules(&t.path, &opts(threads), ex).expect("scan");
    let entries = result.entries.expect("collected");
    (0..entries.len())
        .map(|i| relative_path(&entries, i).to_string_lossy().into_owned())
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn an_added_back_folder_is_reached_reading_only_the_folders_on_its_path() {
    let t = TempDir::new("added-back");
    t.touch("keep/a.txt");
    t.touch("Library/prefs.plist");
    t.touch("Library/Caches/big/blob.bin");
    t.touch("Library/x/other/deep/file.bin");
    t.touch("Library/x/y/notes.txt");
    t.touch("Library/x/y/Keep Me/doc.txt");
    t.touch("Library/x/y/Keep Me/sub/more.txt");
    // A folder off the path that can't be opened: opening it would count
    // an error.
    t.mkdir("Library/Locked/inner");
    fs::set_permissions(t.abs("Library/Locked"), fs::Permissions::from_mode(0o000)).unwrap();

    let ex = rules(&t, &["Library"], &["Library/x/y/Keep Me"], &[]);
    for threads in [1, 4] {
        let result = scan_with_rules(&t.path, &opts(threads), &ex).expect("scan");
        assert_eq!(result.stats.errors, 0, "a folder off the path was opened");
        // The root, keep, Library, x, y, Keep Me and sub: nothing else.
        assert_eq!(result.stats.dirs_read, 7, "threads {threads}");
        assert_eq!(
            emitted(&t, threads, &ex),
            set(&[
                "keep",
                "keep/a.txt",
                "Library",
                "Library/x",
                "Library/x/y",
                "Library/x/y/Keep Me",
                "Library/x/y/Keep Me/doc.txt",
                "Library/x/y/Keep Me/sub",
                "Library/x/y/Keep Me/sub/more.txt",
            ])
        );
        assert!(result.pruned.is_empty(), "folder rules prune nothing");
    }
}

#[test]
fn patterns_prune_and_the_scan_reports_the_top_pruned_entries() {
    let t = TempDir::new("patterns");
    t.touch("app/index.js");
    t.touch("app/node_modules/dep/index.js");
    t.touch("app/node_modules/dep/node_modules/inner/x.js");
    t.touch("app/.git/HEAD");
    t.touch("app/build/out.o");
    t.touch("app/src/build");
    t.touch("app/src/mod.py");
    t.touch("app/src/mod.pyc");
    t.touch("app/src/MOD2.PYC");
    let ex = rules(&t, &[], &[], &["node_modules", ".git", "build/", "*.pyc"]);
    for threads in [1, 4] {
        let result = scan_with_rules(&t.path, &opts(threads), &ex).expect("scan");
        let pruned: BTreeSet<(PathBuf, bool)> = result.pruned.iter().cloned().collect();
        assert_eq!(
            pruned,
            [
                (t.abs("app/node_modules"), true),
                (t.abs("app/.git"), true),
                (t.abs("app/build"), true),
                (t.abs("app/src/mod.pyc"), false),
                (t.abs("app/src/MOD2.PYC"), false),
            ]
            .into_iter()
            .collect(),
            "threads {threads}"
        );
        assert_eq!(
            emitted(&t, threads, &ex),
            set(&[
                "app",
                "app/index.js",
                "app/src",
                "app/src/build",
                "app/src/mod.py"
            ])
        );
    }
}

#[test]
fn the_scanner_walks_with_the_rules_it_is_given() {
    let t = TempDir::new("enumerator");
    t.touch("a/node_modules/x.js");
    t.touch("a/b.txt");
    let scanner = MacScanner::new(ScanOptions::default());
    let ex = rules(&t, &[], &[], &["node_modules"]);
    let mut names = BTreeSet::new();
    let mut pruned = Vec::new();
    scanner
        .enumerate_with_rules(
            &t.path,
            &ex,
            &mut |e| {
                names.insert(e.name);
            },
            &mut |p, is_dir| pruned.push((p.to_path_buf(), is_dir)),
        )
        .expect("walk");
    assert_eq!(names, set(&["a", "b.txt"]));
    assert_eq!(pruned, [(t.abs("a/node_modules"), true)]);

    // New rules take effect on the next walk: nothing is cached.
    let none = FolderRules::default().compile().unwrap();
    let mut all = BTreeSet::new();
    scanner
        .enumerate_with_rules(
            &t.path,
            &none,
            &mut |e| {
                all.insert(e.name);
            },
            &mut |_, _| panic!("nothing is pruned"),
        )
        .expect("walk");
    assert_eq!(all, set(&["a", "b.txt", "node_modules", "x.js"]));
}

#[test]
fn no_rules_walk_like_a_plain_scan() {
    let t = TempDir::new("no-rules");
    t.touch("a/b/c.txt");
    t.touch("d.txt");
    let none = FolderRules::default().compile().unwrap();
    let plain = scan(&t.path, &opts(1)).expect("scan");
    let ruled = scan_with_rules(&t.path, &opts(1), &none).expect("scan");
    let mut a = plain.stats.clone();
    let mut b = ruled.stats.clone();
    a.elapsed = Default::default();
    b.elapsed = Default::default();
    assert_eq!(a, b);
    assert_eq!(plain.stats.dirs_read, 3);
}
