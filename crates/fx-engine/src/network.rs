//! The network folders' thread and API (runs 6.1 and 6.2).
//!
//! [`Engine::start_network_folders`] starts one thread, `fx-network`, that
//! owns the folders ([`NetworkFolders`]) and:
//!
//! * reads the mount table ([`ShareMounts`]) every
//!   [`NetworkSetup::with_mount_poll`] (2 s by default, only while there are
//!   folders), and tells the folders which shares came and went;
//! * runs their schedules ([`NetworkFolders::poll`]) and walks one folder at
//!   a time on a walk thread of its own ([`fx_fs::network::walk_with`],
//!   every read under the walker's watchdog, the folder rules applied),
//!   handing each chunk to the writer through the command queue;
//! * tells the writer which folders' entries searches show (those whose
//!   share is mounted and answers) and which folder a user removed;
//! * rescans the folders a change of folder rules concerns, since the
//!   writer never walks a share itself.
//!
//! Nothing here waits on a share: the walk thread does, and it gives up on
//! a read after the walker's limit, ending the walk as not answering.
//!
//! With a store path, the folders (their volumes and last scans) are saved
//! beside the store after every change and restored from there at the next
//! start (`crate::network_file`).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle, Thread};
use std::time::Duration;

use fx_fs::network::{DirReader, ShareMounts, WalkEnd, WalkOptions, WalkRoot, walk_with};
use fx_fs::{FolderRules, PathVerdict};
use fx_model::{EntryKind, VolumeId};

use crate::commands::Command;
use crate::network_jobs::{
    Action, AddError, FolderId, FolderSpec, FolderView, NetworkFolders, SavedFolder, ScanFailure,
    ShareRef,
};
use crate::schedule::{Clock, MAX_WAIT, Schedule, SystemClock, UnixTime};
use crate::writer::{NetworkCommand, RulesBack, RulesBackQueue, chain_entry, folder_key};
use crate::{Engine, Shared, network_file, qos};

/// How often the mount table is read while there are network folders.
pub const DEFAULT_MOUNT_POLL: Duration = Duration::from_secs(2);

/// How often a walk's progress is taken in while it runs.
const PROGRESS_POLL: Duration = Duration::from_millis(250);

/// What the network folders need from the platform, and the folders the
/// settings saved. See [`Engine::start_network_folders`].
pub struct NetworkSetup {
    reader: Arc<dyn DirReader>,
    mounts: Arc<dyn ShareMounts>,
    saved: Option<Vec<SavedFolder>>,
    clock: Arc<dyn Clock>,
    walk: WalkOptions,
    mount_poll: Duration,
}

impl NetworkSetup {
    /// Folders are listed with `reader` (on macOS,
    /// `fx_fs_macos::network::BulkReader`) and shares found in `mounts`
    /// (`fx_fs_macos::network::MacShareMounts`); the folders saved beside
    /// the store (none without a store path), the system clock, the
    /// walker's defaults and [`DEFAULT_MOUNT_POLL`].
    pub fn new(reader: Arc<dyn DirReader>, mounts: Arc<dyn ShareMounts>) -> NetworkSetup {
        NetworkSetup {
            reader,
            mounts,
            saved: None,
            clock: Arc::new(SystemClock),
            walk: WalkOptions::default(),
            mount_poll: DEFAULT_MOUNT_POLL,
        }
    }

    /// These folders ([`Engine::saved_network_folders`]) instead of the
    /// ones saved beside the store.
    #[must_use]
    pub fn with_saved(mut self, saved: Vec<SavedFolder>) -> NetworkSetup {
        self.saved = Some(saved);
        self
    }

    /// Another clock (tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> NetworkSetup {
        self.clock = clock;
        self
    }

    /// Other walk options: the limit on one folder read, the chunk size.
    #[must_use]
    pub fn with_walk_options(mut self, walk: WalkOptions) -> NetworkSetup {
        self.walk = walk;
        self
    }

    /// How often the mount table is read.
    #[must_use]
    pub fn with_mount_poll(mut self, every: Duration) -> NetworkSetup {
        self.mount_poll = every;
        self
    }
}

