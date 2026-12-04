//! Demo data for the Settings window's screenshots (the `measure` feature):
//! the boards' made-up folders, patterns and network folders, and the state
//! each of the states board's figures shows, chosen with
//! `--settings-demo NAME` (and the tab with `--settings-tab NAME`).
//!
//! | name | figure |
//! | --- | --- |
//! | `first` | 1: Exclude, first launch (also the Network tab's empty list) |
//! | `left-out` | 2: right after leaving out a folder, with the status line |
//! | `callout` | 3: adding back a folder that isn't left out |
//! | `profile` | 4: the patterns after adding the NAS profile (the menu is the system's) |
//! | `typing` / `typing-dup` | 5: a pattern being typed; a duplicate |
//! | `syntax` | 6: the syntax popover open |
//! | `network-first` | 7: Network, first launch |
//! | `rescanning` | 8: a network folder rescanning |
//! | `not-answering` | 9: the server stopped answering |
//! | `not-connected` | 10: a folder that isn't connected |
//! | `network` | the Network board: Media connected, Backups not |
//! | `network-no-access` / `network-first-no-access` | the Network board and its empty list with Full Disk Access off (not drawn on the boards) |
//! | `exclude` | the Exclude board: three folders, one added back, five patterns |
//! | `updates`, `checking`, `failed`, `auto-off` | 12 to 14 and the Updates board |
//!
//! Paths are `/Users/me/...` and the home folder the lists abbreviate is
//! `/Users/me`: nothing of the Mac running the app shows. Full Disk Access
//! shows as granted, as on the boards, unless the demo turns it off.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use fx_fs::AccessState;

use crate::network_folder::NetworkFolder;
use crate::settings::Settings;
use crate::settings_pages::{
    Applying, NetworkLive, NetworkState, SettingsLive, SettingsTab, UpdatesLive, UpdatesState,
};

/// The home folder the demo lists abbreviate.
pub const DEMO_HOME: &str = "/Users/me";

/// A demo state.
pub struct Demo {
    /// The tab it shows.
    pub tab: SettingsTab,
    /// The settings it needs.
    pub settings: Settings,
    /// What the app reports.
    pub live: SettingsLive,
    /// Text typed in the pattern field.
    pub pattern_text: Option<String>,
    /// The line under the second list.
    pub callout: Option<String>,
    /// The selected left-out folder, by place.
    pub out_sel: Option<usize>,
    /// The selected added-back folder, by place.
    pub back_sel: Option<usize>,
    /// The selected network folder, by place.
    pub net_sel: Option<usize>,
    /// Whether the syntax popover is open.
    pub syntax: bool,
    /// The Full Disk Access the window shows.
    pub access: AccessState,
}

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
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

/// The patterns the Exclude board starts with.
fn board_patterns() -> Vec<String> {
    ["node_modules/", ".git/", "@eaDir/", "#recycle/", "*.tmp"]
        .map(str::to_owned)
        .to_vec()
}

/// Today at `hour:minute` local time, in Unix seconds, for a zone `off` seconds
/// east of UTC.
fn today_at(now: i64, off: i64, hour: i64, minute: i64) -> i64 {
    let local = now + off;
    local - local.rem_euclid(86_400) + hour * 3_600 + minute * 60 - off
}

