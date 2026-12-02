//! The network walker with its real reader, `BulkReader`, on local folders
//! and a disk image (macOS only; runs 6.1 and 6.2).
//!
//! No network share is needed: the walker sees a share only through the
//! reader, and these tests check what the reader and the walk do with a
//! real file system.
//!
//! Contract pinned here:
//! - `BulkReader` lists a folder's entries with their kinds, sizes and
//!   file IDs, as `std::fs` sees them, and the walk lists everything below
//!   the folder; symlinks are listed, never followed.
//! - A file nobody may read is still listed: only folders are opened.
//! - A volume unmounted during a walk ends it as `WalkEnd::Gone`, never as
//!   finished; mounted again at another path, the walk from the new path
//!   gives the same keys, so it is the same folder's entries.

#![cfg(target_os = "macos")]

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use fx_fs_macos::network::{
    BulkReader, DirReader, Listing, WalkChunk, WalkEnd, WalkOptions, WalkRoot, walk,
};
use fx_model::{EntryKind, FileKey, VolumeId};
use fx_testkit::disk_image::{DiskImage, ImageFs, Scratch, skip};

const VOLUME: VolumeId = VolumeId(0x7E00_0002);

fn walk_all(reader: Arc<dyn DirReader>, path: &Path) -> (WalkEnd, Vec<WalkChunk>) {
    let mut chunks = Vec::new();
    let root = WalkRoot {
        path: path.to_path_buf(),
        key: FileKey::new(VOLUME, 1),
        volume: Some(VOLUME),
    };
    let report = walk(
        reader,
        &root,
        &WalkOptions::default(),
        &AtomicBool::new(false),
        &mut |c| chunks.push(c),
    );
    (report.end, chunks)
}

/// Every entry's path below `root` (from the parent keys) with its kind,
/// size and file ID.
fn by_path(chunks: &[WalkChunk]) -> BTreeMap<PathBuf, (EntryKind, u64, u64)> {
    let mut paths: BTreeMap<FileKey, PathBuf> = BTreeMap::new();
    paths.insert(FileKey::new(VOLUME, 1), PathBuf::new());
    let mut out = BTreeMap::new();
    for e in chunks.iter().flat_map(|c| &c.entries) {
        let parent = paths[&e.parent.unwrap()].clone();
        let path = parent.join(&e.name);
        paths.insert(e.key, path.clone());
        out.insert(path, (e.kind, e.size, e.key.file_id));
    }
    out
}

/// The same, from `std::fs` (`symlink_metadata`, so links aren't
/// followed).
fn std_walk(root: &Path) -> BTreeMap<PathBuf, (EntryKind, u64, u64)> {
    let mut out = BTreeMap::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for item in fs::read_dir(&dir).unwrap() {
            let item = item.unwrap();
            let md = fs::symlink_metadata(item.path()).unwrap();
            let kind = if md.file_type().is_dir() {
                todo.push(item.path());
                EntryKind::Dir
            } else if md.file_type().is_symlink() {
                EntryKind::Symlink
            } else {
                EntryKind::File
            };
            let size = if kind == EntryKind::Dir { 0 } else { md.len() };
            let rel = item.path().strip_prefix(root).unwrap().to_path_buf();
            out.insert(rel, (kind, size, md.ino()));
        }
    }
    out
}

fn make_tree(root: &Path) {
    for d in 0..6 {
        let dir = root.join(format!("folder {d}")).join("inner");
        fs::create_dir_all(&dir).unwrap();
        for f in 0..30 {
            fs::write(dir.join(format!("f{f}.dat")), vec![b'x'; f * 7]).unwrap();
        }
    }
    fs::write(root.join(".hidden"), b"h").unwrap();
    std::os::unix::fs::symlink("folder 1", root.join("link")).unwrap();
}

