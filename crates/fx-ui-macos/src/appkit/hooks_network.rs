//! The hook of runs 6.1 and 6.2, network folders: network folders, their schedules and rescans.
//!
//! This is the one file that feature fills in. The Settings tabs have saved
//! the change to the settings file already; the hook makes the engine's
//! network folders follow the settings' list.
//! [`handle`] gets `AddNetworkFolder`, `RemoveNetworkFolder`, `SetSchedule`, `RescanNow` and `RescanAll`
//! (see [`crate::settings_pages::SettingsAction`]) on the main thread;
//! [`start`] runs once at launch with the engine and the publisher of this
//! part's live state; [`engine_changed`] runs if the app switches engines.
//!
//! - The app hands the hook the saved settings' folders before the engine
//!   opens ([`settings_at_open`]); [`start`] starts the engine's network
//!   thread (`Engine::start_network_folders`, which restores the folders
//!   saved beside the store) and makes its folders follow the settings
//!   ([`sync`]): a folder the settings no longer list is removed, a
//!   schedule that changed is set, and a folder the engine lacks is added
//!   once its share is mounted ([`mounted_path`]). A limited launch (no
//!   Full Disk Access) starts none: that engine leaves `/Volumes` out, and
//!   the Network tab says the folders need access.
//! - The tab's types map to the engine's in one place: [`engine_schedule`],
//!   [`same_folder`] (the tab names a folder by the mount table's server
//!   and share as written there; the engine by the share's identity, the
//!   server in lower case and the share decoded), [`live_of`] and
//!   [`status_line`].
//! - A thread per engine waits for the engine's network reports
//!   (`Engine::subscribe_network`) and publishes every folder's state to
//!   the Network tab (`LivePublisher::network`) and, while a folder is
//!   walked, the status bar's busy line ("Rescanning Media… 42,000 of about
//!   182,340"); every [`RETRY`] it adds the folders whose share came back.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use fx_engine::network_jobs::{FolderState, FolderView};
use fx_engine::schedule::Schedule as EngineSchedule;
use fx_engine::{Engine, NetworkError, NetworkSetup};
use fx_fs::network::{DirReader, MountedShare, ShareMounts};
use fx_fs_macos::network::{BulkReader, MacShareMounts};
use fx_fs_macos::volumes::ShareIdentity;

use super::settings_hooks::{Ctx, LivePublisher, Start};
use super::window;
use crate::APP_NAME;
use crate::formats::group_thousands;
use crate::network_folder::{NetworkFolder, NetworkKey, Schedule};
use crate::settings::Settings;
use crate::settings_pages::{NetworkLive, NetworkState, SettingsAction};

/// How often the folders the engine lacks (their share wasn't mounted)
/// are tried again, and the tab's state looked at without a report.
pub(crate) const RETRY: Duration = Duration::from_secs(2);

/// The engine, the platform it lists shares with, and the settings'
/// folders as last given.
struct State {
    engine: Option<Arc<Engine>>,
    mounts: Option<Arc<dyn ShareMounts>>,
    live: LivePublisher,
    folders: Vec<NetworkFolder>,
}

static STATE: Mutex<State> = Mutex::new(State {
    engine: None,
    mounts: None,
    live: LivePublisher,
    folders: Vec::new(),
});

/// Which publishing thread is current: one per engine, the last started.
static WATCH: AtomicU64 = AtomicU64::new(0);

/// The status bar's busy line as this hook last set it.
static STATUS: Mutex<Option<String>> = Mutex::new(None);

fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(&mut STATE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Takes the saved settings' network folders, before the engine opens.
pub(crate) fn settings_at_open(settings: &Settings) {
    state(|s| s.folders.clone_from(&settings.network_folders));
}

/// Called once at launch, on the main thread. Keep `start.live` (it is
/// `Copy` and usable from any thread) and attach to `start.engine`, unless
/// it is the limited engine: that one leaves `/Volumes` out, so a network
/// folder's entries would have nowhere to go, and the Network tab says the
/// folders need Full Disk Access instead (the owner, 4 Dec 2026). The
/// full-access engine comes through [`engine_changed`].
pub(crate) fn start(start: &Start) {
    state(|s| s.live = start.live);
    if start.limited {
        return;
    }
    if let Some(engine) = &start.engine {
        attach(
            engine,
            Arc::new(BulkReader),
            Arc::new(MacShareMounts) as Arc<dyn ShareMounts>,
        );
    }
}

/// Called when the app switches to another engine (the full-access engine
/// after a limited launch).
pub(crate) fn engine_changed(engine: &Arc<Engine>) {
    attach(
        engine,
        Arc::new(BulkReader),
        Arc::new(MacShareMounts) as Arc<dyn ShareMounts>,
    );
}

/// Called on the main thread for each action of this part, after its change
/// was saved: `ctx.settings` holds the new settings.
pub(crate) fn handle(action: SettingsAction, ctx: &Ctx<'_>) {
    let (engine, mounts, folders) = state(|s| {
        s.folders.clone_from(&ctx.settings.network_folders);
        (s.engine.clone(), s.mounts.clone(), s.folders.clone())
    });
    let (Some(engine), Some(mounts)) = (engine, mounts) else {
        return;
    };
    match action {
        SettingsAction::AddNetworkFolder(_)
        | SettingsAction::RemoveNetworkFolder(_)
        | SettingsAction::SetSchedule(..) => sync(&engine, mounts.as_ref(), &folders),
        SettingsAction::RescanNow(key) => {
            if let Some(view) = engine
                .network_folders()
                .into_iter()
                .find(|v| same_folder(&key, v))
            {
                engine.rescan_network_folder(view.id);
            }
        }
        SettingsAction::RescanAll => engine.rescan_network_folders(),
        _ => {}
    }
    publish(&engine, &folders, ctx.live);
}

/// Starts `engine`'s network folders over `reader` and `mounts`, makes
/// them follow the settings and starts the thread that publishes their
/// state.
fn attach(engine: &Arc<Engine>, reader: Arc<dyn DirReader>, mounts: Arc<dyn ShareMounts>) {
    let setup = NetworkSetup::new(reader, Arc::clone(&mounts));
    match engine.start_network_folders(setup) {
        Ok(()) | Err(NetworkError::AlreadyStarted) => {}
        Err(e) => {
            eprintln!("{APP_NAME}: network folders not started: {e}");
            return;
        }
    }
    let (live, folders) = state(|s| {
        s.engine = Some(Arc::clone(engine));
        s.mounts = Some(Arc::clone(&mounts));
        (s.live, s.folders.clone())
    });
    sync(engine, mounts.as_ref(), &folders);
    let reports = engine.subscribe_network();
    let watch = WATCH.fetch_add(1, Ordering::SeqCst) + 1;
    let engine = Arc::clone(engine);
    let spawned = thread::Builder::new()
        .name("fx-ui-network".into())
        .spawn(move || {
            let mut last = None;
            loop {
                if WATCH.load(Ordering::SeqCst) != watch {
                    return;
                }
                let folders = state(|s| s.folders.clone());
                let views = engine.network_folders();
                if folders
                    .iter()
                    .any(|f| !views.iter().any(|v| same_folder(&f.key(), v)))
                {
                    sync(&engine, mounts.as_ref(), &folders);
                }
                let now = shown(&engine.network_folders(), &folders);
                if last.as_ref() != Some(&now) {
                    live.network(now.0.clone());
                    show_status(now.1.clone());
                    last = Some(now);
                }
                match reports.recv_timeout(RETRY) {
                    Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                    // The engine stopped.
                    Err(RecvTimeoutError::Disconnected) => {
                        show_status(None);
                        return;
                    }
                }
            }
        });
    if let Err(e) = spawned {
        eprintln!("{APP_NAME}: network folders' state not shown: {e}");
    }
}

/// Makes `engine`'s network folders follow the settings' `folders`: a
/// folder they no longer list is removed (its entries leave the index), a
/// changed schedule is set, and a folder the engine lacks is added when its
/// share is mounted, then walked.
fn sync(engine: &Engine, mounts: &dyn ShareMounts, folders: &[NetworkFolder]) {
    let views = engine.network_folders();
    for view in &views {
        if !folders.iter().any(|f| same_folder(&f.key(), view)) {
            engine.remove_network_folder(view.id);
        }
    }
    let mut shares = None;
    for folder in folders {
        let want = engine_schedule(folder.schedule);
        let key = folder.key();
        if let Some(view) = views.iter().find(|v| same_folder(&key, v)) {
            if view.schedule != want {
                engine.set_network_schedule(view.id, want);
            }
            continue;
        }
        let shares = shares.get_or_insert_with(|| mounts.mounted().unwrap_or_default());
        let Some(path) = mounted_path(&key, shares) else {
            continue;
        };
        match engine.add_network_folder(&path) {
            Ok(id) => {
                if want != EngineSchedule::DEFAULT {
                    engine.set_network_schedule(id, want);
                }
            }
            // Inside or around another folder on its share: the tab
            // shows it as not connected.
            Err(NetworkError::Overlaps(_) | NetworkError::NotOnAShare) => {}
            Err(e) => eprintln!("{APP_NAME}: network folder not added: {e}"),
        }
    }
}

/// What the tab and the status bar show: every settings folder the engine
/// has, by the tab's key, and the busy line of the one being walked.
fn shown(
    views: &[FolderView],
    folders: &[NetworkFolder],
) -> (HashMap<NetworkKey, NetworkLive>, Option<String>) {
    let mut map = HashMap::new();
    let mut status = None;
    for folder in folders {
        let key = folder.key();
        if let Some(view) = views.iter().find(|v| same_folder(&key, v)) {
            status = status.or_else(|| status_line(&folder.name, view));
            map.insert(key, live_of(view));
        }
    }
    (map, status)
}

/// Publishes what the tab and the status bar show for `engine` now.
fn publish(engine: &Engine, folders: &[NetworkFolder], live: LivePublisher) {
    let (map, status) = shown(&engine.network_folders(), folders);
    live.network(map);
    show_status(status);
}

/// Sets the status bar's busy line for this part (`None`: this part shows
/// none), when it changed.
fn show_status(text: Option<String>) {
    let mut last = STATUS.lock().unwrap_or_else(PoisonError::into_inner);
    if *last == text {
        return;
    }
    last.clone_from(&text);
    window::set_status_activity(window::StatusPart::Network, text);
}

/// The engine's schedule for the tab's.
pub(crate) fn engine_schedule(schedule: Schedule) -> EngineSchedule {
    match schedule {
        Schedule::EveryHours(hours) => EngineSchedule::every(u32::from(hours)),
        Schedule::DailyAt(t) => EngineSchedule::daily(t.hour, t.minute),
        Schedule::Manual => EngineSchedule::Manual,
    }
}

/// The server and share of the tab's `key` as the engine names them: the
/// server in lower case without a Bonjour service type, the share decoded
/// (`ShareIdentity`, as the engine reads the mount table).
fn identity(key: &NetworkKey) -> (String, String) {
    ShareIdentity::parse("smbfs", &format!("//{}/{}", key.server, key.share)).map_or_else(
        || (key.server.to_lowercase(), key.share.clone()),
        |id| (id.server, id.share),
    )
}

/// Whether the share named `server` and `share` (as the engine names
/// them) is the tab's `key`'s. An NFS share is named by its exported path
/// in the engine and by that path's last part in the tab.
fn same_share(key: &NetworkKey, server: &str, share: &str) -> bool {
    let (want_server, want_share) = identity(key);
    let last = share.rsplit('/').next().unwrap_or(share);
    want_server == server.to_lowercase()
        && (want_share.to_lowercase() == share.to_lowercase()
            || want_share.to_lowercase() == last.to_lowercase())
}

/// Whether the engine's folder `view` is the tab's folder `key`: the same
/// share and the same path inside it.
pub(crate) fn same_folder(key: &NetworkKey, view: &FolderView) -> bool {
    key.path_in_share == view.path && same_share(key, &view.server, &view.share)
}

/// Where the tab's folder `key` is on this Mac now: inside the mounted
/// share in `shares` that is its share; `None` while it isn't mounted.
pub(crate) fn mounted_path(key: &NetworkKey, shares: &[MountedShare]) -> Option<PathBuf> {
    shares
        .iter()
        .find(|s| same_share(key, &s.server, &s.name))
        .map(|s| join_inside(&s.mount_point, &key.path_in_share))
}

fn join_inside(mount: &Path, inside: &Path) -> PathBuf {
    if inside.as_os_str().is_empty() {
        mount.to_path_buf()
    } else {
        mount.join(inside)
    }
}

/// What the Network tab shows for the engine's folder `view`. A folder
/// waiting for its turn shows as connected; a first walk counts against
/// what it listed so far.
pub(crate) fn live_of(view: &FolderView) -> NetworkLive {
    let state = match view.state {
        FolderState::Ready | FolderState::Queued => NetworkState::Connected,
        FolderState::Scanning { listed, expected } => NetworkState::Rescanning {
            scanned: listed,
            total: expected.unwrap_or(listed).max(listed),
        },
        FolderState::NotAnswering { .. } => NetworkState::NotAnswering {
            after_items: view.stopped_after,
        },
        FolderState::NotConnected => NetworkState::NotConnected,
    };
    NetworkLive {
        state,
        items: view.last_scan.map_or(0, |l| l.items),
        last_scan: view.last_scan.map(|l| l.finished),
    }
}

/// The status bar's busy line while `view`, named `name`, is walked:
/// "Rescanning Media… 42,000 of about 182,340", or "… 42,000 items" before
/// a first count; `None` otherwise.
pub(crate) fn status_line(name: &str, view: &FolderView) -> Option<String> {
    let FolderState::Scanning { listed, expected } = view.state else {
        return None;
    };
    let count = |n: u64| group_thousands(usize::try_from(n).unwrap_or(usize::MAX));
    Some(match expected {
        Some(total) if total > listed => format!(
            "Rescanning {name}\u{2026} {} of about {}",
            count(listed),
            count(total)
        ),
        _ => format!("Rescanning {name}\u{2026} {} items", count(listed)),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::time::Instant;

    use fx_engine::EngineConfig;
    use fx_engine::network_jobs::{FolderId, LastScan};
    use fx_fs::FolderRules;
    use fx_fs_macos::enumerator::MacScanner;
    use fx_fs_macos::fsevents::source::FsEventsSource;
    use fx_fs_macos::fsevents::stream::StreamConfig;
    use fx_fs_macos::path_stat::MacPathStat;
    use fx_fs_macos::scan::ScanOptions;

    use super::super::settings_hooks::live_snapshot;
    use super::*;
    use crate::network_folder::TimeOfDay;

    fn key(server: &str, share: &str, path: &str) -> NetworkKey {
        NetworkKey {
            server: server.to_owned(),
            share: share.to_owned(),
            path_in_share: PathBuf::from(path),
        }
    }

    fn view(server: &str, share: &str, path: &str, state: FolderState) -> FolderView {
        FolderView {
            id: FolderId(0),
            label: "Media".to_owned(),
            server: server.to_owned(),
            share: share.to_owned(),
            path: PathBuf::from(path),
            mounted_at: None,
            schedule: EngineSchedule::DEFAULT,
            last_scan: None,
            state,
            next_due: None,
            stopped_after: 0,
        }
    }

    #[test]
    fn the_tabs_schedules_are_the_engines() {
        for (tab, engine) in [
            (Schedule::EveryHours(1), EngineSchedule::Every { hours: 1 }),
            (Schedule::EveryHours(2), EngineSchedule::Every { hours: 2 }),
            (Schedule::EveryHours(6), EngineSchedule::Every { hours: 6 }),
            (
                Schedule::EveryHours(12),
                EngineSchedule::Every { hours: 12 },
            ),
            (Schedule::default(), EngineSchedule::DEFAULT),
            (
                Schedule::DailyAt(TimeOfDay {
                    hour: 23,
                    minute: 59,
                }),
                EngineSchedule::Daily {
                    hour: 23,
                    minute: 59,
                },
            ),
            (Schedule::Manual, EngineSchedule::Manual),
        ] {
            assert_eq!(engine_schedule(tab), engine, "{tab:?}");
        }
    }

    #[test]
    fn a_tab_folder_is_the_engine_folder_on_the_same_share_and_path() {
        let engine = view("nas.local", "TV Shows", "Drama", FolderState::Ready);
        // As the mount table writes the source: encoded, any case, a
        // Bonjour name.
        assert!(same_folder(
            &key("NAS._smb._tcp.local", "TV%20Shows", "Drama"),
            &engine
        ));
        assert!(same_folder(&key("nas.local", "tv shows", "Drama"), &engine));
        assert!(!same_folder(&key("nas.local", "TV Shows", ""), &engine));
        assert!(!same_folder(
            &key("other.local", "TV Shows", "Drama"),
            &engine
        ));
        assert!(!same_folder(&key("nas.local", "Films", "Drama"), &engine));
        // NFS: the engine keeps the exported path, the tab its last part.
        let nfs = view("server", "export/media", "", FolderState::Ready);
        assert!(same_folder(&key("server", "media", ""), &nfs));
    }

    #[test]
    fn a_folder_is_found_inside_its_share_wherever_it_is_mounted() {
        let shares = [
            MountedShare {
                key: "nas.local/films".into(),
                server: "nas.local".into(),
                name: "Films".into(),
                mount_point: PathBuf::from("/Volumes/Films"),
            },
            MountedShare {
                key: "nas.local/tv shows".into(),
                server: "nas.local".into(),
                name: "TV Shows".into(),
                mount_point: PathBuf::from("/Volumes/TV Shows-1"),
            },
        ];
        assert_eq!(
            mounted_path(&key("nas.local", "TV%20Shows", "Drama"), &shares),
            Some(PathBuf::from("/Volumes/TV Shows-1/Drama"))
        );
        assert_eq!(
            mounted_path(&key("nas.local", "Films", ""), &shares),
            Some(PathBuf::from("/Volumes/Films"))
        );
        assert_eq!(mounted_path(&key("nas.local", "Music", ""), &shares), None);
    }

    #[test]
    fn the_tab_shows_the_engines_states() {
        let last = LastScan {
            started: 100,
            finished: 160,
            items: 182_340,
        };
        let with = |state: FolderState| FolderView {
            last_scan: Some(last),
            stopped_after: 1_204,
            ..view("nas.local", "Media", "", state)
        };
        let live = |state| NetworkLive {
            state,
            items: 182_340,
            last_scan: Some(160),
        };
        assert_eq!(
            live_of(&with(FolderState::Ready)),
            live(NetworkState::Connected)
        );
        assert_eq!(
            live_of(&with(FolderState::Queued)),
            live(NetworkState::Connected)
        );
        assert_eq!(
            live_of(&with(FolderState::Scanning {
                listed: 42_000,
                expected: Some(182_340),
            })),
            live(NetworkState::Rescanning {
                scanned: 42_000,
                total: 182_340,
            })
        );
        assert_eq!(
            live_of(&with(FolderState::NotAnswering { since: 200 })),
            live(NetworkState::NotAnswering { after_items: 1_204 })
        );
        assert_eq!(
            live_of(&with(FolderState::NotConnected)),
            live(NetworkState::NotConnected)
        );
        // A first walk: no last scan, counted against itself.
        assert_eq!(
            live_of(&view(
                "nas.local",
                "Media",
                "",
                FolderState::Scanning {
                    listed: 900,
                    expected: None,
                },
            )),
            NetworkLive {
                state: NetworkState::Rescanning {
                    scanned: 900,
                    total: 900,
                },
                items: 0,
                last_scan: None,
            }
        );
    }

    #[test]
    fn the_status_bar_names_the_folder_being_walked() {
        let walking = |listed, expected| {
            view(
                "nas.local",
                "Media",
                "",
                FolderState::Scanning { listed, expected },
            )
        };
        assert_eq!(
            status_line("Media", &walking(42_000, Some(182_340))).as_deref(),
            Some("Rescanning Media\u{2026} 42,000 of about 182,340")
        );
        assert_eq!(
            status_line("Media", &walking(1_200, None)).as_deref(),
            Some("Rescanning Media\u{2026} 1,200 items")
        );
        assert_eq!(
            status_line("Media", &walking(200_000, Some(182_340))).as_deref(),
            Some("Rescanning Media\u{2026} 200,000 items")
        );
        assert_eq!(
            status_line("Media", &view("nas.local", "Media", "", FolderState::Ready)),
            None
        );
    }

    /// The mount table of the end-to-end test: one share, `nas.local`'s
    /// Media, mounted at a local folder.
    struct OneShare(PathBuf);

    impl ShareMounts for OneShare {
        fn mounted(&self) -> io::Result<Vec<MountedShare>> {
            Ok(vec![MountedShare {
                key: "nas.local/media".into(),
                server: "nas.local".into(),
                name: "Media".into(),
                mount_point: self.0.clone(),
            }])
        }
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn found(engine: &Engine, query: &str) -> usize {
        engine
            .search(
                query,
                fx_engine::QueryOptions::default(),
                fx_sort::SortKey::Path,
                fx_sort::Direction::Ascending,
                0,
                100,
            )
            .map_or(0, |page| page.total)
    }

    /// In limited mode (no Full Disk Access) the app leaves `/Volumes` out
    /// of its index, so the hook starts no network folders: nothing is
    /// walked that search could never show (the owner, 4 Dec 2026). The
    /// full-access engine the app switches to once access is granted gets
    /// them ([`engine_changed`]).
    #[test]
    fn a_limited_launch_starts_no_network_folders() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "fx-ui-network-limited-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(dir.join("a")).unwrap();
        let root = fs::canonicalize(&dir).unwrap();
        let mut stream = StreamConfig::new(root.clone());
        stream.path_filter = Some(root.clone());
        let engine = Arc::new(
            Engine::open(
                EngineConfig::new(&root),
                FsEventsSource::new(stream),
                MacPathStat::new(),
                MacScanner::new(ScanOptions::default()),
            )
            .expect("engine"),
        );
        start(&Start {
            engine: Some(Arc::clone(&engine)),
            live: LivePublisher,
            limited: true,
        });
        // Not started: the engine takes a first start now.
        let setup = NetworkSetup::new(
            Arc::new(BulkReader),
            Arc::new(OneShare(root.join("a"))) as Arc<dyn ShareMounts>,
        );
        assert!(matches!(engine.start_network_folders(setup), Ok(())));
        drop(engine);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The hook end to end with the real reader over a local folder that a
    /// fake mount table calls a share: the settings' folder is added and
    /// walked, the tab sees it connected with its count, a schedule change
    /// and Rescan Now reach the engine, and a folder the settings drop
    /// leaves the index.
    #[test]
    fn the_network_tab_actions_reach_the_engine_and_its_state_the_tab() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("fx-ui-network-hook-{}-{nanos}", std::process::id()));
        for file in [
            "Volumes/Media/Shows/episode1.mkv",
            "Volumes/Media/Shows/episode2.mkv",
        ] {
            let p = dir.join(file);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"x").unwrap();
        }
        let root = fs::canonicalize(&dir).unwrap();
        let volumes = root.join("Volumes");
        let media = volumes.join("Media");
        // The disk scanner stays out of the "share", as it stays out of a
        // network mount.
        let scan = ScanOptions {
            exclusions: FolderRules {
                left_out: vec![media.clone()],
                ..FolderRules::default()
            }
            .compile()
            .unwrap(),
            ..ScanOptions::default()
        };
        let mut stream = StreamConfig::new(root.clone());
        stream.path_filter = Some(root.clone());
        stream.no_defer = true;
        let engine = Arc::new(
            Engine::open(
                EngineConfig::new(&root)
                    .with_batch_window(Duration::from_millis(50))
                    .with_volumes_folder(&volumes),
                FsEventsSource::new(stream),
                MacPathStat::new(),
                MacScanner::new(scan),
            )
            .expect("engine"),
        );
        wait_until("the first scan", || {
            engine.snapshot().index().live_count() > 1
        });

        let mut folder = NetworkFolder::new("nas.local", "Media", Path::new(""), &media);
        let settings = Settings {
            network_folders: vec![folder.clone()],
            ..Settings::default()
        };
        settings_at_open(&settings);
        attach(
            &engine,
            Arc::new(BulkReader),
            Arc::new(OneShare(media.clone())) as Arc<dyn ShareMounts>,
        );
        wait_until("walked and searchable", || found(&engine, "episode") == 2);
        let key = folder.key();
        wait_until("connected in the tab", || {
            live_snapshot().network.get(&key).is_some_and(|l| {
                l.state == NetworkState::Connected && l.items == 3 && l.last_scan.is_some()
            })
        });

        // Every 2 hours; then Rescan Now.
        folder.schedule = Schedule::EveryHours(2);
        let settings = Settings {
            network_folders: vec![folder.clone()],
            ..Settings::default()
        };
        let ctx = Ctx {
            settings: &settings,
            live: LivePublisher,
        };
        handle(
            SettingsAction::SetSchedule(key.clone(), folder.schedule),
            &ctx,
        );
        assert_eq!(
            engine.network_folders()[0].schedule,
            EngineSchedule::Every { hours: 2 }
        );
        let first = engine.network_folders()[0].last_scan.unwrap();
        fs::write(media.join("Shows/episode3.mkv"), b"x").unwrap();
        handle(SettingsAction::RescanNow(key.clone()), &ctx);
        wait_until("rescanned", || found(&engine, "episode") == 3);
        wait_until("the new count in the tab", || {
            live_snapshot()
                .network
                .get(&key)
                .is_some_and(|l| l.items == 4)
        });
        assert!(engine.network_folders()[0].last_scan.unwrap().started >= first.started);

        // Removed from the settings: out of the index and the tab.
        let none = Settings::default();
        handle(
            SettingsAction::RemoveNetworkFolder(key.clone()),
            &Ctx {
                settings: &none,
                live: LivePublisher,
            },
        );
        wait_until("removed", || found(&engine, "episode") == 0);
        assert!(engine.network_folders().is_empty());
        assert!(!live_snapshot().network.contains_key(&key));

        WATCH.fetch_add(1, Ordering::SeqCst);
        state(|s| {
            s.engine = None;
            s.mounts = None;
        });
        let _ = fs::remove_dir_all(&dir);
    }
}
