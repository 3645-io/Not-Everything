//! Tests for `fx_ui_macos::settings_pages`: the tabs, and every string the
//! Settings boards (toolbar tabs and the states board) show on the Exclude,
//! Network and Updates tabs, in each state.

use std::path::{Path, PathBuf};

use fx_fs::AccessState;
use fx_ui_macos::formats::FixedOffset;
use fx_ui_macos::network_folder::{NetworkFolder, Schedule, TimeOfDay};
use fx_ui_macos::settings_pages::*;

/// 2 Dec 2026, 10:00 UTC.
const NOW: i64 = 1_796_205_600;
const UTC: FixedOffset = FixedOffset(0);

fn at(day_offset: i64, hour: i64, minute: i64) -> i64 {
    // NOW is 10:00; this gives hour:minute on the day `day_offset` days ago.
    NOW - day_offset * 86_400 - 10 * 3_600 + hour * 3_600 + minute * 60
}

fn media() -> NetworkFolder {
    NetworkFolder::new(
        "nas.local",
        "Media",
        Path::new(""),
        Path::new("/Volumes/Media"),
    )
}

fn backups() -> NetworkFolder {
    NetworkFolder::new(
        "nas.local",
        "Backups",
        Path::new(""),
        Path::new("/Volumes/Backups"),
    )
}

fn live(
    folder: &NetworkFolder,
    state: NetworkState,
    items: u64,
    last: Option<i64>,
) -> SettingsLive {
    let mut l = SettingsLive::default();
    l.network.insert(
        folder.key(),
        NetworkLive {
            state,
            items,
            last_scan: last,
        },
    );
    l
}

#[test]
fn the_five_tabs_in_order_with_their_names() {
    let titles: Vec<_> = SettingsTab::ALL.iter().map(|t| t.title()).collect();
    assert_eq!(
        titles,
        ["General", "Exclude", "Network", "Appearance", "Updates"]
    );
    for (n, tab) in SettingsTab::ALL.into_iter().enumerate() {
        assert_eq!(tab.index(), n);
        assert_eq!(SettingsTab::from_index(n), Some(tab));
        assert_eq!(SettingsTab::parse(&tab.title().to_lowercase()), Some(tab));
    }
    assert_eq!(SettingsTab::from_index(5), None);
    assert_eq!(SettingsTab::parse("nope"), None);
}

#[test]
fn command_digits_and_arrows_move_between_tabs() {
    assert_eq!(SettingsTab::from_digit('1'), Some(SettingsTab::General));
    assert_eq!(SettingsTab::from_digit('5'), Some(SettingsTab::Updates));
    assert_eq!(SettingsTab::from_digit('0'), None);
    assert_eq!(SettingsTab::from_digit('6'), None);
    assert_eq!(SettingsTab::from_digit('x'), None);
    assert_eq!(SettingsTab::General.next(), SettingsTab::Exclude);
    assert_eq!(SettingsTab::Updates.next(), SettingsTab::General);
    assert_eq!(SettingsTab::General.previous(), SettingsTab::Updates);
    assert_eq!(SettingsTab::Network.previous(), SettingsTab::Exclude);
}