#[test]
fn the_real_reader_lists_what_std_sees() {
    let scratch = Scratch::new("netwalk").unwrap();
    let root = scratch.path().join("share");
    fs::create_dir(&root).unwrap();
    make_tree(&root);
    let secret = root.join("folder 2").join("secret.txt");
    fs::write(&secret, b"no").unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();

    let (end, chunks) = walk_all(Arc::new(BulkReader), &root);
    assert!(matches!(end, WalkEnd::Finished), "{end:?}");
    let got = by_path(&chunks);
    let want = std_walk(&root);
    assert_eq!(got, want);
    assert!(got.contains_key(Path::new("folder 2/secret.txt")));
    assert_eq!(got[Path::new("link")].0, EntryKind::Symlink);
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn the_real_reader_reports_the_device_and_fails_for_a_file() {
    let scratch = Scratch::new("netwalk-dev").unwrap();
    let file = scratch.path().join("plain.txt");
    fs::write(&file, b"x").unwrap();
    let listing: Listing = BulkReader.list(scratch.path()).unwrap();
    #[allow(clippy::cast_sign_loss)]
    let dev = fs::metadata(scratch.path()).unwrap().dev() as u32;
    assert_eq!(listing.dev, dev);
    assert_eq!(listing.entries.len(), 1);
    assert!(BulkReader.list(&file).is_err());
    assert_eq!(
        BulkReader
            .list(&scratch.path().join("missing"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
}

/// A reader that lists through `BulkReader` and waits after each read, so
/// a test can unmount the volume between two reads.
struct Paced {
    pause: Duration,
    reads: std::sync::atomic::AtomicUsize,
    /// Told after this many reads.
    after: usize,
    tell: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    resume: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl DirReader for Paced {
    fn list(&self, dir: &Path) -> io::Result<Listing> {
        let listing = BulkReader.list(dir);
        let n = self
            .reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        if n == self.after {
            if let Some(tell) = self.tell.lock().unwrap().take() {
                let _ = tell.send(());
            }
            if let Some(resume) = self.resume.lock().unwrap().take() {
                let _ = resume.recv_timeout(Duration::from_secs(30));
            }
        }
        std::thread::sleep(self.pause);
        listing
    }
}

fn hdiutil_attach(image: &Path, mount_point: &Path) -> io::Result<()> {
    fs::create_dir_all(mount_point)?;
    let out = Command::new("hdiutil")
        .args(["attach", "-quiet", "-nobrowse", "-noverify", "-noautoopen"])
        .arg("-mountpoint")
        .arg(mount_point)
        .arg(image)
        .output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(String::from_utf8_lossy(&out.stderr).into_owned()))
    }
}

fn hdiutil_detach(mount_point: &Path) {
    let _ = Command::new("hdiutil")
        .args(["detach", "-quiet", "-force"])
        .arg(mount_point)
        .output();
}

#[test]
fn a_volume_unmounted_mid_walk_is_gone_and_remounted_elsewhere_is_the_same_folder() {
    let scratch = Scratch::new("netwalk-img").unwrap();
    let first = scratch.path().join("Media");
    let mut image = match DiskImage::attach_new(scratch.path(), "media", ImageFs::Apfs, &first) {
        Ok(image) => image,
        Err(e) => {
            skip("a_volume_unmounted_mid_walk", &e);
            return;
        }
    };
    make_tree(&first);
    // The volume's own folders (`.fseventsd` and the like) change between
    // mounts: compare the test's files.
    let ours = |chunks: &[WalkChunk]| {
        let mut all = by_path(chunks);
        all.retain(|p, _| !p.to_string_lossy().starts_with('.'));
        all
    };
    let (end, chunks) = walk_all(Arc::new(BulkReader), &first);
    assert!(matches!(end, WalkEnd::Finished), "{end:?}");
    let before = ours(&chunks);
    assert!(before.len() > 180, "{}", before.len());

    // Unmounted after the third read: the walk ends as gone.
    let (tell, told) = std::sync::mpsc::channel();
    let (resume_tx, resume) = std::sync::mpsc::channel();
    let paced = Arc::new(Paced {
        pause: Duration::from_millis(5),
        reads: std::sync::atomic::AtomicUsize::new(0),
        after: 3,
        tell: std::sync::Mutex::new(Some(tell)),
        resume: std::sync::Mutex::new(Some(resume)),
    });
    let walker = {
        let first = first.clone();
        std::thread::spawn(move || walk_all(paced, &first))
    };
    told.recv_timeout(Duration::from_secs(30)).unwrap();
    image.detach().unwrap();
    resume_tx.send(()).unwrap();
    let (end, chunks) = walker.join().unwrap();
    assert!(matches!(end, WalkEnd::Gone(_)), "{end:?}");
    assert!(ours(&chunks).len() < before.len());

    // Mounted again at a new path: the same entries, by key.
    let second = scratch.path().join("Media-1");
    let image_file = scratch.path().join("media.dmg");
    hdiutil_attach(&image_file, &second).unwrap();
    let (end, chunks) = walk_all(Arc::new(BulkReader), &second);
    hdiutil_detach(&second);
    assert!(matches!(end, WalkEnd::Finished), "{end:?}");
    assert_eq!(ours(&chunks), before);
}
