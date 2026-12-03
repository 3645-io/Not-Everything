//! The network folders' file beside the store (runs 6.1 and 6.2).
//!
//! The index keys a network folder's entries on a volume of its own
//! ([`SavedFolder::volume`]), so the folders must come back with the same
//! volumes, and their last scans, whenever the store comes back. The
//! network thread writes them to `<store>.network` after every change
//! ([`save`]); [`crate::Engine::start_network_folders`] reads it back when
//! no saved folders are given ([`load`]).
//!
//! A text file: a header line, then one line per folder with ten fields
//! separated by tabs: the folder's number, its volume, the share's key,
//! server and name, the path inside the share, the schedule (`every:6`,
//! `daily:04:00`, `manual`), and the last scan's start, end and item count
//! (three `-` before the first scan). In each field `%`, tab, line breaks
//! and other control bytes are written `%XX`. A line that doesn't read is
//! skipped, so a damaged file loses only its folders, which are added and
//! scanned again.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use fx_model::VolumeId;

use crate::network_jobs::{FolderId, FolderSpec, LastScan, SavedFolder, ShareRef};
use crate::schedule::Schedule;

/// The file's first line.
const HEADER: &str = "not-everything network folders 1";

/// The network folders' file for the store at `store`: `<store>.network`.
pub(crate) fn path_beside(store: &Path) -> PathBuf {
    let mut name = store.file_name().unwrap_or_default().to_os_string();
    name.push(".network");
    store.with_file_name(name)
}

/// The folders saved at `path`; none when it doesn't exist or can't be
/// read.
pub(crate) fn load(path: &Path) -> Vec<SavedFolder> {
    fs::read(path).map(|b| parse(&b)).unwrap_or_default()
}