#[test]
fn the_exclude_tab_says_what_the_board_says() {
    assert_eq!(FOLDERS_TITLE, "Folders");
    assert_eq!(LEFT_OUT_LABEL, "Leave out these folders");
    assert_eq!(
        LEFT_OUT_CAPTION,
        "Every disk and network folder is searched. Folders in this list are left out, with everything inside."
    );
    assert_eq!(LEFT_OUT_EMPTY, "No folders are left out.");
    assert_eq!(ADDED_BACK_LABEL, "Add back folders inside them");
    assert_eq!(
        ADDED_BACK_CAPTION,
        "Searched again, even though a folder above them is left out."
    );
    assert_eq!(ADDED_BACK_EMPTY, "No folders are added back.");
    assert_eq!(
        FOLDERS_NOTE,
        "Press + to choose a folder, or drag folders here from Finder. Changes apply in a few seconds, without indexing again."
    );
    assert_eq!(LEFT_OUT_PLUS_LABEL, "Leave out a folder");
    assert_eq!(LEFT_OUT_MINUS_LABEL, "Search the selected folder again");
    assert_eq!(LEFT_OUT_BAR_LABEL, "Edit the folders left out");
    assert_eq!(ADDED_BACK_PLUS_LABEL, "Add back a folder");
    assert_eq!(
        ADDED_BACK_MINUS_LABEL,
        "Leave the selected folder out again"
    );
    assert_eq!(ADDED_BACK_BAR_LABEL, "Edit the folders added back");
    assert_eq!(NAMES_TITLE, "Names");
    assert_eq!(NAMES_LABEL, "Leave out files and folders by name");
    assert_eq!(
        NAMES_CAPTION,
        "Checked in every folder, on every disk and network folder."
    );
    assert_eq!(PROFILE_BUTTON, "Add a Profile");
    assert_eq!(
        NO_PATTERNS,
        "No patterns. Add one below, or pick a profile."
    );
    assert_eq!(PATTERN_PLACEHOLDER, "Add a pattern, like build/ or *.log");
    assert_eq!(ADD_BUTTON, "Add");
    assert_eq!(HELP_LABEL, "Pattern syntax");
    assert_eq!(SYNTAX_TITLE, "Pattern syntax");
}

#[test]
fn the_syntax_popover_has_the_boards_six_rows() {
    assert_eq!(
        SYNTAX_ROWS,
        [
            (
                "node_modules",
                "A file or folder with this name, in any folder."
            ),
            ("build/", "Ending in / matches folders only."),
            (
                "*.log",
                "* matches any characters in a name, ? one character."
            ),
            (
                "Library/Caches/",
                "A / inside matches that path, in any folder."
            ),
            ("logs/**/*.gz", "** matches any number of folders."),
            (
                "/Volumes/Media/Temp/",
                "Starting with / matches one place only."
            ),
        ]
    );
}

#[test]
fn the_status_line_counts_items_with_thousands_separators() {
    assert_eq!(
        apply_text(Applying {
            items: 12_408,
            leaving: true
        }),
        "Leaving 12,408 items out of search\u{2026}"
    );
    assert_eq!(
        apply_text(Applying {
            items: 12_408,
            leaving: false
        }),
        "Searching 12,408 items again\u{2026}"
    );
}

#[test]
fn folder_rows_name_place_and_speak_each_folder() {
    let out = vec![
        PathBuf::from("/Users/me/Library/Caches"),
        PathBuf::from("/Volumes/Media/Archive"),
    ];
    let rows = folder_rows(&out, Some(Path::new("/Users/me")), None);
    assert_eq!(rows[0].name, "Caches");
    assert_eq!(rows[0].path, "~/Library/Caches");
    assert_eq!(rows[0].side, "");
    assert_eq!(rows[0].spoken, "Caches, ~/Library/Caches");
    assert_eq!(rows[1].path, "/Volumes/Media/Archive");
    let back = vec![PathBuf::from("/Volumes/Media/Archive/2026")];
    let rows = folder_rows(&back, Some(Path::new("/Users/me")), Some(&out));
    assert_eq!(rows[0].name, "2026");
    assert_eq!(rows[0].side, "inside Archive");
    assert_eq!(
        rows[0].spoken,
        "2026, /Volumes/Media/Archive/2026, inside Archive"
    );
}

