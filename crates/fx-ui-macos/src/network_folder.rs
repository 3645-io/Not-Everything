//! Network folders: a folder on a server or NAS this Mac is connected to,
//! searched on a rescan schedule (the Settings Network tab).
//!
//! The Mac is not told about changes on a network folder, so each one is
//! rescanned on a [`Schedule`]: every 1, 2, 6 or 12 hours, every day at a
//! time (04:00 by default), or only with Rescan Now. The app never connects
//! to a server itself: a folder is one on a share that is mounted (under
//! `/Volumes`), and the settings keep what is needed to know it again when
//! it is mounted later.
//!
//! # The settings file
//!
//! One `network_folder=` line per folder with six fields separated by `|`,
//! each written by [`crate::folder_rules::escape`] (so a `|` in a name
//! becomes `%7C`): the server, the share, the path inside the share (empty
//! for the share itself), the mount path last seen, the display name and the
//! schedule ([`Schedule`]'s text: `every:1`, `every:2`, `every:6`,
//! `every:12`, `daily:04:00` or `manual`). A line that doesn't read is
//! skipped.

#![forbid(unsafe_code)]

use std::fmt;
use std::path::{Path, PathBuf};

use crate::folder_rules::{escape, escape_path, unescape, unescape_path};

/// The hours the schedule menu offers.
pub const EVERY_HOURS: [u8; 4] = [1, 2, 6, 12];

/// The time of day "Every day at" starts with.
pub const DEFAULT_TIME: TimeOfDay = TimeOfDay { hour: 4, minute: 0 };

/// A time of day, 24-hour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimeOfDay {
    /// 0 to 23.
    pub hour: u8,
    /// 0 to 59.
    pub minute: u8,
}

impl TimeOfDay {
    /// Reads "04:00", "4:00", "4.00", "0400" or "4" (an hour), as the time
    /// field accepts them; `None` for anything else or a time that doesn't
    /// exist.
    pub fn parse(text: &str) -> Option<TimeOfDay> {
        let text = text.trim();
        let (h, m) = if let Some((h, m)) = text.split_once([':', '.']) {
            (h.trim(), m.trim())
        } else if text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit()) {
            text.split_at(2)
        } else {
            (text, "0")
        };
        if h.is_empty() || h.len() > 2 || m.len() > 2 || m.is_empty() {
            return None;
        }
        let hour: u8 = h.parse().ok()?;
        let minute: u8 = m.parse().ok()?;
        (hour < 24 && minute < 60).then_some(TimeOfDay { hour, minute })
    }
}

impl fmt::Display for TimeOfDay {
    /// "04:00".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

/// How often a network folder is rescanned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Schedule {
    /// Every this many hours (the menu offers [`EVERY_HOURS`]).
    EveryHours(u8),
    /// Every day at this time.
    DailyAt(TimeOfDay),
    /// Only with Rescan Now.
    Manual,
}

impl Default for Schedule {
    /// Every day at 04:00.
    fn default() -> Self {
        Schedule::DailyAt(DEFAULT_TIME)
    }
}

impl Schedule {
    /// The kinds of schedule the menu lists, in order, with the time field's
    /// state left to the caller: [`ScheduleChoice`].
    pub fn choice(self) -> ScheduleChoice {
        match self {
            Schedule::EveryHours(1) => ScheduleChoice::Hours(1),
            Schedule::EveryHours(2) => ScheduleChoice::Hours(2),
            Schedule::EveryHours(6) => ScheduleChoice::Hours(6),
            Schedule::EveryHours(12) => ScheduleChoice::Hours(12),
            Schedule::EveryHours(n) => ScheduleChoice::Hours(n),
            Schedule::DailyAt(_) => ScheduleChoice::Daily,
            Schedule::Manual => ScheduleChoice::Manual,
        }
    }

    /// The schedule's text in the settings file.
    pub fn to_text(self) -> String {
        match self {
            Schedule::EveryHours(n) => format!("every:{n}"),
            Schedule::DailyAt(t) => format!("daily:{t}"),
            Schedule::Manual => "manual".to_owned(),
        }
    }

    /// Reads [`Schedule::to_text`]'s output; `None` if it doesn't read.
    pub fn parse(text: &str) -> Option<Schedule> {
        let text = text.trim();
        if text == "manual" {
            return Some(Schedule::Manual);
        }
        if let Some(n) = text.strip_prefix("every:") {
            let n: u8 = n.parse().ok()?;
            return (1..=168).contains(&n).then_some(Schedule::EveryHours(n));
        }
        if let Some(t) = text.strip_prefix("daily:") {
            return TimeOfDay::parse(t).map(Schedule::DailyAt);
        }
        None
    }
}