impl std::fmt::Debug for NetworkSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkSetup")
            .field("saved", &self.saved.as_ref().map(Vec::len))
            .field("walk", &self.walk)
            .field("mount_poll", &self.mount_poll)
            .finish_non_exhaustive()
    }
}

/// Why a network folder could not be added or the folders started.
#[derive(Debug)]
pub enum NetworkError {
    /// [`Engine::start_network_folders`] was not called.
    NotStarted,
    /// They are started already.
    AlreadyStarted,
    /// The path is not on a mounted network share.
    NotOnAShare,
    /// The folder is inside, or holds, folder `0` on the same share.
    Overlaps(FolderId),
    /// No volume ID is left for another folder.
    TooMany,
    /// The mount table can't be read, or the thread can't start.
    Io(io::Error),
}

impl std::fmt::Display for NetworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetworkError::NotStarted => write!(f, "the network folders are not started"),
            NetworkError::AlreadyStarted => write!(f, "the network folders are started already"),
            NetworkError::NotOnAShare => write!(f, "the folder is not on a mounted network share"),
            NetworkError::Overlaps(id) => {
                write!(f, "the folder overlaps network folder {}", id.0)
            }
            NetworkError::TooMany => write!(f, "no more network folders can be added"),
            NetworkError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for NetworkError {}

impl From<AddError> for NetworkError {
    fn from(e: AddError) -> NetworkError {
        match e {
            AddError::Overlaps(id) => NetworkError::Overlaps(id),
            AddError::TooMany => NetworkError::TooMany,
        }
    }
}

/// The engine's slot for the network thread.
pub(crate) struct NetworkSlot {
    root: PathBuf,
    /// The writer's changes of folder rules.
    rules_back: RulesBackQueue,
    /// Where the folders are saved: beside the store, if any.
    saved_path: Option<PathBuf>,
    running: Option<Running>,
}

impl NetworkSlot {
    pub(crate) fn new(
        root: &Path,
        rules_back: RulesBackQueue,
        store: Option<&Path>,
    ) -> NetworkSlot {
        NetworkSlot {
            root: root.to_path_buf(),
            rules_back,
            saved_path: store.map(network_file::path_beside),
            running: None,
        }
    }
}

struct Running {
    net: Arc<Net>,
    thread: Option<JoinHandle<()>>,
}

/// State shared between the engine handle and the network thread.
struct Net {
    folders: Mutex<NetworkFolders>,
    /// Actions the handle's calls produced, for the thread to carry out.
    pending: Mutex<Vec<Action>>,
    stop: AtomicBool,
    poked: Mutex<bool>,
    wake: Condvar,
    subscribers: Mutex<Vec<Sender<()>>>,
    mounts: Arc<dyn ShareMounts>,
    clock: Arc<dyn Clock>,
}

impl Net {
    fn folders(&self) -> MutexGuard<'_, NetworkFolders> {
        self.folders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes the thread to look again at once.
    fn poke(&self) {
        *self.poked.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.wake.notify_all();
    }

    fn run_later(&self, actions: Vec<Action>) {
        if actions.is_empty() {
            return;
        }
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(actions);
    }

    /// Waits up to `limit`, or until poked.
    fn sleep(&self, limit: Duration) {
        let mut poked = self.poked.lock().unwrap_or_else(PoisonError::into_inner);
        if !*poked {
            poked = self
                .wake
                .wait_timeout(poked, limit)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *poked = false;
    }

    fn notify(&self) {
        self.subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|tx| tx.send(()).is_ok());
    }
}