#[test]
fn the_network_tab_says_what_the_board_says() {
    assert_eq!(NETWORK_TITLE, "Network folders");
    assert_eq!(NETWORK_LABEL, "Search these network folders");
    assert_eq!(
        NETWORK_CAPTION,
        "Folders on a server or NAS this Mac is connected to. Other computers can change their files without the Mac being told, so each one is rescanned on a schedule."
    );
    assert_eq!(
        NETWORK_EMPTY,
        "No network folders. Connect to a server in Finder, then press + to choose a folder on it."
    );
    assert_eq!(NETWORK_PLUS_LABEL, "Add a network folder");
    assert_eq!(NETWORK_MINUS_LABEL, "Remove the selected network folder");
    assert_eq!(NETWORK_BAR_LABEL, "Edit the network folders");
    assert_eq!(RESCAN_ALL, "Rescan All Now");
    assert_eq!(RESCAN_NOW, "Rescan Now");
    assert_eq!(RESCAN_LABEL, "Rescan");
    assert_eq!(
        RESCAN_CAPTION,
        "A rescan missed while it was away runs when it\u{2019}s back."
    );
    assert_eq!(TIME_FIELD_LABEL, "Rescan time");
}

#[test]
fn network_rows_show_the_count_rescanning_not_answering_or_not_connected() {
    let (m, b) = (media(), backups());
    let mut l = live(&m, NetworkState::Connected, 182_340, None);
    let rows = network_rows(&[m.clone(), b.clone()], &l);
    assert_eq!(rows[0].name, "Media");
    assert_eq!(rows[0].path, "nas.local \u{b7} /Volumes/Media");
    assert_eq!(rows[0].side, NetworkSide::Items("182,340 items".to_owned()));
    assert_eq!(
        rows[1].side,
        NetworkSide::NotConnected,
        "unreported means not connected"
    );
    assert_eq!(
        rows[1].spoken,
        "Backups, nas.local \u{b7} /Volumes/Backups, Not connected"
    );
    l.network.insert(
        m.key(),
        NetworkLive {
            state: NetworkState::Rescanning {
                scanned: 1,
                total: 2,
            },
            items: 5,
            last_scan: None,
        },
    );
    assert_eq!(
        network_rows(std::slice::from_ref(&m), &l)[0].side,
        NetworkSide::Rescanning
    );
    assert_eq!(NetworkSide::Rescanning.text(), "Rescanning\u{2026}");
    l.network.insert(
        m.key(),
        NetworkLive {
            state: NetworkState::NotAnswering {
                after_items: 42_000,
            },
            items: 5,
            last_scan: None,
        },
    );
    let row = &network_rows(&[m], &l)[0];
    assert_eq!(row.side, NetworkSide::NotAnswering);
    assert_eq!(row.side.text(), "Not answering");
    assert_eq!(items_text(1), "1 item");
    assert_eq!(items_text(0), "0 items");
}

#[test]
fn the_selected_folder_says_when_it_was_last_scanned() {
    let m = media();
    let l = NetworkLive {
        state: NetworkState::Connected,
        items: 182_340,
        last_scan: Some(at(0, 4, 0)),
    };
    let s = network_status(&m, &l, NOW, &UTC);
    assert_eq!(s.label, "Last scan");
    assert_eq!(s.caption, "Today at 04:00 \u{b7} 182,340 items");
    assert!(s.can_rescan);
    assert_eq!(s.progress, None);
    let never = NetworkLive {
        last_scan: None,
        ..l
    };
    assert_eq!(
        network_status(&m, &never, NOW, &UTC).caption,
        "Not scanned yet"
    );
}

