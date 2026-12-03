//! The app settings file.
//!
//! A line-based `key=value` UTF-8 text file with the keys `hotkey` (a
//! [`HotkeySpec`] string such as `option+space`), `launch_at_login` and
//! `fda_onboarding_dismissed` (`true` / `false`), `appearance`
//! ([`AppearanceMode`]: `system`, `light` or `dark`), `app_icon`
//! ([`AppIcon`], such as `match-row`), `your_files_first` (`true` /
//! `false`, default `true`), `sort` (the results table's [`SortState`], such
//! as `size:descending`), `column_widths` (the Name, Path and Size widths
//! the column dividers set, such as `300,480,88`; absent for the default
//! layout; [`ColumnSizes`]), the search chips `match_case`, `match_path` and
//! `regex` (`true` / `false`, default `false`; [`crate::chips`]) and
//! `index_size` (the entry count of the last complete index, for
//! "Indexing… N of about M"; absent until there is one), and, from 0.7, the
//! Exclude, Network and Updates tabs' keys: `left_out` (a folder left out of
//! search, one line per folder, in order), `added_back` (a folder inside a
//! left-out one that is searched again, one line each; [`crate::folder_rules`]),
//! `exclude_pattern` (a name pattern, one line each, in the simplified
//! gitignore syntax of [`crate::pattern_text`]), `network_folder` (one line
//! per network folder: server, share, path inside the share, the mount path
//! last seen, display name and schedule, `|` separated;
//! [`crate::network_folder`]) and `automatic_update_checks` (`true` /
//! `false`, default `true`). The lists are empty by default. Paths and
//! patterns are written with `%XX` escapes for `%`, control characters,
//! spaces at either end and bytes that aren't UTF-8, so any path round-trips
//! ([`crate::folder_rules::escape`]); a repeated key adds an entry. Reading never fails
//! on content: unknown keys, lines without `=` and `#` comment lines are
//! ignored, whitespace around keys and values is trimmed, and a bad value
//! falls back to that field's default, so files written by older versions
//! load with the newer keys at their defaults. Saving writes a temp file in
//! the same directory and renames it over the old file, so a crash never
//! leaves a half-written settings file. The file is its owner's only, as is
//! its folder ([`crate::data_folder`]).
//!
//! The file lives at `~/Library/Application Support/Not-Everything/settings`
//! ([`settings_path`]), or in the `Not-Everything Preview` folder for a
//! Preview build. The defaults follow the build channel
//! ([`Settings::defaults_for`]): only the hotkey differs, so the release and
//! Preview apps can run side by side.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::app_icon::AppIcon;
use crate::appearance::AppearanceMode;
use crate::chips::{Chip, QueryOptions};
use crate::column_sizes::ColumnSizes;
use crate::columns::SortState;
use crate::data_folder::{create_private_file, make_dir_private};
use crate::folder_rules::{escape, escape_path, unescape, unescape_path};
use crate::hotkey::HotkeySpec;
use crate::network_folder::NetworkFolder;
use fx_channel::Channel;

/// Name of the app's folder under `~/Library/Application Support`: the
/// app's name, shared with the index stores.
pub const APP_DIR_NAME: &str = crate::app_args::APP_FOLDER;

/// File name of the settings file.
pub const SETTINGS_FILE_NAME: &str = "settings";

const KEY_HOTKEY: &str = "hotkey";
const KEY_LAUNCH_AT_LOGIN: &str = "launch_at_login";
const KEY_FDA_ONBOARDING_DISMISSED: &str = "fda_onboarding_dismissed";
const KEY_APPEARANCE: &str = "appearance";
const KEY_APP_ICON: &str = "app_icon";
const KEY_YOUR_FILES_FIRST: &str = "your_files_first";
const KEY_SORT: &str = "sort";
const KEY_INDEX_SIZE: &str = "index_size";
const KEY_COLUMN_WIDTHS: &str = "column_widths";
const KEY_LEFT_OUT: &str = "left_out";
const KEY_ADDED_BACK: &str = "added_back";
const KEY_EXCLUDE_PATTERN: &str = "exclude_pattern";
const KEY_NETWORK_FOLDER: &str = "network_folder";
const KEY_AUTOMATIC_UPDATE_CHECKS: &str = "automatic_update_checks";

