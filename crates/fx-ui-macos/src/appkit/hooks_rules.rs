//! The hook of run 2.29, folder rules: leave-out and add-back folders and name patterns.
//!
//! This is the one file that feature fills in. The Settings tabs have saved
//! the change to the settings file already; the hook hands the whole rule
//! set to the engine, which applies the difference in place.
//! [`handle`] gets `LeaveOutFolders`, `SearchFolderAgain`, `AddBackFolders`, `LeaveFolderOutAgain`, `AddPattern`, `RemovePattern` and `AddProfile`
//! (see [`crate::settings_pages::SettingsAction`]) on the main thread;
//! [`start`] runs once at launch with the engine and the publisher of this
//! part's live state; [`engine_changed`] runs if the app switches engines.
//!
//! - The engine opens with the saved rules ([`rules_at_open`], from the
//!   app's `EngineConfig`), so a launch applies only what changed since the
//!   index was saved.
//! - Every action of this part changes the saved lists; [`handle`] hands
//!   the engine the rules they make ([`folder_rules`]) with
//!   `Engine::set_folder_rules`, which returns at once: the engine's writer
//!   takes newly left-out entries out with no walk and scans only what
//!   comes back, while searches keep running.
//! - A thread per engine forwards the engine's [`RulesProgress`] reports
//!   to the Exclude tab's status line ([`tab_line`]: "Leaving 12,408 items
//!   out of search…", "Searching 1,204 items again…") and the status bar's
//!   busy line ([`status_line`]: "Applying folder rules…"), at most every
//!   [`THROTTLE`] ([`Throttle`]), until the change is done.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use fx_engine::{Engine, RulesProgress};
use fx_fs::{FolderRules, parse_pattern};

use super::settings_hooks::{Ctx, LivePublisher, Start};
use super::window;
use crate::APP_NAME;
use crate::settings::Settings;
use crate::settings_pages::{Applying, SettingsAction};

/// The status bar's busy line while the engine applies a change of rules.
pub(crate) const STATUS_APPLYING: &str = "Applying folder rules\u{2026}";

/// How often, at most, a running change's counts are redrawn.
pub(crate) const THROTTLE: Duration = Duration::from_millis(100);

/// The engine the rules go to, and the rules as the settings last gave
/// them; `opened` is what the latest engine was opened with.
struct State {
    engine: Option<Arc<Engine>>,
    latest: FolderRules,
    opened: FolderRules,
}

static STATE: Mutex<State> = Mutex::new(State {
    engine: None,
    latest: FolderRules {
        left_out: Vec::new(),
        added_back: Vec::new(),
        patterns: Vec::new(),
    },
    opened: FolderRules {
        left_out: Vec::new(),
        added_back: Vec::new(),
        patterns: Vec::new(),
    },
});

/// Which forwarding thread is current: one per engine, the last started.
static WATCH: AtomicU64 = AtomicU64::new(0);

/// Whether the status bar's busy line is this hook's.
static SHOWING: AtomicBool = AtomicBool::new(false);

fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(&mut STATE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The engine's rules for the saved settings: the Exclude tab's two folder
/// lists and its Names list. A pattern the engine's syntax refuses
/// (`fx_fs::parse_pattern`, stricter than the tab's own check: `*` would
/// leave out every item) and a folder that isn't an absolute path are left
/// out of the rules, so the others still apply.
pub(crate) fn folder_rules(settings: &Settings) -> FolderRules {
    let absolute = |folders: &[PathBuf]| -> Vec<PathBuf> {
        folders
            .iter()
            .filter(|p| p.is_absolute())
            .cloned()
            .collect()
    };
    FolderRules {
        left_out: absolute(&settings.left_out_folders),
        added_back: absolute(&settings.added_back_folders),
        patterns: settings
            .name_patterns
            .iter()
            .map(|p| p.trim())
            .filter(|p| parse_pattern(p).is_ok())
            .map(str::to_owned)
            .collect(),
    }
}

/// The rules an engine opens with: the ones `settings` make, or, with
/// `None` (an engine opened later, such as the full-access one), the ones
/// the settings last gave. Rules that don't compile (none should, after
/// [`folder_rules`]) give way to none, so the app still opens.
pub(crate) fn rules_at_open(settings: Option<&Settings>) -> FolderRules {
    state(|s| {
        if let Some(settings) = settings {
            s.latest = folder_rules(settings);
        }
        let rules = match s.latest.compile() {
            Ok(_) => s.latest.clone(),
            Err(e) => {
                eprintln!("{APP_NAME}: folder rules not applied: {e}");
                FolderRules::default()
            }
        };
        s.opened = rules.clone();
        rules
    })
}

/// What the Exclude tab's status line shows for `progress`: the items
/// leaving search or coming back; `None` while there is no count to show
/// (working the change out, nothing found yet) and once it is done.
pub(crate) fn tab_line(progress: &RulesProgress) -> Option<Applying> {
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    match *progress {
        RulesProgress::LeavingOut { items } => Some(Applying {
            items: count(items),
            leaving: true,
        }),
        RulesProgress::AddingBack { items, .. } if items > 0 => Some(Applying {
            items: count(items),
            leaving: false,
        }),
        _ => None,
    }
}

/// The status bar's busy line for `progress`: [`STATUS_APPLYING`] until the
/// change is done.
pub(crate) fn status_line(progress: &RulesProgress) -> Option<String> {
    (!matches!(progress, RulesProgress::Done { .. })).then(|| STATUS_APPLYING.to_owned())
}

/// Spaces out the reports a running change sends (one per folder brought
/// back), so the Settings window redraws at most every [`THROTTLE`]:
/// `Applying` and `Done` pass at once, a count waits for its turn, and the
/// newest count waiting replaces the older one.
#[derive(Debug)]
pub(crate) struct Throttle {
    last: Option<Instant>,
    waiting: Option<RulesProgress>,
}

impl Throttle {
    pub(crate) fn new() -> Throttle {
        Throttle {
            last: None,
            waiting: None,
        }
    }

    /// Takes `report`, received at `now`: returns what to show now, if
    /// anything.
    pub(crate) fn offer(&mut self, report: RulesProgress, now: Instant) -> Option<RulesProgress> {
        let count = matches!(
            report,
            RulesProgress::LeavingOut { .. } | RulesProgress::AddingBack { .. }
        );
        let turn = self.last.is_none_or(|t| now.duration_since(t) >= THROTTLE);
        if count && !turn {
            self.waiting = Some(report);
            return None;
        }
        self.waiting = None;
        self.last = Some(now);
        Some(report)
    }

    /// How long until the count waiting is due; `None` when none waits.
    pub(crate) fn wait(&self, now: Instant) -> Option<Duration> {
        self.waiting.as_ref()?;
        let since = self.last.map_or(THROTTLE, |t| now.duration_since(t));
        Some(THROTTLE.saturating_sub(since))
    }

    /// The count waiting, once its turn has come at `now`.
    pub(crate) fn due(&mut self, now: Instant) -> Option<RulesProgress> {
        if self.wait(now)? > Duration::ZERO {
            return None;
        }
        self.last = Some(now);
        self.waiting.take()
    }
}

/// Shows `progress` on the Exclude tab and the status bar.
fn publish(live: LivePublisher, progress: &RulesProgress) {
    live.rules(tab_line(progress));
    match status_line(progress) {
        Some(text) => {
            SHOWING.store(true, Ordering::Release);
            window::set_status_activity(Some(text));
        }
        // Clears only its own line, not another part's.
        None => {
            if SHOWING.swap(false, Ordering::AcqRel) {
                window::set_status_activity(None);
            }
        }
    }
}

/// Forwards `engine`'s reports, from a thread of their own, until the
/// engine goes away or another one replaces it.
fn watch(engine: &Arc<Engine>, live: LivePublisher) {
    let id = WATCH.fetch_add(1, Ordering::AcqRel) + 1;
    let reports = engine.subscribe_rules();
    // A launch with other rules than the index was saved with starts at
    // `Applying`; reports from now on come through `reports`.
    publish(live, &engine.rules_progress());
    let spawned = thread::Builder::new()
        .name("fx-rules-progress".into())
        .spawn(move || forward(&reports, live, id));
    if let Err(e) = spawned {
        eprintln!("{APP_NAME}: no folder rules progress: {e}");
    }
}

fn forward(reports: &Receiver<RulesProgress>, live: LivePublisher, id: u64) {
    let mut throttle = Throttle::new();
    loop {
        let wait = throttle
            .wait(Instant::now())
            .unwrap_or(Duration::from_secs(3600));
        let shown = match reports.recv_timeout(wait) {
            Ok(report) => throttle.offer(report, Instant::now()),
            Err(RecvTimeoutError::Timeout) => throttle.due(Instant::now()),
            // The engine is gone.
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if WATCH.load(Ordering::Acquire) != id {
            // Another engine took over.
            return;
        }
        if let Some(progress) = shown {
            publish(live, &progress);
        }
    }
}

/// Called once at launch, on the main thread. Keep `start.live` (it is
/// `Copy` and usable from any thread) and attach to `start.engine`.
pub(crate) fn start(start: &Start) {
    if let Some(engine) = &start.engine {
        attach(engine, start.live);
    }
}

/// Called when the app switches to another engine (the full-access engine
/// after a limited launch).
pub(crate) fn engine_changed(engine: &Arc<Engine>) {
    attach(engine, LivePublisher);
}

/// Makes `engine` the one the rules go to and forwards its reports. Rules
/// the settings gave after it was opened go to it now.
fn attach(engine: &Arc<Engine>, live: LivePublisher) {
    let later = state(|s| {
        s.engine = Some(Arc::clone(engine));
        (!s.latest.same_as(&s.opened)).then(|| s.latest.clone())
    });
    watch(engine, live);
    if let Some(rules) = later {
        give(engine, rules);
    }
}

fn give(engine: &Engine, rules: FolderRules) {
    if let Err(e) = engine.set_folder_rules(rules) {
        eprintln!("{APP_NAME}: folder rules not applied: {e}");
    }
}

/// Called on the main thread for each action of this part, after its change
/// was saved: `ctx.settings` holds the new settings.
pub(crate) fn handle(_action: SettingsAction, ctx: &Ctx<'_>) {
    // Every action of this part changes the saved lists: the engine gets
    // the whole rule set and applies the difference.
    let rules = folder_rules(ctx.settings);
    let engine = state(|s| {
        if s.latest.same_as(&rules) {
            // Such as a pattern only the tab accepts.
            return None;
        }
        s.latest = rules.clone();
        s.engine.clone()
    });
    if let Some(engine) = engine {
        give(&engine, rules);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    use fx_engine::{EngineConfig, EngineSnapshot};
    use fx_fs::{Exclusions, VolumeEnumerator};
    use fx_fs_macos::enumerator::MacScanner;
    use fx_fs_macos::fsevents::source::FsEventsSource;
    use fx_fs_macos::fsevents::stream::StreamConfig;
    use fx_fs_macos::path_stat::MacPathStat;
    use fx_fs_macos::scan::ScanOptions;
    use fx_model::Entry;

    use super::super::settings_hooks::live_snapshot;
    use super::*;

    /// The macOS scanner, recording every folder it is asked to walk.
    struct Counting {
        scanner: MacScanner,
        walks: Arc<Mutex<Vec<PathBuf>>>,
    }

    impl VolumeEnumerator for Counting {
        fn enumerate(&self, root: &Path, sink: &mut dyn FnMut(Entry)) -> std::io::Result<()> {
            self.walks.lock().unwrap().push(root.to_path_buf());
            self.scanner.enumerate(root, sink)
        }

        fn enumerate_with_rules(
            &self,
            root: &Path,
            rules: &Exclusions,
            sink: &mut dyn FnMut(Entry),
            pruned: &mut dyn FnMut(&Path, bool),
        ) -> std::io::Result<()> {
            self.walks.lock().unwrap().push(root.to_path_buf());
            self.scanner.enumerate_with_rules(root, rules, sink, pruned)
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

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// The hook end to end with the real scanner and FSEvents: the engine
    /// opens with the saved rules, and the Exclude tab's actions leave a
    /// folder out with no walk and bring it back by walking only it, with
    /// the progress back to nothing shown once done.
    #[test]
    fn the_exclude_tab_actions_change_the_index_in_place() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("fx-ui-rules-hook-{}-{nanos}", std::process::id()));
        for file in [
            "Archive/old.txt",
            "Archive/Keep/k.txt",
            "src/main.rs",
            "web/node_modules/dep/i.js",
        ] {
            let p = dir.join(file);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"x").unwrap();
        }
        let root = fs::canonicalize(&dir).unwrap();
        let archive = root.join("Archive");
        let at_launch = settings(&[], &[], &["node_modules/"]);

        let mut stream = StreamConfig::new(root.clone());
        stream.path_filter = Some(root.clone());
        stream.no_defer = true;
        let walks = Arc::new(Mutex::new(Vec::new()));
        let engine = Engine::open(
            EngineConfig::new(&root)
                .with_batch_window(Duration::from_millis(50))
                .with_folder_rules(rules_at_open(Some(&at_launch))),
            FsEventsSource::new(stream),
            MacPathStat::new(),
            Counting {
                scanner: MacScanner::new(ScanOptions::default()),
                walks: Arc::clone(&walks),
            },
        )
        .expect("engine");
        let engine = Arc::new(engine);
        let all: BTreeSet<String> = [
            "Archive",
            "Archive/old.txt",
            "Archive/Keep",
            "Archive/Keep/k.txt",
            "src",
            "src/main.rs",
            "web",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        wait_until("the first scan, without node_modules", || {
            paths(&engine.snapshot()) == all
        });
        start(&Start {
            engine: Some(Arc::clone(&engine)),
            live: LivePublisher,
        });
        walks.lock().unwrap().clear();

        // Leave out Archive: out with no walk.
        let left_out = settings(&[archive.to_str().unwrap()], &[], &["node_modules/"]);
        handle(
            SettingsAction::LeaveOutFolders(vec![archive.clone()]),
            &Ctx {
                settings: &left_out,
                live: LivePublisher,
            },
        );
        let without: BTreeSet<String> = all
            .iter()
            .filter(|p| !p.starts_with("Archive"))
            .cloned()
            .collect();
        wait_until("Archive left out", || paths(&engine.snapshot()) == without);
        assert!(walks.lock().unwrap().is_empty(), "left out with no walk");

        // Search it again: back with one walk, of Archive only.
        handle(
            SettingsAction::SearchFolderAgain(archive.clone()),
            &Ctx {
                settings: &at_launch,
                live: LivePublisher,
            },
        );
        wait_until("Archive back", || paths(&engine.snapshot()) == all);
        assert_eq!(*walks.lock().unwrap(), [archive]);
        wait_until("the progress done", || {
            engine.rules_progress()
                == RulesProgress::Done {
                    removed: 0,
                    added: 4,
                }
                && live_snapshot().applying.is_none()
                && !SHOWING.load(Ordering::Acquire)
        });
        let _ = fs::remove_dir_all(&dir);
    }

    fn settings(left_out: &[&str], added_back: &[&str], patterns: &[&str]) -> Settings {
        Settings {
            left_out_folders: left_out.iter().map(PathBuf::from).collect(),
            added_back_folders: added_back.iter().map(PathBuf::from).collect(),
            name_patterns: patterns.iter().map(|s| (*s).to_owned()).collect(),
            ..Settings::default()
        }
    }

    #[test]
    fn the_settings_lists_make_the_rules() {
        let rules = folder_rules(&settings(
            &["/Users/me/Library", "relative/folder"],
            &["/Users/me/Library/Mobile Documents"],
            &["node_modules/", " *.pyc ", "*", "!keep", "a//b"],
        ));
        assert_eq!(rules.left_out, [PathBuf::from("/Users/me/Library")]);
        assert_eq!(
            rules.added_back,
            [PathBuf::from("/Users/me/Library/Mobile Documents")]
        );
        // Trimmed; what the engine refuses is left out of the rules.
        assert_eq!(rules.patterns, ["node_modules/", "*.pyc"]);
        assert!(rules.compile().is_ok());
    }

    #[test]
    fn every_profile_pattern_reaches_the_engine() {
        for profile in crate::profiles::PROFILES {
            let patterns: Vec<&str> = profile.patterns.to_vec();
            let rules = folder_rules(&settings(&[], &[], &patterns));
            assert_eq!(rules.patterns, patterns, "{}", profile.name);
        }
    }

    #[test]
    fn the_exclude_tab_shows_the_counts() {
        assert_eq!(tab_line(&RulesProgress::Applying), None);
        assert_eq!(
            tab_line(&RulesProgress::LeavingOut { items: 12_408 }),
            Some(Applying {
                items: 12_408,
                leaving: true
            })
        );
        assert_eq!(
            tab_line(&RulesProgress::AddingBack {
                done: 0,
                total: 3,
                items: 0
            }),
            None,
            "no count before anything came back"
        );
        assert_eq!(
            tab_line(&RulesProgress::AddingBack {
                done: 2,
                total: 3,
                items: 1_204
            }),
            Some(Applying {
                items: 1_204,
                leaving: false
            })
        );
        assert_eq!(
            tab_line(&RulesProgress::Done {
                removed: 5,
                added: 0
            }),
            None
        );
        let text = crate::settings_pages::apply_text(
            tab_line(&RulesProgress::LeavingOut { items: 12_408 }).unwrap(),
        );
        assert_eq!(text, "Leaving 12,408 items out of search\u{2026}");
    }

    #[test]
    fn the_status_bar_says_applying_until_done() {
        for busy in [
            RulesProgress::Applying,
            RulesProgress::LeavingOut { items: 3 },
            RulesProgress::AddingBack {
                done: 0,
                total: 1,
                items: 0,
            },
        ] {
            assert_eq!(
                status_line(&busy).as_deref(),
                Some("Applying folder rules\u{2026}")
            );
        }
        assert_eq!(
            status_line(&RulesProgress::Done {
                removed: 0,
                added: 0
            }),
            None
        );
    }

    #[test]
    fn counts_are_spaced_out_and_the_last_one_is_shown() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let back = |done: usize, items: usize| RulesProgress::AddingBack {
            done,
            total: 10,
            items,
        };
        let mut throttle = Throttle::new();
        assert_eq!(
            throttle.offer(RulesProgress::Applying, at(0)),
            Some(RulesProgress::Applying)
        );
        // Too soon after the last report shown: it waits.
        assert_eq!(throttle.offer(back(0, 0), at(10)), None);
        assert_eq!(throttle.offer(back(1, 50), at(20)), None);
        assert_eq!(throttle.wait(at(20)), Some(Duration::from_millis(80)));
        assert_eq!(throttle.due(at(50)), None);
        // Its turn: the newest count waiting.
        assert_eq!(throttle.due(at(100)), Some(back(1, 50)));
        assert_eq!(throttle.wait(at(100)), None);
        assert_eq!(throttle.offer(back(2, 80), at(250)), Some(back(2, 80)));
        // `Done` passes at once and drops the count waiting.
        assert_eq!(throttle.offer(back(3, 90), at(260)), None);
        let done = RulesProgress::Done {
            removed: 0,
            added: 95,
        };
        assert_eq!(throttle.offer(done.clone(), at(270)), Some(done));
        assert_eq!(throttle.wait(at(270)), None);
    }
}