impl Engine {
    /// Starts the network folders (runs 6.1 and 6.2): folders on network
    /// shares that the user adds ([`add_network_folder`](Self::add_network_folder)),
    /// indexed from their listings and rescanned on their schedule. The
    /// folders `setup` holds are restored; each counts as away, its
    /// entries hidden, until its share shows up in the mount table, which
    /// is read at once. A folder whose entries the index lacks (a new
    /// store) is scanned again.
    ///
    /// Until this is called, network folders' entries in the index are
    /// hidden from searches.
    ///
    /// # Errors
    ///
    /// [`NetworkError::AlreadyStarted`], or the thread can't start.
    pub fn start_network_folders(&self, setup: NetworkSetup) -> Result<(), NetworkError> {
        let mut slot = self.network.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.running.is_some() {
            return Err(NetworkError::AlreadyStarted);
        }
        let saved = match setup.saved {
            Some(saved) => saved,
            None => slot
                .saved_path
                .as_deref()
                .map(network_file::load)
                .unwrap_or_default(),
        };
        let mut folders = NetworkFolders::restore(saved.clone());
        // Entries the index lacks (a lost store): scanned again.
        let snap = self.snapshot();
        for saved in &saved {
            let top = folder_key(saved.volume, 0);
            if saved.last_scan.is_some() && snap.index().lookup(top).is_none() {
                folders.rescan_now(saved.id);
            }
        }
        drop(snap);
        let net = Arc::new(Net {
            folders: Mutex::new(folders),
            pending: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
            poked: Mutex::new(false),
            wake: Condvar::new(),
            subscribers: Mutex::new(Vec::new()),
            mounts: Arc::clone(&setup.mounts),
            clock: Arc::clone(&setup.clock),
        });
        let worker = Worker {
            net: Arc::clone(&net),
            shared: Arc::clone(&self.shared),
            writer: self.writer.as_ref().map(|h| h.thread().clone()),
            root: slot.root.clone(),
            rules_back: Arc::clone(&slot.rules_back),
            saved_path: slot.saved_path.clone(),
            last_saved: saved,
            reader: setup.reader,
            walk_options: setup.walk,
            mount_poll: setup.mount_poll,
            mounted: HashMap::new(),
            walk: None,
            shown: None,
            last_seen: None,
        };
        let thread = thread::Builder::new()
            .name("fx-network".into())
            .spawn(move || {
                qos::set_current_thread_class(qos::ThreadClass::Utility);
                worker.run();
            })
            .map_err(NetworkError::Io)?;
        slot.running = Some(Running {
            net,
            thread: Some(thread),
        });
        Ok(())
    }

    /// Adds the folder at `path` (absolute, on a mounted network share) as
    /// a network folder, rescanned daily at 04:00 ([`Schedule::DEFAULT`]);
    /// its first scan starts at once. Returns its number.
    ///
    /// # Errors
    ///
    /// Not started, not on a share, overlapping another folder on its
    /// share, or the mount table can't be read.
    pub fn add_network_folder(&self, path: &Path) -> Result<FolderId, NetworkError> {
        let net = self.net().ok_or(NetworkError::NotStarted)?;
        let shares = net.mounts.mounted().map_err(NetworkError::Io)?;
        let share = shares
            .iter()
            .filter(|s| path.starts_with(&s.mount_point))
            .max_by_key(|s| s.mount_point.components().count())
            .ok_or(NetworkError::NotOnAShare)?;
        let rel = path
            .strip_prefix(&share.mount_point)
            .map_err(|_| NetworkError::NotOnAShare)?
            .to_path_buf();
        let spec = FolderSpec {
            share: ShareRef {
                key: share.key.clone(),
                server: share.server.clone(),
                name: share.name.clone(),
            },
            path: rel,
            schedule: Schedule::DEFAULT,
        };
        let (id, actions) = {
            let mut folders = net.folders();
            let id = folders.add(spec)?;
            // The network thread may have seen the share mounted before it
            // had a folder: it is mounted now, as just read.
            (id, folders.share_mounted(&share.key, &share.mount_point))
        };
        net.run_later(actions);
        net.poke();
        Ok(id)
    }

    /// Removes network folder `id`: its walk stops and its entries leave
    /// the index. Returns whether it was there.
    pub fn remove_network_folder(&self, id: FolderId) -> bool {
        let Some(net) = self.net() else {
            return false;
        };
        let actions = {
            let mut folders = net.folders();
            if folders.state(id).is_none() {
                return false;
            }
            folders.remove(id)
        };
        net.run_later(actions);
        net.poke();
        true
    }

    /// Sets network folder `id`'s schedule.
    pub fn set_network_schedule(&self, id: FolderId, schedule: Schedule) {
        if let Some(net) = self.net() {
            net.folders().set_schedule(id, schedule);
            net.poke();
        }
    }

    /// Rescans network folder `id` as soon as its share answers (Rescan
    /// Now: also on an expensive network, and through a wait after a
    /// failure).
    pub fn rescan_network_folder(&self, id: FolderId) {
        if let Some(net) = self.net() {
            net.folders().rescan_now(id);
            net.poke();
        }
    }

