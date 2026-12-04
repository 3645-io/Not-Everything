//! The walker for a folder on a network share (runs 6.1 and 6.2), and the
//! two things the platform supplies for it: a [`DirReader`] that lists one
//! folder (on macOS, `fx_fs_macos::network::BulkReader`) and the table of
//! mounted shares ([`ShareMounts`]).
//!
//! A share can stop answering at any moment (the server sleeps, the Wi-Fi
//! drops, the NAS reboots), and a read of a folder on it then waits in the
//! kernel for as long as the file system's own timeouts allow, or longer.
//! So a share is never walked the way the local disk is:
//!
//! * [`walk`] runs on its caller's thread (the engine's network thread,
//!   never the writer), and every folder read runs on one reader thread of
//!   its own, one read at a time, so a walk asks a NAS for one listing at a
//!   time. The reader sets that thread up first
//!   ([`DirReader::prepare_thread`]: the background quality-of-service
//!   class on macOS).
//! * Every read runs under a watchdog: when a read takes longer than
//!   [`WalkOptions::read_timeout`] (30 s, [`DEFAULT_READ_TIMEOUT`]) the walk
//!   ends as [`WalkEnd::NotAnswering`] at once, and the read is left
//!   behind on its thread, which ends when the read returns, if ever.
//!   [`StuckRead`] says when it has. The walk never ends as finished then,
//!   so its caller keeps the folder's last index.
//! * A share that goes away mid-walk (unmounted, or a folder read fails and
//!   the share's folder no longer lists, or lists on another device) ends
//!   the walk as [`WalkEnd::Gone`], again not as finished. A folder that
//!   can't be read while the share still answers (permission denied,
//!   removed meanwhile) is reported in [`WalkChunk::unread`], so its old
//!   entries can be kept, and the walk goes on.
//! * Only listings are read, never a file's contents: the reader opens
//!   folders only, and lists them with `getattrlistbulk` (macOS only:
//!   `fx_fs_macos::network::BulkReader`).
//! * Entries go to the sink in parent-before-child order, in chunks of at
//!   most [`WalkOptions::chunk`] (a few thousand, [`DEFAULT_CHUNK`]), so a
//!   receiver can apply each chunk as it comes.
//! * [`walk_with`] takes a filter, so the folder rules (run 2.29) apply
//!   inside shares: an entry it refuses is neither handed on nor entered.
//!
//! The reader is a trait, [`DirReader`], so tests drive the walk with
//! doubles: a read that never returns, a slow share, a share that vanishes
//! mid-walk.
//!
//! Keys: an entry's key is `(volume, file ID)`, where `volume` is
//! [`WalkRoot::volume`] when given and the device the folder was listed on
//! otherwise. A share's device number changes each time it is mounted,
//! while the file IDs a server reports stay, so keying a folder's entries
//! on a volume ID of its own keeps them the same entries across mounts.
//! Entries directly in the walked folder hang off [`WalkRoot::key`]; the
//! folder itself is not emitted.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use fx_model::{Entry, EntryFlags, EntryKind, FileKey, VolumeId};

/// `SF_DATALESS` (macOS `sys/stat.h`): a cloud-only item.
const SF_DATALESS: u32 = 0x4000_0000;

/// The longest a folder read may take before the walk stops and the share
/// counts as not answering.
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// The most entries one [`WalkChunk`] holds by default.
pub const DEFAULT_CHUNK: usize = 4096;

/// How often a walk waiting for a read looks at its cancel flag.
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// `UF_HIDDEN` (`sys/stat.h`): hidden from the Finder.
const UF_HIDDEN: u32 = 0x0000_8000;
/// `UF_IMMUTABLE` (`sys/stat.h`).
const UF_IMMUTABLE: u32 = 0x0000_0002;
/// `SF_IMMUTABLE` (`sys/stat.h`).
const SF_IMMUTABLE: u32 = 0x0002_0000;
/// `SF_RESTRICTED` (`sys/stat.h`).
const SF_RESTRICTED: u32 = 0x0008_0000;

/// One entry of a folder's listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedEntry {
    /// Its name.
    pub name: OsString,
    /// File, folder or symlink (anything else counts as a file).
    pub kind: EntryKind,
    /// The data length of a file; 0 for a folder.
    pub size: u64,
    /// Modification time, seconds since the Unix epoch.
    pub modified: i64,
    /// Creation time, seconds since the Unix epoch.
    pub created: i64,
    /// The file ID the server reports.
    pub file_id: u64,
    /// BSD flags (`st_flags`).
    pub flags: u32,
    /// Whether the walk goes into it: a folder that is not a mount point,
    /// an automount trigger or cloud-only. Symlinks are never followed.
    pub enter: bool,
}

