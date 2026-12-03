//! Tests for the network folder walker (`fx_fs_macos::network`, runs 6.1
//! and 6.2).
//!
//! Contract pinned here:
//! - `walk` lists a folder and everything below it through a `DirReader`
//!   (a trait, so these tests use doubles), parent before child, and hands
//!   the entries to its sink in chunks of at most `WalkOptions::chunk`.
//!   Entries directly in the folder hang off `WalkRoot::key`; every key
//!   is on `WalkRoot::volume` when given.
//! - Every read runs on one reader thread, not the caller's, set up by the
//!   reader before its first read (`DirReader::prepare_thread`; the double
//!   uses `BulkReader`'s, the background quality-of-service class).
//! - Every read runs under a watchdog: a read that takes longer than
//!   `WalkOptions::read_timeout` ends the walk as `WalkEnd::NotAnswering`
//!   within the limit, whatever the reader does; the walk never ends as
//!   finished then, so its caller keeps the folder's old entries. The
//!   stuck read is left behind and its `StuckRead` says when it returns.
//! - A share that goes away mid-walk ends it as `WalkEnd::Gone`, not as
//!   finished; a folder that can't be read while the share answers is
//!   reported in `WalkChunk::unread`, and the walk goes on.
//! - The cancel flag stops a walk (`WalkEnd::Stopped`), even during a read.
//! - `walk_with` takes a filter (the folder rules inside a share): an entry
//!   it refuses is neither handed on nor entered, so its folder is never
//!   read.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use fx_fs_macos::network::{
    DEFAULT_CHUNK, DEFAULT_READ_TIMEOUT, DirReader, ListedEntry, Listing, WalkChunk, WalkEnd,
    WalkOptions, WalkReport, WalkRoot, walk, walk_with,
};
use fx_model::{Entry, EntryKind, FileKey, VolumeId};

const SHARE_DEV: u32 = 0x3000_0007;
const VOLUME: VolumeId = VolumeId(0x7E00_0001);
const ROOT: &str = "/Volumes/Media";

/// A gate a hanging read waits at until the test opens it.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl Gate {
    fn wait(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.cv.wait(open).unwrap();
        }
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

/// An in-memory share: folders by path, each with its entries.
#[derive(Default)]
struct FakeShare {
    dirs: BTreeMap<PathBuf, Vec<ListedEntry>>,
    /// A read of this folder never returns (until the gate opens).
    hang_on: Option<PathBuf>,
    gate: Arc<Gate>,
    /// Every read takes this long.
    delay: Duration,
    /// After this many reads the share is gone: every read fails.
    vanish_after: Option<usize>,
    /// Reads of this folder fail with permission denied.
    denied: Option<PathBuf>,
    reads: AtomicUsize,
    /// The threads the reads ran on.
    threads: Mutex<Vec<ThreadId>>,
    /// Whether each read ran at the background class (macOS).
    background: Mutex<Vec<bool>>,
}

impl FakeShare {
    /// A share with `dirs` folders directly in the root, each with
    /// `files` files and one subfolder holding `files` more.
    fn tree(dirs: usize, files: usize) -> FakeShare {
        let mut share = FakeShare::default();
        let mut next_id = 100u64;
        let mut id = || {
            next_id += 1;
            next_id
        };
        let mut top = Vec::new();
        for d in 0..dirs {
            let dir = Path::new(ROOT).join(format!("dir{d}"));
            top.push(listed(&format!("dir{d}"), EntryKind::Dir, id()));
            let mut inside: Vec<ListedEntry> = (0..files)
                .map(|f| listed(&format!("file{f}.txt"), EntryKind::File, id()))
                .collect();
            inside.push(listed("sub", EntryKind::Dir, id()));
            let sub: Vec<ListedEntry> = (0..files)
                .map(|f| listed(&format!("deep{f}.mkv"), EntryKind::File, id()))
                .collect();
            share.dirs.insert(dir.join("sub"), sub);
            share.dirs.insert(dir, inside);
        }
        top.push(listed(".DS_Store", EntryKind::File, id()));
        share.dirs.insert(PathBuf::from(ROOT), top);
        share
    }

    fn total(&self) -> usize {
        self.dirs.values().map(Vec::len).sum()
    }
}