#[test]
fn a_rescanning_folder_shows_progress_and_cannot_be_rescanned() {
    let l = NetworkLive {
        state: NetworkState::Rescanning {
            scanned: 42_000,
            total: 182_340,
        },
        items: 182_340,
        last_scan: Some(at(0, 4, 0)),
    };
    let s = network_status(&media(), &l, NOW, &UTC);
    assert_eq!(s.label, "Rescanning");
    assert_eq!(
        s.caption,
        "Search keeps the last scan until this one finishes."
    );
    let (share, text) = s.progress.unwrap();
    assert_eq!((share * 100.0).round(), 23.0);
    assert_eq!(text, "Rescanning\u{2026} 42,000 of about 182,340");
    assert!(!s.can_rescan);
    let unknown = NetworkLive {
        state: NetworkState::Rescanning {
            scanned: 10,
            total: 0,
        },
        ..l
    };
    assert_eq!(
        network_status(&media(), &unknown, NOW, &UTC)
            .progress
            .unwrap()
            .0,
        0.0
    );
    let over = NetworkLive {
        state: NetworkState::Rescanning {
            scanned: 20,
            total: 10,
        },
        ..l
    };
    assert_eq!(
        network_status(&media(), &over, NOW, &UTC)
            .progress
            .unwrap()
            .0,
        1.0
    );
}

#[test]
fn a_folder_that_stopped_answering_says_so_and_can_be_rescanned() {
    let l = NetworkLive {
        state: NetworkState::NotAnswering {
            after_items: 42_000,
        },
        items: 182_340,
        last_scan: Some(at(0, 4, 0)),
    };
    let s = network_status(&media(), &l, NOW, &UTC);
    assert_eq!(s.label, "Stopped answering");
    assert_eq!(
        s.caption,
        "nas.local stopped answering after 42,000 items. Search keeps the scan from today at 04:00."
    );
    assert!(s.can_rescan);
}

#[test]
fn a_folder_that_is_not_connected_is_hidden_until_it_is_back() {
    let l = NetworkLive {
        state: NetworkState::NotConnected,
        items: 0,
        last_scan: None,
    };
    let s = network_status(&backups(), &l, NOW, &UTC);
    assert_eq!(s.label, "Not connected");
    assert_eq!(
        s.caption,
        "Hidden from search until /Volumes/Backups is back. The 04:00 rescan was missed and runs then."
    );
    assert!(!s.can_rescan);
    let mut hourly = backups();
    hourly.schedule = Schedule::EveryHours(2);
    assert_eq!(
        network_status(&hourly, &l, NOW, &UTC).caption,
        "Hidden from search until /Volumes/Backups is back."
    );
    let mut daily = backups();
    daily.schedule = Schedule::DailyAt(TimeOfDay {
        hour: 2,
        minute: 30,
    });
    assert!(
        network_status(&daily, &l, NOW, &UTC)
            .caption
            .contains("The 02:30 rescan")
    );
}

#[test]
fn the_network_buttons_follow_the_folders_states() {
    let (m, b) = (media(), backups());
    let l = live(&m, NetworkState::Connected, 5, None);
    assert!(can_remove_network(Some(&m), &l));
    assert!(can_remove_network(Some(&b), &l));
    assert!(!can_remove_network(None, &l));
    assert!(can_rescan_all(&[m.clone(), b.clone()], &l));
    assert!(
        !can_rescan_all(std::slice::from_ref(&b), &l),
        "none connected"
    );
    assert!(!can_rescan_all(&[], &l));
    let scanning = live(
        &m,
        NetworkState::Rescanning {
            scanned: 1,
            total: 9,
        },
        5,
        None,
    );
    assert!(!can_remove_network(Some(&m), &scanning));
    assert!(!can_rescan_all(&[m, b], &scanning));
}

