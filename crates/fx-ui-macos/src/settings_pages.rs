//! The Settings window's tabs and the copy and states of the three new ones
//! (Exclude, Network, Updates), after the Settings boards (the toolbar-tab
//! board and its states board).
//!
//! The window has five tabs ([`SettingsTab`]): General (the summon
//! shortcut, Launch at Login, Your files first, Full Disk Access), Exclude,
//! Network, Appearance (Appearance and App Icon) and Updates. The window
//! takes the selected tab's name as its title. What the first, fourth and
//! fifth hold of the old sheet is in [`crate::settings_view`]; this module
//! holds the new tabs' texts and the view-models that turn the settings and
//! the app's live state into what each row says:
//!
//! - [`SettingsAction`]: what the tabs ask the app to do, after the change
//!   was saved to the settings file. The app registers one handler
//!   (`WinController::set_settings_handler`); the engine and updater work
//!   behind each action is not done here.
//! - [`SettingsLive`]: what the app reports back: the Exclude tab's applying
//!   count, each network folder's state, the updater's state. Published with
//!   `WinController::publish_settings_live`.
//! - [`folder_rows`], [`network_rows`], [`network_status`], [`updates_row`]
//!   and [`apply_text`]: the rows as the boards write them.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use fx_fs::AccessState;

use crate::folder_rules::{display_path, folder_name, inside_text};
use crate::formats::{LocalOffset, group_thousands};
use crate::network_folder::{NetworkFolder, NetworkKey, Schedule, display_server};

// ------------------------------------------------------------------- tabs

/// A tab of the Settings window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsTab {
    /// The shortcut, Launch at Login, Your files first, Full Disk Access.
    General,
    /// Folders and names left out of search.
    Exclude,
    /// Network folders and their rescan schedules.
    Network,
    /// Appearance and App Icon.
    Appearance,
    /// Automatic checks and the update status.
    Updates,
}

impl SettingsTab {
    /// The tabs, left to right.
    pub const ALL: [SettingsTab; 5] = [
        SettingsTab::General,
        SettingsTab::Exclude,
        SettingsTab::Network,
        SettingsTab::Appearance,
        SettingsTab::Updates,
    ];

    /// The tab's name: its label under the icon and the window's title.
    pub const fn title(self) -> &'static str {
        match self {
            SettingsTab::General => "General",
            SettingsTab::Exclude => "Exclude",
            SettingsTab::Network => "Network",
            SettingsTab::Appearance => "Appearance",
            SettingsTab::Updates => "Updates",
        }
    }

    /// The tab's place from the left, 0 to 4.
    pub fn index(self) -> usize {
        SettingsTab::ALL
            .iter()
            .position(|t| *t == self)
            .unwrap_or(0)
    }

    /// The tab at place `index`.
    pub fn from_index(index: usize) -> Option<SettingsTab> {
        SettingsTab::ALL.get(index).copied()
    }

    /// The tab command-`digit` selects ("1" to "5").
    pub fn from_digit(digit: char) -> Option<SettingsTab> {
        let n = digit.to_digit(10)? as usize;
        SettingsTab::from_index(n.checked_sub(1)?)
    }

    /// The tab after this one, or the first after the last.
    pub fn next(self) -> SettingsTab {
        SettingsTab::ALL[(self.index() + 1) % SettingsTab::ALL.len()]
    }

    /// The tab before this one, or the last before the first.
    pub fn previous(self) -> SettingsTab {
        let n = SettingsTab::ALL.len();
        SettingsTab::ALL[(self.index() + n - 1) % n]
    }

    /// Parses a tab's lower-case name (`--settings-tab exclude`).
    pub fn parse(name: &str) -> Option<SettingsTab> {
        SettingsTab::ALL
            .into_iter()
            .find(|t| t.title().eq_ignore_ascii_case(name))
    }

    /// What VoiceOver reads for the tab button: "General, tab 1 of 5" is
    /// built by the role; this is the name with the shortcut.
    pub fn accessibility_label(self) -> &'static str {
        self.title()
    }
}

/// The tab bar's accessibility label.
pub const TABS_LABEL: &str = "Settings";

// --------------------------------------------------------------- Exclude