/// The demo named `name` for a Mac whose time zone is `off` seconds east of
/// UTC, at `now` (Unix seconds); `None` for an unknown name.
pub fn demo(name: &str, base: &Settings, now: i64, off: i64) -> Option<Demo> {
    let mut d = Demo {
        tab: SettingsTab::Exclude,
        settings: Settings {
            left_out_folders: Vec::new(),
            added_back_folders: Vec::new(),
            name_patterns: Vec::new(),
            network_folders: Vec::new(),
            automatic_update_checks: true,
            ..base.clone()
        },
        live: SettingsLive::default(),
        pattern_text: None,
        callout: None,
        out_sel: None,
        back_sel: None,
        net_sel: None,
        syntax: false,
        access: AccessState::Granted,
    };
    let board_out = vec![
        p("/Users/me/Library/Caches"),
        p("/Users/me/Virtual Machines"),
        p("/Volumes/Media/Archive"),
    ];
    let network_live = |m: NetworkLive, b: NetworkLive| {
        let mut live = SettingsLive::default();
        live.network.insert(media().key(), m);
        live.network.insert(backups().key(), b);
        live
    };
    let idle = NetworkLive {
        state: NetworkState::Connected,
        items: 182_340,
        last_scan: Some(today_at(now, off, 4, 0)),
    };
    let off_line = NetworkLive {
        state: NetworkState::NotConnected,
        items: 0,
        last_scan: None,
    };
    let checked = |state: UpdatesState, ago_days: i64| UpdatesLive {
        state,
        last_checked: Some(today_at(now, off, 9, 12) - ago_days * 86_400),
    };
    match name {
        "first" => {}
        "exclude" => {
            d.settings.left_out_folders = board_out;
            d.settings.added_back_folders = vec![p("/Volumes/Media/Archive/2026")];
            d.settings.name_patterns = board_patterns();
        }
        "left-out" => {
            d.settings.left_out_folders = board_out;
            d.settings
                .left_out_folders
                .push(p("/Users/me/Old Projects"));
            d.out_sel = Some(3);
            d.live.applying = Some(Applying {
                items: 12_408,
                leaving: true,
            });
        }
        "callout" => {
            d.settings.left_out_folders = vec![p("/Volumes/Media/Archive")];
            d.settings.added_back_folders = vec![p("/Volumes/Media/Archive/2026")];
            d.callout = Some(crate::folder_rules::not_inside_text(Path::new(
                "/Users/me/Projects",
            )));
        }
        "profile" => {
            d.settings.name_patterns = board_patterns();
            d.settings.name_patterns.push("@Recycle/".to_owned());
            d.settings.name_patterns.push(".snapshot/".to_owned());
        }
        "typing" | "typing-dup" => {
            d.settings.name_patterns = vec!["node_modules/".to_owned(), "*.tmp".to_owned()];
            d.pattern_text = Some(if name == "typing" { "build/" } else { "*.tmp" }.to_owned());
        }
        "syntax" => {
            d.settings.name_patterns = board_patterns();
            d.syntax = true;
        }
        "network-first" => d.tab = SettingsTab::Network,
        "network-first-no-access" => {
            d.tab = SettingsTab::Network;
            d.access = AccessState::Denied;
        }
        "network" | "network-no-access" | "rescanning" | "not-answering" | "not-connected" => {
            if name == "network-no-access" {
                d.access = AccessState::Denied;
            }
            d.tab = SettingsTab::Network;
            d.settings.network_folders = vec![media(), backups()];
            d.net_sel = Some(0);
            d.live = match name {
                "rescanning" => network_live(
                    NetworkLive {
                        state: NetworkState::Rescanning {
                            scanned: 42_000,
                            total: 182_340,
                        },
                        ..idle
                    },
                    off_line,
                ),
                "not-answering" => network_live(
                    NetworkLive {
                        state: NetworkState::NotAnswering {
                            after_items: 42_000,
                        },
                        ..idle
                    },
                    off_line,
                ),
                "not-connected" => {
                    d.net_sel = Some(1);
                    network_live(idle, off_line)
                }
                _ => network_live(idle, off_line),
            };
        }
        "updates" | "checking" | "failed" | "auto-off" => {
            d.tab = SettingsTab::Updates;
            d.live.updates = match name {
                "checking" => checked(UpdatesState::Checking, 0),
                "failed" => checked(UpdatesState::CheckFailed, 1),
                "auto-off" => {
                    d.settings.automatic_update_checks = false;
                    checked(UpdatesState::UpToDate, 4)
                }
                _ => checked(UpdatesState::UpToDate, 0),
            };
        }
        _ => return None,
    }
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_no_access_demos_turn_full_disk_access_off() {
        let base = Settings::default();
        for name in ["network-no-access", "network-first-no-access"] {
            let d = demo(name, &base, 0, 0).expect(name);
            assert_eq!(d.tab, SettingsTab::Network, "{name}");
            assert_eq!(d.access, AccessState::Denied, "{name}");
        }
        let d = demo("network-no-access", &base, 0, 0).expect("demo");
        assert_eq!(d.settings.network_folders, vec![media(), backups()]);
        let d = demo("network", &base, 0, 0).expect("demo");
        assert_eq!(d.access, AccessState::Granted, "as on the boards");
    }
}