/// Without Full Disk Access the app leaves `/Volumes` out of its index, so a
/// network folder would be walked but never searched: the tab says so
/// instead (the owner, 4 Dec 2026; a state the boards don't draw).
#[test]
fn without_full_disk_access_the_network_tab_says_it_needs_access() {
    let (m, b) = (media(), backups());
    let l = live(&m, NetworkState::Connected, 182_340, Some(at(0, 4, 0)));
    assert!(network_can_add(&l), "with access, + works");
    assert_eq!(network_empty(&l), NETWORK_EMPTY);

    assert!(
        !SettingsLive::default()
            .with_access(AccessState::Granted)
            .needs_access
    );
    assert!(
        SettingsLive::default()
            .with_access(AccessState::Denied)
            .needs_access
    );
    assert!(
        SettingsLive::default()
            .with_access(AccessState::Unknown)
            .needs_access,
        "not known yet counts as off, as on the General tab"
    );
    let l = l.with_access(AccessState::Denied);
    assert!(!network_can_add(&l), "without access, + is off");
    assert_eq!(
        network_empty(&l),
        "No network folders. They need Full Disk Access: turn it on in General."
    );
    assert_eq!(l.of(&m).state, NetworkState::NeedsAccess, "over its report");
    assert_eq!(l.of(&b).state, NetworkState::NeedsAccess, "and unreported");

    let rows = network_rows(&[m.clone(), b.clone()], &l);
    assert_eq!(rows[0].side, NetworkSide::NeedsAccess);
    assert_eq!(NetworkSide::NeedsAccess.text(), "Needs access");
    assert_eq!(
        rows[1].spoken,
        "Backups, nas.local \u{b7} /Volumes/Backups, Needs access"
    );

    let s = network_status(&m, &l.of(&m), NOW, &UTC);
    assert_eq!(s.label, "Needs Full Disk Access");
    assert_eq!(
        s.caption,
        "Network folders are scanned and searched only with Full Disk Access. Turn it on in General."
    );
    assert_eq!(s.progress, None);
    assert!(!s.can_rescan, "Rescan Now is off");
    assert!(
        !can_rescan_all(&[m.clone(), b.clone()], &l),
        "so is Rescan All"
    );
    assert!(
        can_remove_network(Some(&m), &l),
        "a folder can still be removed"
    );
}

#[test]
fn dates_read_as_today_yesterday_or_a_day_and_month() {
    assert_eq!(when(at(0, 9, 12), NOW, &UTC).sentence(), "today at 09:12");
    assert_eq!(
        when(at(1, 9, 12), NOW, &UTC).sentence(),
        "yesterday at 09:12"
    );
    assert_eq!(when(at(0, 4, 0), NOW, &UTC).line(), "Today at 04:00");
    assert_eq!(when(at(1, 23, 59), NOW, &UTC).line(), "Yesterday at 23:59");
    // 2 Dec 2026 minus 4 days is 28 November.
    assert_eq!(when(at(4, 9, 12), NOW, &UTC).sentence(), "on 28 November");
    assert_eq!(when(at(4, 9, 12), NOW, &UTC).line(), "28 November");
    assert_eq!(
        when(at(400, 9, 12), NOW, &UTC).sentence(),
        "on 28 October 2025"
    );
}

#[test]
fn dates_use_the_local_day() {
    let dubai = FixedOffset(4 * 3_600);
    // 21:00 UTC yesterday is 01:00 today in Dubai.
    assert_eq!(when(at(1, 21, 0), NOW, &dubai).sentence(), "today at 01:00");
    assert_eq!(
        when(at(1, 21, 0), NOW, &UTC).sentence(),
        "yesterday at 21:00"
    );
}

#[test]
fn updates_while_up_to_date_with_automatic_checks_on() {
    let l = UpdatesLive {
        state: UpdatesState::UpToDate,
        last_checked: Some(at(0, 9, 12)),
    };
    let r = updates_row("Not-Everything", "0.7.0", true, &l, NOW, &UTC);
    assert_eq!(r.title, "Not-Everything 0.7.0 is up to date");
    assert_eq!(r.caption, "Last checked today at 09:12.");
    assert!(!r.checking);
    assert!(r.can_check);
}

#[test]
fn updates_while_checking() {
    let l = UpdatesLive {
        state: UpdatesState::Checking,
        last_checked: Some(at(0, 9, 12)),
    };
    let r = updates_row("Not-Everything", "0.7.0", true, &l, NOW, &UTC);
    assert_eq!(r.title, "Checking for updates\u{2026}");
    assert_eq!(r.caption, "Last checked today at 09:12.");
    assert!(r.checking);
    assert!(!r.can_check);
}