/// The Folders card's title.
pub const FOLDERS_TITLE: &str = "Folders";
/// The first list's name.
pub const LEFT_OUT_LABEL: &str = "Leave out these folders";
/// The first list's caption.
pub const LEFT_OUT_CAPTION: &str = "Every disk and network folder is searched. Folders in this list are left out, with everything inside.";
/// The first list when it is empty.
pub const LEFT_OUT_EMPTY: &str = "No folders are left out.";
/// The first list's accessibility label.
pub const LEFT_OUT_LIST_LABEL: &str = "Folders left out";
/// The first list's + button.
pub const LEFT_OUT_PLUS_LABEL: &str = "Leave out a folder";
/// The first list's − button.
pub const LEFT_OUT_MINUS_LABEL: &str = "Search the selected folder again";
/// The group of the first list's buttons.
pub const LEFT_OUT_BAR_LABEL: &str = "Edit the folders left out";
/// The second list's name.
pub const ADDED_BACK_LABEL: &str = "Add back folders inside them";
/// The second list's caption.
pub const ADDED_BACK_CAPTION: &str = "Searched again, even though a folder above them is left out.";
/// The second list when it is empty.
pub const ADDED_BACK_EMPTY: &str = "No folders are added back.";
/// The second list's accessibility label.
pub const ADDED_BACK_LIST_LABEL: &str = "Folders added back";
/// The second list's + button.
pub const ADDED_BACK_PLUS_LABEL: &str = "Add back a folder";
/// The second list's − button.
pub const ADDED_BACK_MINUS_LABEL: &str = "Leave the selected folder out again";
/// The group of the second list's buttons.
pub const ADDED_BACK_BAR_LABEL: &str = "Edit the folders added back";
/// The note under the two lists.
pub const FOLDERS_NOTE: &str = "Press + to choose a folder, or drag folders here from Finder. Changes apply in a few seconds, without indexing again.";
/// The title of the folder picker for the first list.
pub const LEFT_OUT_PICKER_MESSAGE: &str = "Choose the folders to leave out of search";
/// The title of the folder picker for the second list.
pub const ADDED_BACK_PICKER_MESSAGE: &str = "Choose the folders to search again";
/// The picker's button.
pub const PICKER_BUTTON: &str = "Choose";

/// The Names card's title.
pub const NAMES_TITLE: &str = "Names";
/// The Names card's row name.
pub const NAMES_LABEL: &str = "Leave out files and folders by name";
/// The Names card's row caption.
pub const NAMES_CAPTION: &str = "Checked in every folder, on every disk and network folder.";
/// The profile pop-up's title.
pub const PROFILE_BUTTON: &str = "Add a Profile";
/// The profile menu's accessibility label.
pub const PROFILE_MENU_LABEL: &str = "Profiles";
/// The patterns list when it is empty.
pub const NO_PATTERNS: &str = "No patterns. Add one below, or pick a profile.";
/// The patterns list's accessibility label.
pub const PATTERNS_LABEL: &str = "Exclude patterns";
/// The Add field's placeholder.
pub const PATTERN_PLACEHOLDER: &str = "Add a pattern, like build/ or *.log";
/// The Add field's accessibility label.
pub const PATTERN_FIELD_LABEL: &str = "New pattern";
/// The Add button.
pub const ADD_BUTTON: &str = "Add";
/// The syntax button's mark and accessibility label.
pub const HELP_MARK: &str = "?";
/// See [`HELP_MARK`].
pub const HELP_LABEL: &str = "Pattern syntax";
/// The syntax popover's title.
pub const SYNTAX_TITLE: &str = "Pattern syntax";

/// The syntax popover's rows: an example and what it means.
pub const SYNTAX_ROWS: [(&str, &str); 6] = [
    (
        "node_modules",
        "A file or folder with this name, in any folder.",
    ),
    ("build/", "Ending in / matches folders only."),
    (
        "*.log",
        "* matches any characters in a name, ? one character.",
    ),
    (
        "Library/Caches/",
        "A / inside matches that path, in any folder.",
    ),
    ("logs/**/*.gz", "** matches any number of folders."),
    (
        "/Volumes/Media/Temp/",
        "Starting with / matches one place only.",
    ),
];