/// User settings. [`Default`] is this build channel's defaults.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The global summon hotkey; defaults to the channel's
    /// ([`HotkeySpec::default_for`]): option+space, or shift+option+space
    /// for the Preview app.
    pub hotkey: HotkeySpec,
    /// Whether the app registers itself as a login item; off by default.
    pub launch_at_login: bool,
    /// Whether the user dismissed the Full Disk Access banner.
    pub fda_onboarding_dismissed: bool,
    /// The app's light or dark appearance; defaults to following the
    /// system.
    pub appearance: AppearanceMode,
    /// The Dock icon; defaults to the icon inside the `.app` (Match Row).
    pub app_icon: AppIcon,
    /// Whether results in your folders come first under every sort
    /// ([`crate::your_files`]); on by default.
    pub your_files_first: bool,
    /// The results sort the window starts with, saved on every header
    /// click; defaults to Name ascending.
    pub sort: SortState,
    /// The search window's Aa, Path and .* chips, saved on every click; all
    /// off by default.
    pub search_options: QueryOptions,
    /// How many entries the last complete index held, saved when a scan
    /// finishes; `None` until one has.
    pub index_size: Option<usize>,
    /// The Name, Path and Size widths the column dividers set, saved when
    /// a drag ends, on each arrow key and on a reset; `None`, the default,
    /// for the default layout.
    pub column_widths: Option<ColumnSizes>,
    /// The folders left out of search, with everything inside them (the
    /// Exclude tab's first list); empty by default.
    pub left_out_folders: Vec<PathBuf>,
    /// The folders inside a left-out folder that are searched again (the
    /// Exclude tab's second list); empty by default.
    pub added_back_folders: Vec<PathBuf>,
    /// The name patterns left out in every folder (the Exclude tab's Names
    /// list), in the syntax of [`crate::pattern_text`]; empty by default.
    pub name_patterns: Vec<String>,
    /// The network folders searched on a rescan schedule (the Network tab);
    /// none by default.
    pub network_folders: Vec<NetworkFolder>,
    /// Whether the app checks for updates by itself once a day (the Updates
    /// tab); on by default.
    pub automatic_update_checks: bool,
}

impl Default for Settings {
    /// [`Settings::defaults_for`] this build's channel.
    fn default() -> Self {
        Settings::defaults_for(Channel::CURRENT)
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

impl Settings {
    /// The defaults of the app built for `channel`: its default hotkey, not
    /// launching at login, the onboarding not dismissed, the system
    /// appearance, the Match Row icon, your files first, Name ascending,
    /// every search chip off, no index size yet and the default column
    /// layout.
    pub fn defaults_for(channel: Channel) -> Settings {
        Settings {
            hotkey: HotkeySpec::default_for(channel),
            launch_at_login: false,
            fda_onboarding_dismissed: false,
            appearance: AppearanceMode::default(),
            app_icon: AppIcon::default(),
            your_files_first: true,
            sort: SortState::default(),
            search_options: QueryOptions::default(),
            index_size: None,
            column_widths: None,
            left_out_folders: Vec::new(),
            added_back_folders: Vec::new(),
            name_patterns: Vec::new(),
            network_folders: Vec::new(),
            automatic_update_checks: true,
        }
    }

    /// Parses the settings text. Never fails: see the module documentation
    /// for how unknown keys and bad values are handled.
    pub fn parse(text: &str) -> Settings {
        let defaults = Settings::default();
        let mut s = defaults.clone();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                KEY_HOTKEY => {
                    s.hotkey = HotkeySpec::parse(value).unwrap_or(defaults.hotkey);
                }
                KEY_LAUNCH_AT_LOGIN => {
                    s.launch_at_login = parse_bool(value).unwrap_or(defaults.launch_at_login);
                }
                KEY_FDA_ONBOARDING_DISMISSED => {
                    s.fda_onboarding_dismissed =
                        parse_bool(value).unwrap_or(defaults.fda_onboarding_dismissed);
                }
                KEY_APPEARANCE => {
                    s.appearance = AppearanceMode::parse(value).unwrap_or(defaults.appearance);
                }
                KEY_APP_ICON => {
                    s.app_icon = AppIcon::parse(value).unwrap_or(defaults.app_icon);
                }
                KEY_YOUR_FILES_FIRST => {
                    s.your_files_first = parse_bool(value).unwrap_or(defaults.your_files_first);
                }
                KEY_SORT => {
                    s.sort = SortState::parse(value).unwrap_or(defaults.sort);
                }
                KEY_INDEX_SIZE => {
                    s.index_size = value.parse().ok().filter(|&n| n > 0);
                }
                KEY_COLUMN_WIDTHS => {
                    s.column_widths = ColumnSizes::parse(value);
                }
                KEY_LEFT_OUT => {
                    if !value.is_empty() {
                        s.left_out_folders.push(unescape_path(value));
                    }
                }
                KEY_ADDED_BACK => {
                    if !value.is_empty() {
                        s.added_back_folders.push(unescape_path(value));
                    }
                }
                KEY_EXCLUDE_PATTERN => {
                    let pattern = unescape(value);
                    if crate::pattern_text::is_valid(&pattern) {
                        s.name_patterns.push(pattern);
                    }
                }
                KEY_NETWORK_FOLDER => {
                    s.network_folders.extend(NetworkFolder::parse(value));
                }
                KEY_AUTOMATIC_UPDATE_CHECKS => {
                    s.automatic_update_checks =
                        parse_bool(value).unwrap_or(defaults.automatic_update_checks);
                }
                key => {
                    if let Some(chip) = Chip::ALL.into_iter().find(|c| c.settings_key() == key) {
                        let on = parse_bool(value).unwrap_or(chip.is_on(defaults.search_options));
                        if chip.is_on(s.search_options) != on {
                            s.search_options = chip.toggle(s.search_options);
                        }
                    }
                }
            }
        }
        s
    }