#[test]
fn updates_when_the_check_did_not_get_through() {
    let l = UpdatesLive {
        state: UpdatesState::CheckFailed,
        last_checked: Some(at(1, 9, 12)),
    };
    let r = updates_row("Not-Everything", "0.7.0", true, &l, NOW, &UTC);
    assert_eq!(r.title, "Couldn\u{2019}t check for updates");
    assert_eq!(
        r.caption,
        "No connection, or the update server didn\u{2019}t answer. Last checked yesterday at 09:12."
    );
    assert!(r.can_check);
}

#[test]
fn updates_with_automatic_checks_off() {
    let l = UpdatesLive {
        state: UpdatesState::UpToDate,
        last_checked: Some(at(4, 9, 12)),
    };
    let r = updates_row("Not-Everything", "0.7.0", false, &l, NOW, &UTC);
    assert_eq!(r.title, "Not-Everything 0.7.0");
    assert_eq!(
        r.caption,
        "Automatic checks are off. Last checked on 28 November."
    );
    assert!(r.can_check);
}

#[test]
fn updates_before_any_check_and_without_an_updater() {
    let none = UpdatesLive::default();
    let r = updates_row("Not-Everything", "0.7.0", true, &none, NOW, &UTC);
    assert_eq!(r.caption, "Not checked yet.");
    let gone = UpdatesLive {
        state: UpdatesState::Unavailable,
        last_checked: None,
    };
    let r = updates_row("Not-Everything", "0.7.0", true, &gone, NOW, &UTC);
    assert_eq!(r.title, "Updates aren\u{2019}t available");
    assert_eq!(
        r.caption,
        "This copy of Not-Everything can\u{2019}t check for updates."
    );
    assert!(!r.can_check);
}

#[test]
fn the_updates_card_says_what_the_board_says() {
    assert_eq!(UPDATES_TITLE, "Updates");
    assert_eq!(AUTO_LABEL, "Check for updates automatically");
    assert_eq!(
        AUTO_CAPTION,
        "Checks once a day and asks before installing. The check sends only the app\u{2019}s version."
    );
    assert_eq!(CHECK_NOW, "Check Now");
    assert_eq!(
        UPDATES_NOTE,
        "Updates are signed, and checked before they install."
    );
}

/// Each action goes to the hook of the feature that does the work.
#[test]
fn every_action_routes_to_its_features_hook() {
    use std::path::PathBuf;
    let m = media();
    let key = m.key();
    let p = || PathBuf::from("/Users/me/x");
    let rules = [
        SettingsAction::LeaveOutFolders(vec![p()]),
        SettingsAction::SearchFolderAgain(p()),
        SettingsAction::AddBackFolders(vec![p()]),
        SettingsAction::LeaveFolderOutAgain(p()),
        SettingsAction::AddPattern("a/".into()),
        SettingsAction::RemovePattern("a/".into()),
        SettingsAction::AddProfile("Rust"),
    ];
    for a in &rules {
        assert_eq!(hook_of(a), HookPart::Rules, "{a:?}");
    }
    let network = [
        SettingsAction::AddNetworkFolder(m.clone()),
        SettingsAction::RemoveNetworkFolder(key.clone()),
        SettingsAction::SetSchedule(key.clone(), Schedule::Manual),
        SettingsAction::RescanNow(key),
        SettingsAction::RescanAll,
    ];
    for a in &network {
        assert_eq!(hook_of(a), HookPart::Network, "{a:?}");
    }
    let updates = [
        SettingsAction::SetAutomaticUpdateChecks(true),
        SettingsAction::CheckForUpdatesNow,
    ];
    for a in &updates {
        assert_eq!(hook_of(a), HookPart::Updates, "{a:?}");
    }
}