/// An entry of the schedule menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScheduleChoice {
    /// "Every hour", "Every 2 hours", ...
    Hours(u8),
    /// "Every day at".
    Daily,
    /// "Only with Rescan Now".
    Manual,
}

impl ScheduleChoice {
    /// The menu's entries, in order: the four hour counts, then Every day
    /// at, then Only with Rescan Now (the board sets the last two apart
    /// with separators).
    pub fn menu() -> [ScheduleChoice; 6] {
        [
            ScheduleChoice::Hours(1),
            ScheduleChoice::Hours(2),
            ScheduleChoice::Hours(6),
            ScheduleChoice::Hours(12),
            ScheduleChoice::Daily,
            ScheduleChoice::Manual,
        ]
    }

    /// The entry's label, also the pop-up button's.
    pub fn label(self) -> String {
        match self {
            ScheduleChoice::Hours(1) => "Every hour".to_owned(),
            ScheduleChoice::Hours(n) => format!("Every {n} hours"),
            ScheduleChoice::Daily => "Every day at".to_owned(),
            ScheduleChoice::Manual => "Only with Rescan Now".to_owned(),
        }
    }

    /// Whether a separator comes before the entry in the menu.
    pub fn separated(self) -> bool {
        matches!(self, ScheduleChoice::Daily | ScheduleChoice::Manual)
    }

    /// The schedule this entry makes, keeping `time` for Every day at.
    pub fn schedule(self, time: TimeOfDay) -> Schedule {
        match self {
            ScheduleChoice::Hours(n) => Schedule::EveryHours(n),
            ScheduleChoice::Daily => Schedule::DailyAt(time),
            ScheduleChoice::Manual => Schedule::Manual,
        }
    }
}

/// What identifies a network folder: its server, share and path inside the
/// share. The app's reports and the Settings actions name folders by it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NetworkKey {
    /// The server's name.
    pub server: String,
    /// The share on it.
    pub share: String,
    /// The folder's path inside the share.
    pub path_in_share: PathBuf,
}

/// A network folder in the settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkFolder {
    /// The server's name, such as `nas.local`.
    pub server: String,
    /// The share on it, such as `Media`.
    pub share: String,
    /// The folder's path inside the share, empty for the share itself.
    pub path_in_share: PathBuf,
    /// Where the share was mounted when last seen, such as
    /// `/Volumes/Media`; the folder's own path on this Mac.
    pub mount_path: PathBuf,
    /// The name in the list and the card's title: the folder's, or the
    /// share's.
    pub name: String,
    /// The rescan schedule.
    pub schedule: Schedule,
}

impl NetworkFolder {
    /// A folder at `mount_path` (a mounted share's path on this Mac) on
    /// `server`'s `share`, `path_in_share` inside it, on the default
    /// schedule; named after its last path part.
    pub fn new(
        server: &str,
        share: &str,
        path_in_share: &Path,
        mount_path: &Path,
    ) -> NetworkFolder {
        let name = path_in_share
            .file_name()
            .or_else(|| mount_path.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| share.to_owned());
        NetworkFolder {
            server: server.to_owned(),
            share: share.to_owned(),
            path_in_share: path_in_share.to_path_buf(),
            mount_path: mount_path.to_path_buf(),
            name,
            schedule: Schedule::default(),
        }
    }

    /// The folder's [`NetworkKey`].
    pub fn key(&self) -> NetworkKey {
        NetworkKey {
            server: self.server.clone(),
            share: self.share.clone(),
            path_in_share: self.path_in_share.clone(),
        }
    }

    /// Whether `other` is the same folder: the same server, share and path
    /// inside it.
    pub fn same_folder(&self, other: &NetworkFolder) -> bool {
        self.server == other.server
            && self.share == other.share
            && self.path_in_share == other.path_in_share
    }

    /// The list row's second line: "nas.local · /Volumes/Media".
    pub fn row_path(&self) -> String {
        format!(
            "{} \u{b7} {}",
            display_server(&self.server),
            self.mount_path.display()
        )
    }

    /// The selected folder's card title: "Media on nas.local".
    pub fn card_title(&self) -> String {
        format!("{} on {}", self.name, display_server(&self.server))
    }

    /// The folder as a settings-file value.
    pub fn to_text(&self) -> String {
        let sep = ['|'];
        [
            escape(&self.server, &sep),
            escape(&self.share, &sep),
            escape_path(&self.path_in_share, &sep),
            escape_path(&self.mount_path, &sep),
            escape(&self.name, &sep),
            self.schedule.to_text(),
        ]
        .join("|")
    }