    /// Rescans every network folder, one after another.
    pub fn rescan_network_folders(&self) {
        if let Some(net) = self.net() {
            net.folders().rescan_all();
            net.poke();
        }
    }

    /// Whether the Mac is on an expensive network (a personal hotspot, a
    /// cellular link): scheduled rescans wait for another network while it
    /// is; Rescan Now doesn't. The app doesn't report it yet, so the engine
    /// treats every network as cheap.
    pub fn set_expensive_network(&self, expensive: bool) {
        if let Some(net) = self.net() {
            net.folders().set_expensive(expensive);
            net.poke();
        }
    }

    /// Every network folder as the settings show it: share, path,
    /// schedule, last scan, state (scanning with progress, queued, not
    /// answering, not connected) and next scan. Empty until started.
    pub fn network_folders(&self) -> Vec<FolderView> {
        self.net()
            .map(|net| {
                let clock = Arc::clone(&net.clock);
                net.folders().view(clock.as_ref())
            })
            .unwrap_or_default()
    }

    /// The status line while a network folder is scanned
    /// ("Rescanning Movies… 42,000 items"); `None` otherwise.
    pub fn network_status(&self) -> Option<String> {
        self.net().and_then(|net| net.folders().status_text())
    }

    /// The network folders as the settings save them, to hand back to
    /// [`NetworkSetup::with_saved`] at the next launch. Saved again after
    /// every change ([`subscribe_network`](Self::subscribe_network)).
    pub fn saved_network_folders(&self) -> Vec<SavedFolder> {
        self.net()
            .map(|net| net.folders().saved())
            .unwrap_or_default()
    }

    /// A channel that receives `()` whenever what
    /// [`network_folders`](Self::network_folders) or
    /// [`network_status`](Self::network_status) report changes.
    pub fn subscribe_network(&self) -> Receiver<()> {
        let (tx, rx) = mpsc::channel();
        if let Some(net) = self.net() {
            net.subscribers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(tx);
        }
        rx
    }

    fn net(&self) -> Option<Arc<Net>> {
        let slot = self.network.lock().unwrap_or_else(PoisonError::into_inner);
        slot.running.as_ref().map(|r| Arc::clone(&r.net))
    }

    /// Stops the network thread and its walk, if any.
    pub(crate) fn stop_network(&mut self) {
        let mut slot = self.network.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut running) = slot.running.take() {
            running.net.stop.store(true, Ordering::SeqCst);
            running.net.poke();
            if let Some(handle) = running.thread.take() {
                let _ = handle.join();
            }
        }
    }
}

/// A walk in progress, on its own thread.
struct WalkJob {
    id: FolderId,
    volume: VolumeId,
    started: UnixTime,
    cancel: Arc<AtomicBool>,
    listed: Arc<AtomicU64>,
    done: Receiver<WalkOutcome>,
    thread: Option<JoinHandle<()>>,
}

/// How a walk ended, as the network thread needs it.
struct WalkOutcome {
    end: Ended,
    entries: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    Finished,
    NotAnswering,
    Gone,
    Stopped,
}

/// The network thread's state.
struct Worker {
    net: Arc<Net>,
    shared: Arc<Shared>,
    writer: Option<Thread>,
    root: PathBuf,
    rules_back: RulesBackQueue,
    /// Where the folders are saved, and what was saved there last.
    saved_path: Option<PathBuf>,
    last_saved: Vec<SavedFolder>,
    reader: Arc<dyn DirReader>,
    walk_options: WalkOptions,
    mount_poll: Duration,
    /// The shares mounted, by key, as last read.
    mounted: HashMap<String, PathBuf>,
    walk: Option<WalkJob>,
    /// The shown volumes last sent to the writer.
    shown: Option<Vec<u32>>,
    /// What the settings showed when last looked at, for `notify`.
    last_seen: Option<String>,
}