/// A folder's listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// The device the folder is on (`st_dev`).
    pub dev: u32,
    /// Its entries.
    pub entries: Vec<ListedEntry>,
}

/// Lists one folder on a share. Only the listing: an implementation opens
/// the folder, never a file, and never writes. A read may take any time
/// or never return; [`walk`] runs it under a watchdog.
pub trait DirReader: Send + Sync {
    /// The listing of the folder at absolute path `dir`.
    ///
    /// # Errors
    ///
    /// The folder can't be opened or listed. A listing that fails part-way
    /// is an error, not a shorter listing: its caller would take the
    /// entries left out as removed.
    fn list(&self, dir: &Path) -> io::Result<Listing>;

    /// Sets up the reader thread, once, before its first read (on macOS:
    /// the background quality-of-service class). Nothing by default.
    fn prepare_thread(&self) {}
}

/// A network share mounted now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedShare {
    /// What names the share across mounts: its server and share name, as
    /// `fx_fs_macos::volumes::ShareIdentity::key` gives them.
    pub key: String,
    /// The server, for display.
    pub server: String,
    /// The share's name on the server, for display.
    pub name: String,
    /// Where it is mounted now (absolute).
    pub mount_point: PathBuf,
}

/// The network shares mounted now: the platform's mount table (on macOS,
/// `fx_fs_macos::network::MacShareMounts`). Reading it never touches a
/// share.
pub trait ShareMounts: Send + Sync {
    /// Every network share mounted now.
    ///
    /// # Errors
    ///
    /// The mount table can't be read.
    fn mounted(&self) -> io::Result<Vec<MountedShare>>;
}

/// The folder a walk lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkRoot {
    /// Where the folder is now (absolute).
    pub path: PathBuf,
    /// The key the folder has in the index: the parent of the entries
    /// directly in it.
    pub key: FileKey,
    /// The volume every key is made on; `None` for the device each folder
    /// is listed on.
    pub volume: Option<VolumeId>,
}

/// How a walk runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkOptions {
    /// The longest one folder read may take ([`DEFAULT_READ_TIMEOUT`]).
    pub read_timeout: Duration,
    /// The most entries in one chunk ([`DEFAULT_CHUNK`]; at least 1).
    pub chunk: usize,
}

impl Default for WalkOptions {
    fn default() -> WalkOptions {
        WalkOptions {
            read_timeout: DEFAULT_READ_TIMEOUT,
            chunk: DEFAULT_CHUNK,
        }
    }
}

/// What a walk hands its sink, again and again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalkChunk {
    /// Entries, each after its parent (in this chunk or an earlier one).
    pub entries: Vec<Entry>,
    /// Folders listed earlier whose own listing failed while the share
    /// still answered: what the index has below them should stay.
    pub unread: Vec<FileKey>,
}

/// A read the watchdog gave up on. It may still return: its thread is
/// left to end then.
#[derive(Debug, Clone)]
pub struct StuckRead {
    returned: Arc<AtomicBool>,
}

impl StuckRead {
    /// Whether the read has returned since (so the share answers again,
    /// or at least has failed).
    #[must_use]
    pub fn has_returned(&self) -> bool {
        self.returned.load(Ordering::SeqCst)
    }
}

/// How a walk ended.
#[derive(Debug)]
pub enum WalkEnd {
    /// Every folder that could be read was listed. Only now may its caller
    /// remove what the walk didn't see (except below
    /// [`WalkChunk::unread`] folders).
    Finished,
    /// A read of `dir` took longer than the limit: the share is not
    /// answering, and the walk stopped.
    NotAnswering {
        /// The folder whose read was given up on.
        dir: PathBuf,
        /// The read, which may return later.
        stuck: StuckRead,
    },
    /// The folder can't be listed, or the share went away mid-walk.
    Gone(io::Error),
    /// Its caller cancelled it.
    Stopped,
}

/// What a walk did.
#[derive(Debug)]
pub struct WalkReport {
    /// How it ended.
    pub end: WalkEnd,
    /// Entries handed to the sink.
    pub entries: u64,
    /// Folders listed, the walked folder included.
    pub dirs_listed: u64,
    /// Folders reported unread.
    pub unread: u64,
    /// Wall-clock time.
    pub elapsed: Duration,
}