    /// Reads [`NetworkFolder::to_text`]'s output; `None` if it doesn't
    /// read. A schedule that doesn't read becomes the default.
    pub fn parse(text: &str) -> Option<NetworkFolder> {
        let fields: Vec<&str> = text.split('|').collect();
        let [server, share, path, mount, name, schedule] = fields[..] else {
            return None;
        };
        let (server, share) = (unescape(server), unescape(share));
        let mount_path = unescape_path(mount);
        if server.is_empty() || mount_path.as_os_str().is_empty() {
            return None;
        }
        Some(NetworkFolder {
            server,
            share,
            path_in_share: unescape_path(path),
            mount_path,
            name: unescape(name),
            schedule: Schedule::parse(schedule).unwrap_or_default(),
        })
    }
}

/// The server as the tabs show it: without the DNS-SD service type Bonjour
/// puts in a name (`nas._smb._tcp.local` shows as `nas.local`). A label
/// pair `._<service>._tcp` or `._<service>._udp` before the rest is dropped;
/// any other name is shown as it is. Only the display changes: the stored
/// server, and so the folder's key, stay as they were.
pub fn display_server(server: &str) -> String {
    for protocol in ["._tcp", "._udp"] {
        let Some(at) = server.find(protocol) else {
            continue;
        };
        let rest = &server[at + protocol.len()..];
        if !(rest.is_empty() || rest.starts_with('.')) {
            continue;
        }
        let head = &server[..at];
        if let Some(label) = head.rfind("._") {
            let service = &head[label + 2..];
            if label > 0 && !service.is_empty() && !service.contains('.') {
                return format!("{}{rest}", &head[..label]);
            }
        }
    }
    server.to_owned()
}

/// Adds `folder` to `list` unless the same folder is there; `false` then.
pub fn add_folder(list: &mut Vec<NetworkFolder>, folder: NetworkFolder) -> bool {
    if list.iter().any(|f| f.same_folder(&folder)) {
        return false;
    }
    list.push(folder);
    true
}

/// The server and share of the network volume mounted at `mount`, when the
/// mount table (`mounts`: each mounted volume's "from" name, such as
/// `//user@nas.local/Media` or `nas.local:/export/media`, and its mount
/// point) lists one there; the folder's path inside the share is what's left
/// of `folder` after the mount point.
pub fn share_of(folder: &Path, mounts: &[(String, PathBuf)]) -> Option<NetworkFolder> {
    let (from, mount) = mounts
        .iter()
        .filter(|(_, m)| folder.starts_with(m))
        .max_by_key(|(_, m)| m.components().count())?;
    let (server, share) = split_mount_source(from)?;
    let inside = folder.strip_prefix(mount).ok()?;
    Some(NetworkFolder::new(&server, &share, inside, folder))
}

/// The server and share in a mount's source name: `//user@server/share`
/// (SMB, AFP), `server:/path/to/share` (NFS) or `server/share`; `None` for
/// a local device name.
pub fn split_mount_source(from: &str) -> Option<(String, String)> {
    let nfs = from.split_once(":/").filter(|(h, _)| !h.contains('/'));
    if let Some((server, path)) = nfs {
        let share = path.trim_matches('/').rsplit('/').next().unwrap_or("");
        return Some((server.to_owned(), share.to_owned())).filter(|(s, _)| !s.is_empty());
    }
    let rest = from.strip_prefix("//")?;
    let (host, share) = rest.split_once('/')?;
    let server = host.rsplit('@').next().unwrap_or(host);
    if server.is_empty() {
        return None;
    }
    Some((server.to_owned(), share.trim_matches('/').to_owned()))
}

/// The network volumes in the output of `/sbin/mount`: each line reads
/// `source on /mount/point (fstype, flags…)`; those of a network file system
/// (SMB, AFP, NFS, WebDAV) give the source name and the mount point.
pub fn network_mounts(mount_output: &str) -> Vec<(String, PathBuf)> {
    mount_output
        .lines()
        .filter_map(|line| {
            let (from, rest) = line.split_once(" on ")?;
            let (point, flags) = rest.rsplit_once(" (")?;
            let fs = flags.split([',', ')']).next()?.trim();
            matches!(fs, "smbfs" | "afpfs" | "nfs" | "webdav" | "cifs")
                .then(|| (from.to_owned(), PathBuf::from(point)))
        })
        .collect()
}