/// What the Exclude tab's status line says while the app applies a change.
pub fn apply_text(applying: Applying) -> String {
    let n = group_thousands(applying.items as usize);
    if applying.leaving {
        format!("Leaving {n} items out of search\u{2026}")
    } else {
        format!("Searching {n} items again\u{2026}")
    }
}

/// A folder row of the Exclude tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderRow {
    /// The folder's name, in the first line.
    pub name: String,
    /// Its path, in the second line ("~/Library/Caches").
    pub path: String,
    /// What the row says at its right ("inside Archive"); empty if nothing.
    pub side: String,
    /// What VoiceOver reads.
    pub spoken: String,
}

/// The rows of a folder list: `folders`, with the home folder as "~". The
/// added-back list passes `left_out` to say where each lies ("inside
/// Archive").
pub fn folder_rows(
    folders: &[PathBuf],
    home: Option<&Path>,
    left_out: Option<&[PathBuf]>,
) -> Vec<FolderRow> {
    folders
        .iter()
        .map(|f| {
            let name = folder_name(f);
            let path = display_path(f, home);
            let side = left_out.map(|l| inside_text(f, l)).unwrap_or_default();
            let spoken = if side.is_empty() {
                format!("{name}, {path}")
            } else {
                format!("{name}, {path}, {side}")
            };
            FolderRow {
                name,
                path,
                side,
                spoken,
            }
        })
        .collect()
}

/// What the app is applying to the index after a folder change: the
/// Exclude tab's status line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Applying {
    /// How many items the change takes out of search, or puts back.
    pub items: u64,
    /// Out of search (`true`) or back in (`false`).
    pub leaving: bool,
}

// --------------------------------------------------------------- Network

/// The Network folders card's title.
pub const NETWORK_TITLE: &str = "Network folders";
/// The list's name.
pub const NETWORK_LABEL: &str = "Search these network folders";
/// The list's caption.
pub const NETWORK_CAPTION: &str = "Folders on a server or NAS this Mac is connected to. Other computers can change their files without the Mac being told, so each one is rescanned on a schedule.";
/// The list when it is empty.
pub const NETWORK_EMPTY: &str =
    "No network folders. Connect to a server in Finder, then press + to choose a folder on it.";
/// The list when it is empty and Full Disk Access is off. Not drawn on the
/// boards: derived for the owner's review, as the access row's off state.
pub const NETWORK_EMPTY_NO_ACCESS: &str =
    "No network folders. They need Full Disk Access: turn it on in General.";
/// The list's accessibility label.
pub const NETWORK_LIST_LABEL: &str = "Network folders";
/// The + button.
pub const NETWORK_PLUS_LABEL: &str = "Add a network folder";
/// The − button.
pub const NETWORK_MINUS_LABEL: &str = "Remove the selected network folder";
/// The group of the buttons.
pub const NETWORK_BAR_LABEL: &str = "Edit the network folders";
/// The Rescan All button.
pub const RESCAN_ALL: &str = "Rescan All Now";
/// The Rescan button of the selected folder.
pub const RESCAN_NOW: &str = "Rescan Now";
/// The schedule row's name.
pub const RESCAN_LABEL: &str = "Rescan";
/// The schedule row's caption.
pub const RESCAN_CAPTION: &str = "A rescan missed while it was away runs when it\u{2019}s back.";
/// The schedule pop-up's accessibility label prefix.
pub const SCHEDULE_MENU_LABEL: &str = "Rescan schedule";
/// The time field's accessibility label.
pub const TIME_FIELD_LABEL: &str = "Rescan time";
/// The title of the folder picker.
pub const NETWORK_PICKER_MESSAGE: &str = "Choose a folder on a network share";
/// What the app says when the chosen folder isn't on a network share.
pub const NOT_NETWORK_TEXT: &str =
    "That folder isn\u{2019}t on a network share this Mac is connected to.";
/// The tag of a folder that isn't connected.
pub const NOT_CONNECTED: &str = "Not connected";
/// The tag of a folder that stopped answering.
pub const NOT_ANSWERING: &str = "Not answering";
/// The side text of a folder that is rescanning.
pub const RESCANNING: &str = "Rescanning\u{2026}";
/// The tag of a folder while Full Disk Access is off (derived, as
/// [`NETWORK_EMPTY_NO_ACCESS`]).
pub const NEEDS_ACCESS: &str = "Needs access";
/// The selected folder's status row while Full Disk Access is off
/// (derived, as [`NETWORK_EMPTY_NO_ACCESS`]).
pub const NEEDS_ACCESS_LABEL: &str = "Needs Full Disk Access";
/// Its caption.
pub const NEEDS_ACCESS_CAPTION: &str =
    "Network folders are scanned and searched only with Full Disk Access. Turn it on in General.";