/// What one watched read came to.
enum Read {
    /// The reader answered.
    Answer(io::Result<Listing>),
    /// The read took longer than the limit.
    TimedOut(StuckRead),
    /// The walk was cancelled while it waited.
    Cancelled,
}

/// The reader thread and its two channels.
struct ReadWorker {
    requests: Sender<PathBuf>,
    answers: Receiver<io::Result<Listing>>,
    /// False while a read is in flight.
    returned: Arc<AtomicBool>,
}

impl ReadWorker {
    /// Starts the reader thread, set up by the reader. It ends when the
    /// walk drops its end of the channels and its read in flight, if any,
    /// has returned.
    fn spawn(reader: Arc<dyn DirReader>) -> io::Result<ReadWorker> {
        let (requests, todo) = mpsc::channel::<PathBuf>();
        let (done, answers) = mpsc::channel();
        let returned = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&returned);
        std::thread::Builder::new()
            .name("fx-network-read".into())
            .spawn(move || {
                reader.prepare_thread();
                for dir in todo {
                    flag.store(false, Ordering::SeqCst);
                    let listing = reader.list(&dir);
                    flag.store(true, Ordering::SeqCst);
                    if done.send(listing).is_err() {
                        break;
                    }
                }
            })?;
        Ok(ReadWorker {
            requests,
            answers,
            returned,
        })
    }

    /// Reads `dir` on the reader thread, waiting at most `limit`.
    fn read(&self, dir: &Path, limit: Duration, cancel: &AtomicBool) -> Read {
        if self.requests.send(dir.to_path_buf()).is_err() {
            return Read::Answer(Err(io::Error::other("the reader thread stopped")));
        }
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Read::TimedOut(StuckRead {
                    returned: Arc::clone(&self.returned),
                });
            }
            match self.answers.recv_timeout(left.min(CANCEL_POLL)) {
                Ok(listing) => return Read::Answer(listing),
                Err(RecvTimeoutError::Timeout) => {
                    if cancel.load(Ordering::SeqCst) {
                        return Read::Cancelled;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Read::Answer(Err(io::Error::other("the reader thread stopped")));
                }
            }
        }
    }
}

/// The index entry for `e`, listed in the folder keyed `parent`, keyed on
/// `volume`.
fn to_entry(e: &ListedEntry, parent: FileKey, volume: VolumeId) -> Entry {
    let name = e.name.to_string_lossy().into_owned();
    let mut flags = EntryFlags::empty();
    flags.set(
        EntryFlags::HIDDEN,
        name.starts_with('.') || e.flags & UF_HIDDEN != 0,
    );
    flags.set(EntryFlags::SYSTEM, e.flags & SF_RESTRICTED != 0);
    flags.set(EntryFlags::DATALESS, e.flags & SF_DATALESS != 0);
    flags.set(
        EntryFlags::LOCKED,
        e.flags & (UF_IMMUTABLE | SF_IMMUTABLE) != 0,
    );
    Entry {
        key: FileKey::new(volume, e.file_id),
        parent: Some(parent),
        name,
        kind: e.kind,
        flags,
        size: if e.kind == EntryKind::Dir { 0 } else { e.size },
        modified: e.modified,
        created: e.created,
    }
}

/// Whether the walk takes an entry listed in folder `dir` (absolute): one
/// refused is neither handed on nor entered. See [`walk_with`].
pub type WalkFilter<'a> = &'a dyn Fn(&Path, &ListedEntry) -> bool;

/// The walk's state: the chunk being filled and the counts.
struct Walk<'a> {
    root: &'a WalkRoot,
    keep: WalkFilter<'a>,
    chunk_size: usize,
    chunk: WalkChunk,
    sink: &'a mut dyn FnMut(WalkChunk),
    entries: u64,
    dirs_listed: u64,
    unread: u64,
    /// Folders still to list, with their keys.
    todo: Vec<(PathBuf, FileKey)>,
}