fn listed(name: &str, kind: EntryKind, file_id: u64) -> ListedEntry {
    ListedEntry {
        name: name.into(),
        kind,
        size: if kind == EntryKind::File {
            1000 + file_id
        } else {
            0
        },
        modified: 1_790_000_000,
        created: 1_780_000_000,
        file_id,
        flags: 0,
        enter: kind == EntryKind::Dir,
    }
}

impl DirReader for FakeShare {
    fn prepare_thread(&self) {
        #[cfg(target_os = "macos")]
        fx_fs_macos::network::BulkReader.prepare_thread();
    }

    fn list(&self, dir: &Path) -> io::Result<Listing> {
        let n = self.reads.fetch_add(1, Ordering::SeqCst);
        self.threads.lock().unwrap().push(thread::current().id());
        self.background.lock().unwrap().push(is_background());
        if !self.delay.is_zero() {
            thread::sleep(self.delay);
        }
        if self.hang_on.as_deref() == Some(dir) {
            self.gate.wait();
        }
        if self.vanish_after.is_some_and(|after| n >= after) {
            return Err(io::Error::from_raw_os_error(libc_enoent()));
        }
        if self.denied.as_deref() == Some(dir) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        match self.dirs.get(dir) {
            Some(entries) => Ok(Listing {
                dev: SHARE_DEV,
                entries: entries.clone(),
            }),
            None => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }
}

fn libc_enoent() -> i32 {
    2
}

#[cfg(target_os = "macos")]
fn is_background() -> bool {
    // QOS_CLASS_BACKGROUND (sys/qos.h).
    const BACKGROUND: u32 = 0x09;
    let mut class: u32 = 0;
    let mut priority: i32 = 0;
    unsafe extern "C" {
        fn pthread_self() -> usize;
        fn pthread_get_qos_class_np(thread: usize, class: *mut u32, priority: *mut i32) -> i32;
    }
    // SAFETY: both out-pointers point at live locals of the C types, and
    // `pthread_self` names the calling thread.
    let rc = unsafe { pthread_get_qos_class_np(pthread_self(), &raw mut class, &raw mut priority) };
    rc == 0 && class == BACKGROUND
}

#[cfg(not(target_os = "macos"))]
fn is_background() -> bool {
    true
}

fn root() -> WalkRoot {
    WalkRoot {
        path: PathBuf::from(ROOT),
        key: FileKey::new(VOLUME, 2),
        volume: Some(VOLUME),
    }
}

fn options(read_timeout: Duration, chunk: usize) -> WalkOptions {
    WalkOptions {
        read_timeout,
        chunk,
    }
}

/// Walks `share`, collecting every chunk.
fn run(
    share: Arc<FakeShare>,
    opts: &WalkOptions,
    cancel: &AtomicBool,
) -> (WalkReport, Vec<WalkChunk>) {
    let mut chunks = Vec::new();
    let report = walk(share, &root(), opts, cancel, &mut |c| chunks.push(c));
    (report, chunks)
}

fn entries(chunks: &[WalkChunk]) -> Vec<&Entry> {
    chunks.iter().flat_map(|c| c.entries.iter()).collect()
}

#[test]
fn the_defaults_are_thirty_seconds_and_a_few_thousand_entries() {
    assert_eq!(DEFAULT_READ_TIMEOUT, Duration::from_secs(30));
    assert!((2_000..=8_000).contains(&DEFAULT_CHUNK), "{DEFAULT_CHUNK}");
    let opts = WalkOptions::default();
    assert_eq!(opts.read_timeout, DEFAULT_READ_TIMEOUT);
    assert_eq!(opts.chunk, DEFAULT_CHUNK);
}

#[test]
fn walks_the_whole_folder_parent_before_child_in_chunks() {
    let share = Arc::new(FakeShare::tree(40, 120));
    let total = share.total();
    let (report, chunks) = run(
        Arc::clone(&share),
        &options(Duration::from_secs(5), 1_000),
        &AtomicBool::new(false),
    );
    assert!(matches!(report.end, WalkEnd::Finished), "{:?}", report.end);
    assert_eq!(report.entries, total as u64);
    assert_eq!(report.dirs_listed, 81);
    assert!(
        chunks
            .iter()
            .all(|c| !c.entries.is_empty() && c.entries.len() <= 1_000)
    );
    assert!(chunks.len() >= total / 1_000);
    assert!(chunks.iter().all(|c| c.unread.is_empty()));

    let all = entries(&chunks);
    assert_eq!(all.len(), total);
    let mut seen = std::collections::HashSet::new();
    seen.insert(root().key);
    for e in &all {
        assert_eq!(e.key.volume, VOLUME, "{}", e.name);
        let parent = e.parent.expect("every entry has a parent");
        assert!(seen.contains(&parent), "{} came before its parent", e.name);
        seen.insert(e.key);
    }
    let deep = all.iter().find(|e| e.name == "deep7.mkv").unwrap();
    assert_eq!(deep.kind, EntryKind::File);
    assert!(deep.size > 1000);
    let hidden = all.iter().find(|e| e.name == ".DS_Store").unwrap();
    assert!(hidden.flags.contains(fx_model::EntryFlags::HIDDEN));
}

#[test]
fn every_read_runs_on_one_background_thread() {
    let share = Arc::new(FakeShare::tree(5, 3));
    let (report, _) = run(
        Arc::clone(&share),
        &WalkOptions::default(),
        &AtomicBool::new(false),
    );
    assert!(matches!(report.end, WalkEnd::Finished));
    let threads = share.threads.lock().unwrap();
    assert!(threads.len() > 1);
    assert!(
        threads.iter().all(|t| *t == threads[0]),
        "one reader thread"
    );
    assert_ne!(
        threads[0],
        thread::current().id(),
        "not the caller's thread"
    );
    assert!(share.background.lock().unwrap().iter().all(|b| *b));
}

#[test]
fn without_a_volume_keys_use_the_share_device() {
    let share = Arc::new(FakeShare::tree(2, 2));
    let mut chunks = Vec::new();
    let target = WalkRoot {
        volume: None,
        ..root()
    };
    let report = walk(
        share,
        &target,
        &WalkOptions::default(),
        &AtomicBool::new(false),
        &mut |c| chunks.push(c),
    );
    assert!(matches!(report.end, WalkEnd::Finished));
    assert!(
        entries(&chunks)
            .iter()
            .all(|e| e.key.volume == VolumeId(SHARE_DEV))
    );
}

#[test]
fn a_read_that_never_returns_abandons_the_walk_within_the_limit() {
    let mut share = FakeShare::tree(10, 50);
    share.hang_on = Some(Path::new(ROOT).join("dir3"));
    let gate = Arc::clone(&share.gate);
    let share = Arc::new(share);
    let limit = Duration::from_millis(300);
    let started = Instant::now();
    let (report, chunks) = run(
        Arc::clone(&share),
        &options(limit, 100),
        &AtomicBool::new(false),
    );
    let took = started.elapsed();
    let WalkEnd::NotAnswering { dir, stuck } = &report.end else {
        panic!("expected NotAnswering, got {:?}", report.end);
    };
    assert_eq!(dir, &Path::new(ROOT).join("dir3"));
    assert!(took >= limit, "{took:?}");
    assert!(
        took < limit + Duration::from_secs(2),
        "abandoned within the limit: {took:?}"
    );
    // Entries listed before the stuck read were handed over; the walk
    // didn't finish, so its caller removes nothing.
    assert!(!entries(&chunks).is_empty());
    assert!((report.entries as usize) < share.total());
    assert!(!stuck.has_returned());
    // When the read returns at last, the token says so.
    gate.open();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !stuck.has_returned() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(stuck.has_returned());
}

#[test]
fn a_slow_share_inside_the_limit_finishes() {
    let mut share = FakeShare::tree(3, 10);
    share.delay = Duration::from_millis(20);
    let share = Arc::new(share);
    let (report, chunks) = run(
        Arc::clone(&share),
        &options(Duration::from_millis(500), DEFAULT_CHUNK),
        &AtomicBool::new(false),
    );
    assert!(matches!(report.end, WalkEnd::Finished), "{:?}", report.end);
    assert_eq!(entries(&chunks).len(), share.total());
    assert!(report.elapsed >= Duration::from_millis(20) * 7);
}

#[test]
fn a_slow_read_past_the_limit_is_not_answering_and_returns_later() {
    let mut share = FakeShare::tree(3, 10);
    share.delay = Duration::from_millis(400);
    let share = Arc::new(share);
    let started = Instant::now();
    let (report, chunks) = run(
        share,
        &options(Duration::from_millis(100), DEFAULT_CHUNK),
        &AtomicBool::new(false),
    );
    assert!(started.elapsed() < Duration::from_millis(390));
    let WalkEnd::NotAnswering { dir, stuck } = &report.end else {
        panic!("expected NotAnswering, got {:?}", report.end);
    };
    assert_eq!(dir, Path::new(ROOT), "the root's own read");
    assert!(chunks.is_empty());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !stuck.has_returned() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(stuck.has_returned());
}

#[test]
fn a_share_that_vanishes_mid_walk_ends_as_gone() {
    let mut share = FakeShare::tree(10, 20);
    share.vanish_after = Some(4);
    let share = Arc::new(share);
    let (report, chunks) = run(
        Arc::clone(&share),
        &options(Duration::from_secs(5), 50),
        &AtomicBool::new(false),
    );
    assert!(matches!(report.end, WalkEnd::Gone(_)), "{:?}", report.end);
    assert!(!entries(&chunks).is_empty());
    // It stopped at once: the folders left were not all tried.
    assert!(share.reads.load(Ordering::SeqCst) < 8);
}

#[test]
fn a_folder_that_cant_be_read_is_reported_unread_and_the_walk_goes_on() {
    let mut share = FakeShare::tree(4, 5);
    let denied = Path::new(ROOT).join("dir1");
    share.denied = Some(denied.clone());
    let share = Arc::new(share);
    let (report, chunks) = run(
        Arc::clone(&share),
        &WalkOptions::default(),
        &AtomicBool::new(false),
    );
    assert!(matches!(report.end, WalkEnd::Finished), "{:?}", report.end);
    let all = entries(&chunks);
    let dir1 = all
        .iter()
        .find(|e| e.name == "dir1")
        .expect("listed in the root");
    let unread: Vec<FileKey> = chunks.iter().flat_map(|c| c.unread.clone()).collect();
    assert_eq!(unread, vec![dir1.key]);
    assert_eq!(report.unread, 1);
    // Everything else was listed: dir1's six entries and its sub's five
    // were not.
    assert_eq!(all.len(), share.total() - 11);
}

#[test]
fn the_root_that_cant_be_listed_is_gone() {
    let share = Arc::new(FakeShare::default());
    let (report, chunks) = run(share, &WalkOptions::default(), &AtomicBool::new(false));
    assert!(matches!(report.end, WalkEnd::Gone(_)), "{:?}", report.end);
    assert!(chunks.is_empty());
}

#[test]
fn a_cancelled_walk_stops_even_during_a_read() {
    let mut share = FakeShare::tree(10, 5);
    share.hang_on = Some(Path::new(ROOT).join("dir2"));
    let gate = Arc::clone(&share.gate);
    let share = Arc::new(share);
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let stopper = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        flag.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let (report, _) = run(share, &options(Duration::from_secs(30), 100), &cancel);
    stopper.join().unwrap();
    assert!(matches!(report.end, WalkEnd::Stopped), "{:?}", report.end);
    assert!(started.elapsed() < Duration::from_secs(2));
    gate.open();
}

#[test]
fn a_filter_keeps_refused_entries_out_and_never_reads_their_folders() {
    let share = Arc::new(FakeShare::tree(3, 4));
    let mut chunks = Vec::new();
    let keep = |dir: &Path, e: &ListedEntry| {
        // Leave out dir1 (a folder) and every .mkv file (a pattern).
        !(dir == Path::new(ROOT) && e.name == "dir1") && !e.name.to_string_lossy().ends_with(".mkv")
    };
    let report = walk_with(
        Arc::clone(&share) as Arc<dyn DirReader>,
        &root(),
        &options(Duration::from_secs(5), 100),
        &keep,
        &AtomicBool::new(false),
        &mut |c| chunks.push(c),
    );
    assert!(matches!(report.end, WalkEnd::Finished), "{:?}", report.end);
    let names: Vec<String> = entries(&chunks).iter().map(|e| e.name.clone()).collect();
    assert!(!names.iter().any(|n| n == "dir1"));
    assert!(!names.iter().any(|n| n.ends_with(".mkv")));
    // dir0 and dir2 with their 4 files and `sub` each, plus .DS_Store.
    assert_eq!(names.len(), 2 * 6 + 1, "{names:?}");
    // The root, dir0, dir0/sub, dir2, dir2/sub: dir1 is never read.
    assert_eq!(report.dirs_listed, 5);
    assert_eq!(share.reads.load(Ordering::SeqCst), 5);
}