/// Saves `folders` at `path` atomically (a temporary file in the same
/// folder, synced and renamed over it), readable by the owner only: it
/// names servers and shares.
pub(crate) fn save(path: &Path, folders: &[SavedFolder]) -> io::Result<()> {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    if let Some(dir) = dir {
        fs::create_dir_all(dir)?;
    }
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(path.file_name().unwrap_or_default());
    tmp_name.push(format!(
        ".tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = path.with_file_name(tmp_name);
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = options.open(&tmp)?;
        f.write_all(&to_text(folders))?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// The file's bytes for `folders`.
pub(crate) fn to_text(folders: &[SavedFolder]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(HEADER.as_bytes());
    out.push(b'\n');
    for f in folders {
        let (started, finished, items) = match f.last_scan {
            Some(l) => (
                l.started.to_string(),
                l.finished.to_string(),
                l.items.to_string(),
            ),
            None => ("-".into(), "-".into(), "-".into()),
        };
        let fields: [Vec<u8>; 10] = [
            f.id.0.to_string().into_bytes(),
            f.volume.0.to_string().into_bytes(),
            escape(f.spec.share.key.as_bytes()),
            escape(f.spec.share.server.as_bytes()),
            escape(f.spec.share.name.as_bytes()),
            escape(&path_bytes(&f.spec.path)),
            schedule_text(f.spec.schedule).into_bytes(),
            started.into_bytes(),
            finished.into_bytes(),
            items.into_bytes(),
        ];
        out.extend_from_slice(&fields.join(&b'\t'));
        out.push(b'\n');
    }
    out
}

/// The folders in a file's bytes; lines that don't read are skipped, and
/// a file with another header holds none.
pub(crate) fn parse(bytes: &[u8]) -> Vec<SavedFolder> {
    let mut lines = bytes.split(|&b| b == b'\n');
    if lines.next() != Some(HEADER.as_bytes()) {
        return Vec::new();
    }
    lines.filter_map(parse_line).collect()
}

fn parse_line(line: &[u8]) -> Option<SavedFolder> {
    let fields: Vec<&[u8]> = line.split(|&b| b == b'\t').collect();
    let [
        id,
        volume,
        key,
        server,
        name,
        path,
        schedule,
        started,
        finished,
        items,
    ] = fields[..]
    else {
        return None;
    };
    let number = |b: &[u8]| std::str::from_utf8(b).ok()?.parse::<i64>().ok();
    let text = |b: &[u8]| String::from_utf8(unescape(b)).ok();
    let id = u32::try_from(number(id)?).ok()?;
    let volume = u32::try_from(number(volume)?).ok()?;
    if !crate::network_jobs::is_network_volume(VolumeId(volume)) {
        return None;
    }
    let last_scan = if started == b"-" {
        None
    } else {
        Some(LastScan {
            started: number(started)?,
            finished: number(finished)?,
            items: u64::try_from(number(items)?).ok()?,
        })
    };
    Some(SavedFolder {
        id: FolderId(id),
        volume: VolumeId(volume),
        spec: FolderSpec {
            share: ShareRef {
                key: text(key)?,
                server: text(server)?,
                name: text(name)?,
            },
            path: path_from(unescape(path)),
            schedule: parse_schedule(std::str::from_utf8(schedule).ok()?)?,
        },
        last_scan,
    })
}

fn schedule_text(schedule: Schedule) -> String {
    match schedule {
        Schedule::Every { hours } => format!("every:{hours}"),
        Schedule::Daily { hour, minute } => format!("daily:{hour:02}:{minute:02}"),
        Schedule::Manual => "manual".to_string(),
    }
}

fn parse_schedule(text: &str) -> Option<Schedule> {
    if text == "manual" {
        return Some(Schedule::Manual);
    }
    if let Some(hours) = text.strip_prefix("every:") {
        return Some(Schedule::every(hours.parse().ok()?));
    }
    let (hour, minute) = text.strip_prefix("daily:")?.split_once(':')?;
    Some(Schedule::daily(hour.parse().ok()?, minute.parse().ok()?))
}

fn escape(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for &b in bytes {
        if b == b'%' || b < 0x20 || b == 0x7f {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        } else {
            out.push(b);
        }
    }
    out
}

fn unescape(bytes: &[u8]) -> Vec<u8> {
    let hex = |b: u8| char::from(b).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = match (bytes[i], bytes.get(i + 1), bytes.get(i + 2)) {
            (b'%', Some(&h), Some(&l)) => hex(h)
                .zip(hex(l))
                .and_then(|(h, l)| u8::try_from(h * 16 + l).ok()),
            _ => None,
        };
        match byte {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    out
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

#[cfg(unix)]
fn path_from(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn path_from(bytes: Vec<u8>) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_jobs::NETWORK_VOLUME_FIRST;

    fn folder(id: u32, path: &str, schedule: Schedule, last: Option<LastScan>) -> SavedFolder {
        SavedFolder {
            id: FolderId(id),
            volume: VolumeId(NETWORK_VOLUME_FIRST + id),
            spec: FolderSpec {
                share: ShareRef {
                    key: "nas.local/media".into(),
                    server: "nas.local".into(),
                    name: "Media 100%\tfun".into(),
                },
                path: PathBuf::from(path),
                schedule,
            },
            last_scan: last,
        }
    }

    #[test]
    fn saved_folders_read_back_as_written() {
        let folders = vec![
            folder(0, "", Schedule::DEFAULT, None),
            folder(
                1,
                "TV/Line\nbreak",
                Schedule::every(6),
                Some(LastScan {
                    started: 1_796_119_200,
                    finished: 1_796_119_260,
                    items: 42_000,
                }),
            ),
            folder(2, "Films", Schedule::Manual, None),
            folder(3, "Old", Schedule::daily(23, 5), None),
        ];
        let text = to_text(&folders);
        assert_eq!(text.iter().filter(|&&b| b == b'\n').count(), 5);
        assert_eq!(parse(&text), folders);
    }

    #[test]
    fn lines_that_do_not_read_are_skipped() {
        let good = folder(0, "TV", Schedule::DEFAULT, None);
        let mut text = to_text(std::slice::from_ref(&good));
        text.extend_from_slice(b"7\t1\tkey\n");
        // A volume outside the network range.
        text.extend_from_slice(b"8\t5\tk\ts\tn\t\tmanual\t-\t-\t-\n");
        assert_eq!(parse(&text), vec![good]);
        assert!(parse(b"another file\n0\t1\n").is_empty());
        assert!(parse(b"").is_empty());
    }

    #[test]
    fn the_file_sits_beside_the_store_and_is_the_owners_only() {
        let dir = std::env::temp_dir().join(format!(
            "fx-network-file-{}-{}",
            std::process::id(),
            line!()
        ));
        let store = dir.join("stores").join("root.store");
        let path = path_beside(&store);
        assert_eq!(path, dir.join("stores").join("root.store.network"));
        assert!(load(&path).is_empty(), "no file: no folders");
        let folders = vec![folder(0, "TV", Schedule::DEFAULT, None)];
        save(&path, &folders).expect("saved");
        assert_eq!(load(&path), folders);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("file").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        save(&path, &[]).expect("saved again");
        assert!(load(&path).is_empty());
        let left: Vec<_> = fs::read_dir(dir.join("stores"))
            .expect("dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(left.len(), 1, "no temporary file left: {left:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}