/// Where a network folder stands, as the app reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkState {
    /// Mounted and idle.
    Connected,
    /// Being rescanned: how many items so far, out of about how many.
    Rescanning {
        /// Items walked so far.
        scanned: u64,
        /// About how many there will be (the last scan's count).
        total: u64,
    },
    /// The server stopped answering mid-scan, after this many items.
    NotAnswering {
        /// Items walked before it stopped.
        after_items: u64,
    },
    /// Not mounted.
    NotConnected,
    /// Full Disk Access is off: the app leaves `/Volumes` out of its index,
    /// so it scans no network folder (the window's state, not a report:
    /// [`SettingsLive::needs_access`]).
    NeedsAccess,
}

/// What the app reports about one network folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkLive {
    /// Where it stands.
    pub state: NetworkState,
    /// How many items the last scan found.
    pub items: u64,
    /// When the last scan finished, in Unix seconds; `None` before one.
    pub last_scan: Option<i64>,
}

/// What the updater reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UpdatesState {
    /// The last check found nothing newer, or none has run.
    #[default]
    UpToDate,
    /// A check is running.
    Checking,
    /// The last check didn't get through.
    CheckFailed,
    /// The updater isn't in this app (a build without the framework).
    Unavailable,
}

/// What the app reports for the Updates tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct UpdatesLive {
    /// The updater's state.
    pub state: UpdatesState,
    /// When the last check ran, in Unix seconds; `None` before one.
    pub last_checked: Option<i64>,
}

/// Everything the app reports to the Settings window.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SettingsLive {
    /// The Exclude tab's status line, while a change is being applied.
    pub applying: Option<Applying>,
    /// Each network folder's state; a folder not listed counts as not
    /// connected.
    pub network: HashMap<NetworkKey, NetworkLive>,
    /// The Updates tab's state.
    pub updates: UpdatesLive,
    /// Full Disk Access is off, so network folders can't be added and
    /// every folder [needs access](NetworkState::NeedsAccess). The window
    /// sets it from the access state; the hooks never do.
    pub needs_access: bool,
}

impl SettingsLive {
    /// What the app reports for `folder`; not connected without a report,
    /// and needing access whatever the report while access is off.
    pub fn of(&self, folder: &NetworkFolder) -> NetworkLive {
        let live = self
            .network
            .get(&folder.key())
            .copied()
            .unwrap_or(NetworkLive {
                state: NetworkState::NotConnected,
                items: 0,
                last_scan: None,
            });
        if self.needs_access {
            NetworkLive {
                state: NetworkState::NeedsAccess,
                ..live
            }
        } else {
            live
        }
    }

    /// This state as the window shows it: every network folder needs
    /// access while Full Disk Access isn't granted (denied, or not known
    /// yet).
    #[must_use]
    pub fn with_access(mut self, access: AccessState) -> Self {
        self.needs_access = access != AccessState::Granted;
        self
    }
}

/// A network folder's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkRow {
    /// The name.
    pub name: String,
    /// "nas.local · /Volumes/Media".
    pub path: String,
    /// What the row says at its right.
    pub side: NetworkSide,
    /// What VoiceOver reads.
    pub spoken: String,
}

/// What a network row says at its right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkSide {
    /// The item count: "182,340 items".
    Items(String),
    /// A spinner and "Rescanning…".
    Rescanning,
    /// The caution tag "Not answering".
    NotAnswering,
    /// The quiet tag "Not connected".
    NotConnected,
    /// The quiet tag "Needs access".
    NeedsAccess,
}

impl NetworkSide {
    /// The words, for VoiceOver.
    pub fn text(&self) -> &str {
        match self {
            NetworkSide::Items(t) => t,
            NetworkSide::Rescanning => RESCANNING,
            NetworkSide::NotAnswering => NOT_ANSWERING,
            NetworkSide::NotConnected => NOT_CONNECTED,
            NetworkSide::NeedsAccess => NEEDS_ACCESS,
        }
    }
}