impl Worker {
    fn run(mut self) {
        loop {
            if self.net.stop.load(Ordering::SeqCst) {
                self.stop_walk();
                self.save_folders();
                return;
            }
            let mut actions = std::mem::take(
                &mut *self
                    .net
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            actions.extend(self.read_mounts());
            self.rescan_for_rules();
            actions.extend(self.take_walk_end());
            let clock = Arc::clone(&self.net.clock);
            actions.extend(self.net.folders().poll(clock.as_ref()));
            for action in actions {
                self.act(action);
            }
            self.send_shown();
            self.tell_subscribers();
            self.save_folders();
            self.net.sleep(self.wait(clock.as_ref()));
        }
    }

    /// How long to sleep: until the next due scan, the next look at the
    /// mount table or the walk's progress, whichever comes first.
    fn wait(&self, clock: &dyn Clock) -> Duration {
        if self.walk.is_some() {
            // Nothing else starts before it ends.
            return PROGRESS_POLL;
        }
        let folders = self.net.folders();
        let mut wait = if folders.saved().is_empty() {
            MAX_WAIT
        } else {
            self.mount_poll
        };
        if let Some(at) = folders.next_wake(clock) {
            let secs = at.saturating_sub(clock.now()).max(0);
            wait = wait.min(Duration::from_secs(secs.unsigned_abs()));
        }
        wait.min(MAX_WAIT)
    }

    /// Reads the mount table and tells the folders what changed.
    fn read_mounts(&mut self) -> Vec<Action> {
        let Ok(shares) = self.net.mounts.mounted() else {
            return Vec::new();
        };
        let now: HashMap<String, PathBuf> =
            shares.into_iter().map(|s| (s.key, s.mount_point)).collect();
        let mut actions = Vec::new();
        let mut folders = self.net.folders();
        for (key, mount_point) in &now {
            if self.mounted.get(key) != Some(mount_point) {
                actions.extend(folders.share_mounted(key, mount_point));
            }
        }
        for key in self.mounted.keys() {
            if !now.contains_key(key) {
                actions.extend(folders.share_unmounted(key));
            }
        }
        drop(folders);
        self.mounted = now;
        actions
    }

    /// Rescans the folders the changes of folder rules the writer applied
    /// concern: it took out what they leave out, but only a walk brings
    /// back what they no longer do. Taken in after the writer published
    /// them, so the walk follows them.
    fn rescan_for_rules(&mut self) {
        let changes = std::mem::take(
            &mut *self
                .rules_back
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        if changes.is_empty() {
            return;
        }
        let views = {
            let clock = Arc::clone(&self.net.clock);
            self.net.folders().view(clock.as_ref())
        };
        let mut folders = self.net.folders();
        for change in changes {
            for view in &views {
                let Some(at) = view.mounted_at.as_ref().map(|m| m.join(&view.path)) else {
                    // Rescanned on its return if due; its walk follows the
                    // rules then.
                    continue;
                };
                let concerned = match &change {
                    RulesBack::All => true,
                    RulesBack::Diff(diff) => {
                        let related = |p: &PathBuf| p.starts_with(&at) || at.starts_with(p);
                        !diff.patterns_removed.is_empty()
                            || diff.left_out_removed.iter().any(related)
                            || diff.added_back_added.iter().any(related)
                    }
                };
                if concerned {
                    folders.rescan_now(view.id);
                }
            }
        }
    }

    /// Takes in the end of the walk in progress, or its progress.
    fn take_walk_end(&mut self) -> Vec<Action> {
        let Some(job) = &self.walk else {
            return Vec::new();
        };
        let outcome = match job.done.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => {
                let listed = job.listed.load(Ordering::SeqCst);
                self.net.folders().scan_progress(job.id, listed);
                return Vec::new();
            }
            Err(TryRecvError::Disconnected) => WalkOutcome {
                end: Ended::Gone,
                entries: 0,
            },
        };
        let mut job = self.walk.take().expect("a walk is running");
        if let Some(handle) = job.thread.take() {
            let _ = handle.join();
        }
        self.push(NetworkCommand::End {
            volume: job.volume,
            finished: outcome.end == Ended::Finished,
        });
        let now = self.net.clock.now();
        let mut folders = self.net.folders();
        match outcome.end {
            Ended::Finished => folders.scan_finished(job.id, job.started, now, outcome.entries),
            Ended::NotAnswering => {
                // "Stopped answering after 1,204 items".
                folders.scan_progress(job.id, outcome.entries);
                folders.scan_failed(job.id, ScanFailure::NotAnswering, now)
            }
            Ended::Gone => folders.scan_failed(job.id, ScanFailure::Gone, now),
            // Cancelled by the folders themselves (unmounted, removed).
            Ended::Stopped => Vec::new(),
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::Scan { id, path, volume } => self.start_walk(id, &path, volume),
            Action::Cancel { id } => {
                if let Some(job) = &self.walk {
                    if job.id == id {
                        job.cancel.store(true, Ordering::SeqCst);
                    }
                }
            }
            // The shown set is sent once per round (`send_shown`).
            Action::Hide { .. } | Action::Show { .. } => {}
            Action::Drop { id, volume } => {
                if self.walk.as_ref().is_some_and(|j| j.id == id) {
                    self.stop_walk();
                }
                self.push(NetworkCommand::Drop { volume });
            }
        }
    }

    /// Starts the walk of folder `id` at `path`, on a thread of its own.
    fn start_walk(&mut self, id: FolderId, path: &Path, volume: VolumeId) {
        if self.walk.is_some() {
            return;
        }
        let mount_point = {
            let folders = self.net.folders();
            folders
                .saved()
                .into_iter()
                .find(|s| s.id == id)
                .and_then(|s| self.mounted.get(&s.spec.share.key).cloned())
        };
        let Some(mount_point) = mount_point else {
            let now = self.net.clock.now();
            self.net.folders().scan_failed(id, ScanFailure::Gone, now);
            return;
        };
        let chain = chain_for(&mount_point, path, volume);
        let root_key = chain.last().map_or(folder_key(volume, 0), |e| e.key);
        self.push(NetworkCommand::Begin {
            volume,
            mount_point: mount_point.clone(),
            chain,
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let listed = Arc::new(AtomicU64::new(0));
        let (tx, done) = mpsc::channel();
        let started = self.net.clock.now();
        let rules = self.shared.current.load().folder_rules().clone();
        let job = WalkThread {
            reader: Arc::clone(&self.reader),
            root: WalkRoot {
                path: path.to_path_buf(),
                key: root_key,
                volume: Some(volume),
            },
            options: self.walk_options.clone(),
            rules,
            index_root: self.root.clone(),
            cancel: Arc::clone(&cancel),
            listed: Arc::clone(&listed),
            shared: Arc::clone(&self.shared),
            writer: self.writer.clone(),
            volume,
        };
        let thread = thread::Builder::new()
            .name("fx-network-walk".into())
            .spawn(move || {
                let outcome = job.run();
                let _ = tx.send(outcome);
            });
        match thread {
            Ok(handle) => {
                self.walk = Some(WalkJob {
                    id,
                    volume,
                    started,
                    cancel,
                    listed,
                    done,
                    thread: Some(handle),
                });
            }
            Err(_) => {
                self.push(NetworkCommand::End {
                    volume,
                    finished: false,
                });
                let now = self.net.clock.now();
                self.net.folders().scan_failed(id, ScanFailure::Gone, now);
            }
        }
    }

    /// Stops the walk in progress and waits for its thread (a read in
    /// flight is left to its reader thread).
    fn stop_walk(&mut self) {
        if let Some(mut job) = self.walk.take() {
            job.cancel.store(true, Ordering::SeqCst);
            if let Some(handle) = job.thread.take() {
                let _ = handle.join();
            }
            self.push(NetworkCommand::End {
                volume: job.volume,
                finished: false,
            });
        }
    }

    /// Tells the writer which volumes' entries to show, when that changed.
    fn send_shown(&mut self) {
        let shown = {
            let folders = self.net.folders();
            let hidden = folders.hidden_volumes();
            let mut shown: Vec<u32> = folders
                .saved()
                .iter()
                .map(|s| s.volume)
                .filter(|v| !hidden.contains(v))
                .map(|v| v.0)
                .collect();
            shown.sort_unstable();
            shown
        };
        if self.shown.as_ref() != Some(&shown) {
            self.shown = Some(shown.clone());
            self.push(NetworkCommand::Shown(shown));
        }
    }

    /// Saves the folders beside the store when they changed (added,
    /// removed, rescheduled, scanned); tried again at the next turn if the
    /// save fails.
    fn save_folders(&mut self) {
        let Some(path) = &self.saved_path else {
            return;
        };
        let saved = self.net.folders().saved();
        if saved != self.last_saved && network_file::save(path, &saved).is_ok() {
            self.last_saved = saved;
        }
    }

    /// Tells subscribers when what the settings show changed.
    fn tell_subscribers(&mut self) {
        let seen = {
            let clock = Arc::clone(&self.net.clock);
            let folders = self.net.folders();
            format!(
                "{:?}|{:?}",
                folders.view(clock.as_ref()),
                folders.status_text()
            )
        };
        if self.last_seen.as_ref() != Some(&seen) {
            self.last_seen = Some(seen);
            self.net.notify();
        }
    }

    fn push(&self, command: NetworkCommand) {
        push(&self.shared, self.writer.as_ref(), command);
    }
}

/// Queues `command` for the writer and wakes it.
fn push(shared: &Shared, writer: Option<&Thread>, command: NetworkCommand) {
    shared.commands.push(Command::Network(command));
    if let Some(writer) = writer {
        writer.unpark();
    }
}

/// The folders from `mount_point` down to `path` (a folder on the share
/// mounted there), as entries keyed on `volume`, each the next one's
/// parent; the first one's parent is the writer's to set.
fn chain_for(mount_point: &Path, path: &Path, volume: VolumeId) -> Vec<fx_model::Entry> {
    let mut names: Vec<String> = Vec::new();
    names.push(
        mount_point
            .file_name()
            .map_or_else(|| "/".to_string(), |n| n.to_string_lossy().into_owned()),
    );
    if let Ok(rel) = path.strip_prefix(mount_point) {
        names.extend(rel.iter().map(|n| n.to_string_lossy().into_owned()));
    }
    let last = names.len() - 1;
    let mut chain = Vec::with_capacity(names.len());
    let mut parent = None;
    for (i, name) in names.iter().enumerate() {
        let key = folder_key(volume, last - i);
        chain.push(chain_entry(key, parent, name));
        parent = Some(key);
    }
    chain
}

/// One walk, run on its own thread.
struct WalkThread {
    reader: Arc<dyn DirReader>,
    root: WalkRoot,
    options: WalkOptions,
    rules: FolderRules,
    index_root: PathBuf,
    cancel: Arc<AtomicBool>,
    listed: Arc<AtomicU64>,
    shared: Arc<Shared>,
    writer: Option<Thread>,
    volume: VolumeId,
}

impl WalkThread {
    fn run(self) -> WalkOutcome {
        qos::set_current_thread_class(qos::ThreadClass::Utility);
        let compiled = self.rules.compile().ok();
        let index_root = self.index_root.clone();
        let keep = |dir: &Path, e: &fx_fs::network::ListedEntry| {
            let Some(rules) = compiled.as_ref().filter(|r| !r.is_empty()) else {
                return true;
            };
            let path = dir.join(&e.name);
            let is_dir = e.kind == EntryKind::Dir;
            match rules.path_verdict(&index_root, &path, is_dir) {
                PathVerdict::Included => true,
                // A folder on the way to one added back is walked.
                PathVerdict::LeftOut => {
                    is_dir && rules.folder_state(&path) == fx_fs::FolderState::PathOnly
                }
                PathVerdict::Pruned(_) => false,
            }
        };
        let report = walk_with(
            Arc::clone(&self.reader),
            &self.root,
            &self.options,
            &keep,
            &self.cancel,
            &mut |chunk| {
                self.listed
                    .fetch_add(chunk.entries.len() as u64, Ordering::SeqCst);
                push(
                    &self.shared,
                    self.writer.as_ref(),
                    NetworkCommand::Chunk {
                        volume: self.volume,
                        entries: chunk.entries,
                        unread: chunk.unread,
                    },
                );
            },
        );
        let end = match report.end {
            WalkEnd::Finished => Ended::Finished,
            WalkEnd::NotAnswering { .. } => Ended::NotAnswering,
            WalkEnd::Gone(_) => Ended::Gone,
            WalkEnd::Stopped => Ended::Stopped,
        };
        WalkOutcome {
            end,
            entries: report.entries,
        }
    }
}