    /// The settings as file text.
    pub fn to_text(&self) -> String {
        let mut text = format!(
            "{KEY_HOTKEY}={}\n{KEY_LAUNCH_AT_LOGIN}={}\n{KEY_FDA_ONBOARDING_DISMISSED}={}\n\
             {KEY_APPEARANCE}={}\n{KEY_APP_ICON}={}\n{KEY_YOUR_FILES_FIRST}={}\n\
             {KEY_SORT}={}\n",
            self.hotkey,
            self.launch_at_login,
            self.fda_onboarding_dismissed,
            self.appearance,
            self.app_icon,
            self.your_files_first,
            self.sort
        );
        for chip in Chip::ALL {
            text.push_str(&format!(
                "{}={}\n",
                chip.settings_key(),
                chip.is_on(self.search_options)
            ));
        }
        if let Some(size) = self.index_size {
            text.push_str(&format!("{KEY_INDEX_SIZE}={size}\n"));
        }
        if let Some(widths) = self.column_widths {
            text.push_str(&format!("{KEY_COLUMN_WIDTHS}={widths}\n"));
        }
        text.push_str(&format!(
            "{KEY_AUTOMATIC_UPDATE_CHECKS}={}\n",
            self.automatic_update_checks
        ));
        for folder in &self.left_out_folders {
            text.push_str(&format!("{KEY_LEFT_OUT}={}\n", escape_path(folder, &[])));
        }
        for folder in &self.added_back_folders {
            text.push_str(&format!("{KEY_ADDED_BACK}={}\n", escape_path(folder, &[])));
        }
        for pattern in &self.name_patterns {
            text.push_str(&format!("{KEY_EXCLUDE_PATTERN}={}\n", escape(pattern, &[])));
        }
        for folder in &self.network_folders {
            text.push_str(&format!("{KEY_NETWORK_FOLDER}={}\n", folder.to_text()));
        }
        text
    }

    /// Loads the settings file at `path`, or the defaults when it does not
    /// exist. Invalid UTF-8 is read lossily.
    pub fn load(path: &Path) -> io::Result<Settings> {
        match fs::read(path) {
            Ok(bytes) => Ok(Settings::parse(&String::from_utf8_lossy(&bytes))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e),
        }
    }

    /// Saves the settings to `path` atomically: creates missing parent
    /// directories, writes a temp file in the same directory, syncs it and
    /// renames it over `path`. The file gets mode 0600 and its folder 0700
    /// ([`crate::data_folder`]), also when they existed with wider modes.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let dir = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => {
                make_dir_private(d)?;
                d
            }
            // A bare file name: the current directory is not the app's to
            // change.
            _ => Path::new("."),
        };
        let file_name = path
            .file_name()
            .ok_or_else(|| io::Error::other("settings path has no file name"))?;
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let tmp = dir.join(format!(
            ".{}.tmp-{}-{}",
            file_name.to_string_lossy(),
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            let mut f = create_private_file(&tmp)?;
            f.write_all(self.to_text().as_bytes())?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }
}

/// The settings file path for the home directory `home`:
/// `<home>/Library/Application Support/Not-Everything/settings`, the
/// settings file in [`crate::app_args::app_data_folder`].
pub fn settings_path(home: &Path) -> PathBuf {
    settings_path_in(&crate::app_args::app_data_folder(home))
}

/// The settings file in the data folder `data`: `data/settings`. A
/// `--data-dir` run passes its own folder.
pub fn settings_path_in(data: &Path) -> PathBuf {
    data.join(SETTINGS_FILE_NAME)
}

/// The settings file path for the current user, from `$HOME`; `None` when
/// `HOME` is unset or empty.
pub fn user_settings_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(settings_path(Path::new(&home)))
}