/// "182,340 items" ("1 item").
pub fn items_text(n: u64) -> String {
    let count = group_thousands(n as usize);
    if n == 1 {
        format!("{count} item")
    } else {
        format!("{count} items")
    }
}

/// The rows of the network list.
pub fn network_rows(folders: &[NetworkFolder], live: &SettingsLive) -> Vec<NetworkRow> {
    folders
        .iter()
        .map(|f| {
            let l = live.of(f);
            let side = match l.state {
                NetworkState::Connected => NetworkSide::Items(items_text(l.items)),
                NetworkState::Rescanning { .. } => NetworkSide::Rescanning,
                NetworkState::NotAnswering { .. } => NetworkSide::NotAnswering,
                NetworkState::NotConnected => NetworkSide::NotConnected,
                NetworkState::NeedsAccess => NetworkSide::NeedsAccess,
            };
            let path = f.row_path();
            let spoken = format!("{}, {path}, {}", f.name, side.text());
            NetworkRow {
                name: f.name.clone(),
                path,
                side,
                spoken,
            }
        })
        .collect()
}

/// What the selected folder's card says under its schedule row: the board's
/// status row.
#[derive(Clone, Debug, PartialEq)]
pub struct NetworkStatus {
    /// The row's name: "Last scan", "Rescanning", "Stopped answering" or
    /// "Not connected".
    pub label: String,
    /// The caption under it.
    pub caption: String,
    /// The progress bar while rescanning: the filled share (0 to 1) and its
    /// text ("Rescanning… 42,000 of about 182,340").
    pub progress: Option<(f64, String)>,
    /// Whether Rescan Now works.
    pub can_rescan: bool,
}

/// A date: what "last scan" and "last checked" say. See [`when`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// Earlier today, at this hour and minute.
    Today(u8, u8),
    /// Yesterday, at this hour and minute.
    Yesterday(u8, u8),
    /// A day before that: day, month (1 to 12) and the year if it isn't the
    /// current one.
    Date(u8, u8, Option<i64>),
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

impl When {
    /// In a sentence: "today at 04:00", "yesterday at 09:12", "on 28
    /// November".
    pub fn sentence(self) -> String {
        match self {
            When::Today(h, m) => format!("today at {h:02}:{m:02}"),
            When::Yesterday(h, m) => format!("yesterday at {h:02}:{m:02}"),
            When::Date(..) => format!("on {}", self.date_text()),
        }
    }

    /// At the start of a line: "Today at 04:00", "Yesterday at 09:12", "28
    /// November".
    pub fn line(self) -> String {
        match self {
            When::Date(..) => self.date_text(),
            _ => {
                let mut s = self.sentence();
                if let Some(first) = s.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
                s
            }
        }
    }

    fn date_text(self) -> String {
        match self {
            When::Date(d, m, year) => {
                let month = MONTHS[usize::from(m.clamp(1, 12)) - 1];
                match year {
                    Some(y) => format!("{d} {month} {y}"),
                    None => format!("{d} {month}"),
                }
            }
            _ => String::new(),
        }
    }
}