impl Walk<'_> {
    /// Takes in the listing of `dir`, keyed `key`.
    fn take(&mut self, dir: &Path, key: FileKey, listing: Listing) {
        self.dirs_listed += 1;
        let volume = self.root.volume.unwrap_or(VolumeId(listing.dev));
        for e in &listing.entries {
            if !(self.keep)(dir, e) {
                continue;
            }
            let entry = to_entry(e, key, volume);
            if e.enter && e.kind == EntryKind::Dir {
                self.todo.push((dir.join(&e.name), entry.key));
            }
            self.chunk.entries.push(entry);
            self.entries += 1;
            if self.chunk.entries.len() >= self.chunk_size {
                self.flush();
            }
        }
    }

    /// Hands the chunk to the sink, when it holds anything.
    fn flush(&mut self) {
        if self.chunk.entries.is_empty() && self.chunk.unread.is_empty() {
            return;
        }
        (self.sink)(std::mem::take(&mut self.chunk));
    }

    fn end(mut self, end: WalkEnd, started: Instant) -> WalkReport {
        self.flush();
        WalkReport {
            end,
            entries: self.entries,
            dirs_listed: self.dirs_listed,
            unread: self.unread,
            elapsed: started.elapsed(),
        }
    }
}

/// Whether a failed read says only that this folder can't be read, not
/// that the share is in trouble.
fn folder_only(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::PermissionDenied)
}

/// Walks the folder `root` names on a share through `reader`, handing the
/// entries to `sink` in chunks, until it ends (see [`WalkEnd`] and the
/// module docs). `cancel` stops it, even during a read.
pub fn walk(
    reader: Arc<dyn DirReader>,
    root: &WalkRoot,
    opts: &WalkOptions,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(WalkChunk),
) -> WalkReport {
    walk_with(reader, root, opts, &|_, _| true, cancel, sink)
}

/// [`walk`], taking only the entries `keep` accepts: one it refuses is
/// neither handed on nor entered (the folder rules, run 2.29).
pub fn walk_with(
    reader: Arc<dyn DirReader>,
    root: &WalkRoot,
    opts: &WalkOptions,
    keep: WalkFilter<'_>,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(WalkChunk),
) -> WalkReport {
    let started = Instant::now();
    let mut state = Walk {
        root,
        keep,
        chunk_size: opts.chunk.max(1),
        chunk: WalkChunk::default(),
        sink,
        entries: 0,
        dirs_listed: 0,
        unread: 0,
        todo: Vec::new(),
    };
    let worker = match ReadWorker::spawn(reader) {
        Ok(worker) => worker,
        Err(e) => return state.end(WalkEnd::Gone(e), started),
    };
    let limit = opts.read_timeout;
    let root_dev = match worker.read(&root.path, limit, cancel) {
        Read::Answer(Ok(listing)) => {
            let dev = listing.dev;
            state.take(&root.path, root.key, listing);
            dev
        }
        Read::Answer(Err(e)) => return state.end(WalkEnd::Gone(e), started),
        Read::TimedOut(stuck) => {
            let dir = root.path.clone();
            return state.end(WalkEnd::NotAnswering { dir, stuck }, started);
        }
        Read::Cancelled => return state.end(WalkEnd::Stopped, started),
    };
    while let Some((dir, key)) = state.todo.pop() {
        if cancel.load(Ordering::SeqCst) {
            return state.end(WalkEnd::Stopped, started);
        }
        let err = match worker.read(&dir, limit, cancel) {
            // Another file system mounted inside the share: not entered.
            Read::Answer(Ok(listing)) if listing.dev != root_dev => continue,
            Read::Answer(Ok(listing)) => {
                state.take(&dir, key, listing);
                continue;
            }
            Read::Answer(Err(e)) => e,
            Read::TimedOut(stuck) => {
                return state.end(WalkEnd::NotAnswering { dir, stuck }, started);
            }
            Read::Cancelled => return state.end(WalkEnd::Stopped, started),
        };
        // One folder failed: unless the error is the folder's own, see
        // whether the share is still there before going on.
        if !folder_only(&err) {
            match worker.read(&root.path, limit, cancel) {
                Read::Answer(Ok(listing)) if listing.dev == root_dev => {}
                Read::Answer(Ok(_)) => {
                    let gone = io::Error::other("the share was unmounted during the walk");
                    return state.end(WalkEnd::Gone(gone), started);
                }
                Read::Answer(Err(_)) => return state.end(WalkEnd::Gone(err), started),
                Read::TimedOut(stuck) => {
                    let dir = root.path.clone();
                    return state.end(WalkEnd::NotAnswering { dir, stuck }, started);
                }
                Read::Cancelled => return state.end(WalkEnd::Stopped, started),
            }
        }
        state.unread += 1;
        state.chunk.unread.push(key);
    }
    state.end(WalkEnd::Finished, started)
}