/// Days since 1970-01-01 to (year, month, day).
fn civil_from_days(days: i64) -> (i64, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// `then` (Unix seconds) as it reads from `now`, in `zone`'s local time.
pub fn when(then: i64, now: i64, zone: &impl LocalOffset) -> When {
    let local = |t: i64| t.saturating_add(i64::from(zone.offset_at(t)));
    let (then_l, now_l) = (local(then), local(now));
    let (then_day, now_day) = (then_l.div_euclid(86_400), now_l.div_euclid(86_400));
    let secs = then_l.rem_euclid(86_400);
    let (h, m) = ((secs / 3_600) as u8, (secs % 3_600 / 60) as u8);
    match now_day - then_day {
        0 => When::Today(h, m),
        1 => When::Yesterday(h, m),
        _ => {
            let (year, month, day) = civil_from_days(then_day);
            let (now_year, _, _) = civil_from_days(now_day);
            When::Date(day, month, (year != now_year).then_some(year))
        }
    }
}

/// The selected network folder's status row.
pub fn network_status(
    folder: &NetworkFolder,
    live: &NetworkLive,
    now: i64,
    zone: &impl LocalOffset,
) -> NetworkStatus {
    let last = live.last_scan.map(|t| when(t, now, zone));
    match live.state {
        NetworkState::NotConnected => {
            let missed = match folder.schedule {
                Schedule::DailyAt(t) => format!(" The {t} rescan was missed and runs then."),
                _ => String::new(),
            };
            NetworkStatus {
                label: NOT_CONNECTED.to_owned(),
                caption: format!(
                    "Hidden from search until {} is back.{missed}",
                    folder.mount_path.display()
                ),
                progress: None,
                can_rescan: false,
            }
        }
        NetworkState::Rescanning { scanned, total } => {
            let share = if total == 0 {
                0.0
            } else {
                (scanned as f64 / total as f64).min(1.0)
            };
            NetworkStatus {
                label: "Rescanning".to_owned(),
                caption: "Search keeps the last scan until this one finishes.".to_owned(),
                progress: Some((
                    share,
                    format!(
                        "Rescanning\u{2026} {} of about {}",
                        group_thousands(scanned as usize),
                        group_thousands(total as usize)
                    ),
                )),
                can_rescan: false,
            }
        }
        NetworkState::NotAnswering { after_items } => NetworkStatus {
            label: "Stopped answering".to_owned(),
            caption: format!(
                "{} stopped answering after {} items. {}",
                display_server(&folder.server),
                group_thousands(after_items as usize),
                match last {
                    Some(w) => format!("Search keeps the scan from {}.", w.sentence()),
                    None => "Search has nothing from this folder yet.".to_owned(),
                }
            ),
            progress: None,
            can_rescan: true,
        },
        NetworkState::NeedsAccess => NetworkStatus {
            label: NEEDS_ACCESS_LABEL.to_owned(),
            caption: NEEDS_ACCESS_CAPTION.to_owned(),
            progress: None,
            can_rescan: false,
        },
        NetworkState::Connected => NetworkStatus {
            label: "Last scan".to_owned(),
            caption: match last {
                Some(w) => format!("{} \u{b7} {}", w.line(), items_text(live.items)),
                None => "Not scanned yet".to_owned(),
            },
            progress: None,
            can_rescan: true,
        },
    }
}

/// Whether the network list's + works: not while Full Disk Access is off,
/// as a folder added then could never be searched.
pub fn network_can_add(live: &SettingsLive) -> bool {
    !live.needs_access
}

/// What the network list says while it is empty.
pub fn network_empty(live: &SettingsLive) -> &'static str {
    if live.needs_access {
        NETWORK_EMPTY_NO_ACCESS
    } else {
        NETWORK_EMPTY
    }
}

/// Whether the network list's − works: a folder is selected and isn't
/// being rescanned.
pub fn can_remove_network(selected: Option<&NetworkFolder>, live: &SettingsLive) -> bool {
    selected.is_some_and(|f| !matches!(live.of(f).state, NetworkState::Rescanning { .. }))
}

/// Whether Rescan All Now works: some folder is connected and none is being
/// rescanned.
pub fn can_rescan_all(folders: &[NetworkFolder], live: &SettingsLive) -> bool {
    let states: Vec<NetworkState> = folders.iter().map(|f| live.of(f).state).collect();
    !states
        .iter()
        .any(|s| matches!(s, NetworkState::Rescanning { .. }))
        && states.iter().any(|s| {
            matches!(
                s,
                NetworkState::Connected | NetworkState::NotAnswering { .. }
            )
        })
}

// --------------------------------------------------------------- Updates

/// The Updates card's title.
pub const UPDATES_TITLE: &str = "Updates";
/// The automatic-check switch's name.
pub const AUTO_LABEL: &str = "Check for updates automatically";
/// Its caption.
pub const AUTO_CAPTION: &str =
    "Checks once a day and asks before installing. The check sends only the app\u{2019}s version.";
/// The Check Now button.
pub const CHECK_NOW: &str = "Check Now";
/// The note under the card.
pub const UPDATES_NOTE: &str = "Updates are signed, and checked before they install.";

/// The Updates card's status row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatesRow {
    /// The row's name; a spinner comes before it while `checking`.
    pub title: String,
    /// The caption under it.
    pub caption: String,
    /// Whether a check is running.
    pub checking: bool,
    /// Whether Check Now works.
    pub can_check: bool,
}

/// The Updates status row for the app `app_name` at `version` ("0.7.0").
pub fn updates_row(
    app_name: &str,
    version: &str,
    auto: bool,
    live: &UpdatesLive,
    now: i64,
    zone: &impl LocalOffset,
) -> UpdatesRow {
    let checked = match live.last_checked {
        Some(t) => format!("Last checked {}.", when(t, now, zone).sentence()),
        None => "Not checked yet.".to_owned(),
    };
    let caption = if auto {
        checked.clone()
    } else {
        format!("Automatic checks are off. {checked}")
    };
    match live.state {
        UpdatesState::Checking => UpdatesRow {
            title: "Checking for updates\u{2026}".to_owned(),
            caption,
            checking: true,
            can_check: false,
        },
        UpdatesState::CheckFailed => UpdatesRow {
            title: "Couldn\u{2019}t check for updates".to_owned(),
            caption: format!("No connection, or the update server didn\u{2019}t answer. {checked}"),
            checking: false,
            can_check: true,
        },
        UpdatesState::Unavailable => UpdatesRow {
            title: "Updates aren\u{2019}t available".to_owned(),
            caption: format!("This copy of {app_name} can\u{2019}t check for updates."),
            checking: false,
            can_check: false,
        },
        UpdatesState::UpToDate => UpdatesRow {
            title: if auto {
                format!("{app_name} {version} is up to date")
            } else {
                format!("{app_name} {version}")
            },
            caption,
            checking: false,
            can_check: true,
        },
    }
}

// --------------------------------------------------------------- actions

/// The feature that does the work behind a [`SettingsAction`]: each has its
/// own hook file in the app (`hooks_rules.rs`, `hooks_network.rs`,
/// `hooks_updates.rs`), so each feature branch fills in one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HookPart {
    /// Folders and name patterns left out of search.
    Rules,
    /// Network folders and their rescans.
    Network,
    /// The updater.
    Updates,
}

/// The part that handles `action`.
pub fn hook_of(action: &SettingsAction) -> HookPart {
    match action {
        SettingsAction::LeaveOutFolders(_)
        | SettingsAction::SearchFolderAgain(_)
        | SettingsAction::AddBackFolders(_)
        | SettingsAction::LeaveFolderOutAgain(_)
        | SettingsAction::AddPattern(_)
        | SettingsAction::RemovePattern(_)
        | SettingsAction::AddProfile(_) => HookPart::Rules,
        SettingsAction::AddNetworkFolder(_)
        | SettingsAction::RemoveNetworkFolder(_)
        | SettingsAction::SetSchedule(..)
        | SettingsAction::RescanNow(_)
        | SettingsAction::RescanAll => HookPart::Network,
        SettingsAction::SetAutomaticUpdateChecks(_) | SettingsAction::CheckForUpdatesNow => {
            HookPart::Updates
        }
    }
}

/// What the Settings tabs ask the app to do. Each is sent after the change
/// was saved to the settings file, so a handler can read the new settings;
/// the engine and updater work behind them isn't the window's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsAction {
    /// Folders were added to the left-out list.
    LeaveOutFolders(Vec<PathBuf>),
    /// A folder was removed from the left-out list (and the folders added
    /// back inside it with it): search it again.
    SearchFolderAgain(PathBuf),
    /// Folders were added to the added-back list.
    AddBackFolders(Vec<PathBuf>),
    /// A folder was removed from the added-back list: leave it out again.
    LeaveFolderOutAgain(PathBuf),
    /// A name pattern was added.
    AddPattern(String),
    /// A name pattern was removed.
    RemovePattern(String),
    /// A profile's missing patterns were added (the profile's name).
    AddProfile(&'static str),
    /// A network folder was added.
    AddNetworkFolder(NetworkFolder),
    /// A network folder was removed.
    RemoveNetworkFolder(NetworkKey),
    /// A network folder's schedule was changed.
    SetSchedule(NetworkKey, Schedule),
    /// Rescan one network folder now.
    RescanNow(NetworkKey),
    /// Rescan every connected network folder now.
    RescanAll,
    /// Automatic update checks were switched on or off.
    SetAutomaticUpdateChecks(bool),
    /// Check for updates now.
    CheckForUpdatesNow,
}
