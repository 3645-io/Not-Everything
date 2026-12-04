//! Volume and mount table.
//!
//! [`list_mounts`] (macOS only) reads the mounted file systems with
//! `getfsstat(MNT_NOWAIT)` and returns one [`MountInfo`] per mount.
//! [`mount_policy`] decides, purely from a [`MountInfo`], whether the
//! scanner indexes a mount or only lists it:
//!
//! * The local boot volume at `/` is indexed.
//! * With [`ExternalVolumes`] given ([`mount_policy_with`]; run 2.4),
//!   external volumes are indexed too: a local, non-network APFS, HFS+,
//!   FAT or exFAT volume mounted directly in the external volumes folder
//!   (`/Volumes`) that the Finder shows (`MNT_DONTBROWSE` clear, so Time
//!   Machine snapshots, the Recovery volume and `-nobrowse` disk images are
//!   left out unless [`ExternalVolumes::include_hidden`] is set).
//! * Every other mount point, including the Data volume at
//!   `/System/Volumes/Data` (reached through firmlinks from `/`), the other
//!   system volumes, `devfs` and `autofs`, is listed but not entered.
//! * Network mounts (`MNT_LOCAL` clear, or `smbfs`, `nfs`, `afpfs`,
//!   `webdav`) are never entered by the scanner: a folder on a share that
//!   the user adds is walked by `network::walk` instead (runs 6.1 and
//!   6.2, macOS only), on its own thread and under a watchdog.
//!
//! A share is remembered by its identity ([`ShareIdentity`]): its server
//! and share as the mount's source names them, not where it is mounted,
//! so a share that macOS mounts at `/Volumes/Media-1` the next time is the
//! same share, and a folder the user added on it ([`NetworkFolder`]) is
//! found again.
//!
//! Everything except [`list_mounts`] is pure and compiles on every host.

use std::path::{Path, PathBuf};

/// `MNT_RDONLY` (`sys/mount.h`).
const MNT_RDONLY: u32 = 0x0000_0001;
/// `MNT_LOCAL` (`sys/mount.h`).
const MNT_LOCAL: u32 = 0x0000_1000;
/// `MNT_DONTBROWSE` (`sys/mount.h`): the Finder does not show the mount.
const MNT_DONTBROWSE: u32 = 0x0010_0000;

/// The folder macOS mounts external volumes in.
pub const EXTERNAL_VOLUMES_FOLDER: &str = "/Volumes";

/// File-system types indexed on external volumes: APFS, HFS+, FAT
/// (`msdos`) and exFAT.
pub const EXTERNAL_FS_TYPES: &[&str] = &["apfs", "hfs", "msdos", "exfat"];

/// File-system types that are always network mounts.
const NETWORK_FS_TYPES: &[&str] = &["smbfs", "nfs", "afpfs", "webdav"];

/// The classification of a mount's `statfs.f_flags` word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountFlags {
    /// `MNT_LOCAL` is set.
    pub local: bool,
    /// `MNT_RDONLY` is set.
    pub readonly: bool,
    /// `MNT_LOCAL` is clear, or the type is a network file system.
    pub network: bool,
    /// `MNT_DONTBROWSE` is clear: the Finder shows the mount.
    pub browsable: bool,
}

impl MountFlags {
    /// Classifies a raw `statfs.f_flags` word for a mount of type
    /// `fs_type` (`f_fstypename`).
    #[must_use]
    pub fn from_raw(raw: u32, fs_type: &str) -> MountFlags {
        let local = raw & MNT_LOCAL != 0;
        MountFlags {
            local,
            readonly: raw & MNT_RDONLY != 0,
            network: !local || NETWORK_FS_TYPES.contains(&fs_type),
            browsable: raw & MNT_DONTBROWSE == 0,
        }
    }
}

/// One mounted file system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountInfo {
    /// Where it is mounted (`f_mntonname`).
    pub mount_point: PathBuf,
    /// File-system type (`f_fstypename`), e.g. `apfs`.
    pub fs_type: String,
    /// Mounted device or source (`f_mntfromname`), e.g. `/dev/disk3s1s1`.
    pub device: String,
    /// Classified mount flags.
    pub flags: MountFlags,
    /// True for the mount at `/`.
    pub is_root: bool,
}

/// What the scanner does with a mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountPolicy {
    /// Scan and index it.
    Index,
    /// Show the mount point as an entry but never enter it.
    ListOnly,
}

/// Which external volumes are indexed (run 2.4): those mounted directly
/// in [`folder`](Self::folder), of a type in [`EXTERNAL_FS_TYPES`], local
/// and not network, and shown by the Finder unless
/// [`include_hidden`](Self::include_hidden) is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalVolumes {
    /// The folder external volumes are mounted in, canonical (no symlinks):
    /// [`EXTERNAL_VOLUMES_FOLDER`] for the app. Only mounts directly in it
    /// are indexed.
    pub folder: PathBuf,
    /// Index mounts the Finder hides (`MNT_DONTBROWSE`) too. Off for the
    /// app, where those are Time Machine snapshots, the Recovery volume and
    /// disk images attached with `-nobrowse`; tests turn it on to index
    /// the disk images they attach that way.
    pub include_hidden: bool,
}

impl ExternalVolumes {
    /// The app's setting: browsable volumes in `/Volumes`.
    #[must_use]
    pub fn system() -> ExternalVolumes {
        ExternalVolumes {
            folder: PathBuf::from(EXTERNAL_VOLUMES_FOLDER),
            include_hidden: false,
        }
    }

    /// Whether `mount` is an external volume this setting indexes. Never
    /// true for the root mount.
    #[must_use]
    pub fn indexes(&self, mount: &MountInfo) -> bool {
        !mount.is_root
            && mount.flags.local
            && !mount.flags.network
            && (mount.flags.browsable || self.include_hidden)
            && EXTERNAL_FS_TYPES.contains(&mount.fs_type.as_str())
            && mount.mount_point.parent() == Some(self.folder.as_path())
            && mount.mount_point.file_name().is_some()
    }
}

/// The policy without external volumes: only the local, non-network root
/// `/` is indexed; every other mount is [`MountPolicy::ListOnly`]. Pure.
#[must_use]
pub fn mount_policy(mount: &MountInfo) -> MountPolicy {
    mount_policy_with(mount, None)
}

/// The policy: the local, non-network root `/` is indexed, and so is every
/// external volume `external` indexes ([`ExternalVolumes::indexes`]);
/// every other mount is [`MountPolicy::ListOnly`]. Pure.
#[must_use]
pub fn mount_policy_with(mount: &MountInfo, external: Option<&ExternalVolumes>) -> MountPolicy {
    let is_root = mount.is_root && mount.mount_point == Path::new("/");
    let local_root = is_root && mount.flags.local && !mount.flags.network;
    if local_root || external.is_some_and(|e| e.indexes(mount)) {
        MountPolicy::Index
    } else {
        MountPolicy::ListOnly
    }
}

// ------------------------------------------------------------- shares

/// The network file systems a share can be mounted with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShareProtocol {
    /// SMB (`smbfs`), what the Finder's Connect to Server uses for `smb://`.
    Smb,
    /// NFS (`nfs`).
    Nfs,
    /// AFP (`afpfs`).
    Afp,
    /// WebDAV (`webdav`).
    WebDav,
}

impl ShareProtocol {
    /// The protocol of a mount of file-system type `fs_type`
    /// (`f_fstypename`); `None` for anything but a network file system.
    #[must_use]
    pub fn from_fs_type(fs_type: &str) -> Option<ShareProtocol> {
        match fs_type {
            "smbfs" => Some(ShareProtocol::Smb),
            "nfs" => Some(ShareProtocol::Nfs),
            "afpfs" => Some(ShareProtocol::Afp),
            "webdav" => Some(ShareProtocol::WebDav),
            _ => None,
        }
    }

    /// Whether the servers of this protocol ignore the case of a share's
    /// name: SMB and AFP do; an NFS export or a WebDAV path is a path on
    /// the server, which may not.
    fn share_ignores_case(self) -> bool {
        matches!(self, ShareProtocol::Smb | ShareProtocol::Afp)
    }
}

/// A network share: the server and the share a mount's source names
/// (`f_mntfromname`), whatever path it is mounted at.
///
/// * The server is the host (and port, if the source gives one) in lower
///   case, without the user, password or domain, the URL scheme, a
///   trailing dot or a Bonjour service type: `NAS._smb._tcp.local` is
///   `nas.local`. A server reached by its address one day and by its name
///   the next is not recognized as the same one.
/// * The share is the rest of the source without its leading and trailing
///   slashes, with percent escapes decoded: the share name for SMB and AFP
///   (`Media`), the exported path for NFS (`volume1/Media`) and the URL
///   path for WebDAV.
///
/// Two identities are the same share ([`same_share`](Self::same_share),
/// and so `==` and `Hash`) when their [`key`](Self::key)s are equal: an
/// SMB or AFP share name compares ignoring case, as those servers do, and
/// the same share served over both is one share.
#[derive(Debug, Clone)]
pub struct ShareIdentity {
    /// How it is mounted.
    pub protocol: ShareProtocol,
    /// The server, in lower case.
    pub server: String,
    /// The share, as the source spells it (decoded).
    pub share: String,
}

impl ShareIdentity {
    /// The identity of a mount of type `fs_type` from `source`; `None` when
    /// the type is not a network file system or the source names no
    /// server (or, for SMB and AFP, no share).
    #[must_use]
    pub fn parse(fs_type: &str, source: &str) -> Option<ShareIdentity> {
        let protocol = ShareProtocol::from_fs_type(fs_type)?;
        let (host, path) = match protocol {
            ShareProtocol::Nfs => split_nfs(source)?,
            _ => split_url(source)?,
        };
        let server = normalize_host(host)?;
        let share = percent_decode(path.trim_matches('/'));
        if share.is_empty() && matches!(protocol, ShareProtocol::Smb | ShareProtocol::Afp) {
            return None;
        }
        Some(ShareIdentity {
            protocol,
            server,
            share,
        })
    }

    /// The text two identities compare by: the server, a slash and the
    /// share (in lower case for SMB and AFP). Stable across mounts, so it
    /// is what a setting saves to find the share again.
    #[must_use]
    pub fn key(&self) -> String {
        let share = if self.protocol.share_ignores_case() {
            self.share.to_lowercase()
        } else {
            self.share.clone()
        };
        format!("{}/{}", self.server, share)
    }

    /// Whether `other` is the same share ([`key`](Self::key)s equal).
    #[must_use]
    pub fn same_share(&self, other: &ShareIdentity) -> bool {
        self.key() == other.key()
    }
}

impl PartialEq for ShareIdentity {
    fn eq(&self, other: &ShareIdentity) -> bool {
        self.same_share(other)
    }
}

impl Eq for ShareIdentity {}

impl std::hash::Hash for ShareIdentity {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

/// `host:/path` (NFS), with a bracketed IPv6 host allowed.
fn split_nfs(source: &str) -> Option<(&str, &str)> {
    if let Some(rest) = source.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &source[..close + 2];
        let path = rest[close + 1..].strip_prefix(':')?;
        return Some((host, path));
    }
    let (host, path) = source.split_once(':')?;
    path.starts_with('/').then_some((host, path))
}

/// `scheme://user@host:port/path` or `//user@host/path` (SMB, AFP,
/// WebDAV): the host (with any port) and the path.
fn split_url(source: &str) -> Option<(&str, &str)> {
    let rest = match source.find("://") {
        Some(at) => &source[at + 3..],
        None => source.strip_prefix("//")?,
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    // The user (`DOMAIN;user:password@`) ends at the last `@`.
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    Some((host, path))
}

/// The Bonjour service types a share's server can be named with.
const SERVICE_TYPES: &[&str] = &[
    "._smb._tcp",
    "._afpovertcp._tcp",
    "._webdav._tcp",
    "._webdavs._tcp",
    "._nfs._tcp",
];

/// A host as the identity keeps it: decoded, in lower case, without a
/// trailing dot or a Bonjour service type. `None` when empty.
fn normalize_host(host: &str) -> Option<String> {
    let mut host = percent_decode(host).to_lowercase();
    for service in SERVICE_TYPES {
        if let Some(at) = host.find(service) {
            host.replace_range(at..at + service.len(), "");
        }
    }
    let host = host.trim_end_matches('.');
    (!host.is_empty()).then(|| host.to_string())
}

/// `text` with its `%XX` escapes decoded; an escape that isn't two hex
/// digits stays as it is, and bytes that don't form UTF-8 are replaced.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |b: u8| char::from(b).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escape = match (bytes[i], bytes.get(i + 1), bytes.get(i + 2)) {
            (b'%', Some(&h), Some(&l)) => hex(h).zip(hex(l)),
            _ => None,
        };
        match escape.and_then(|(h, l)| u8::try_from(h * 16 + l).ok()) {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl MountInfo {
    /// The share this mount is, when it is a network mount of a share
    /// ([`ShareIdentity::parse`]); `None` for a local volume.
    #[must_use]
    pub fn share(&self) -> Option<ShareIdentity> {
        if !self.flags.network {
            return None;
        }
        ShareIdentity::parse(&self.fs_type, &self.device)
    }
}

/// A folder on a network share, as the user added it: the share and the
/// folder's path inside it (empty for the share itself). It names the
/// folder wherever the share is mounted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NetworkFolder {
    /// The share.
    pub share: ShareIdentity,
    /// The folder's path below the share's mount point, without a leading
    /// slash; empty for the share itself.
    pub path: PathBuf,
}

impl NetworkFolder {
    /// The network folder at absolute `path`: the share mounted deepest
    /// above it (or at it) in `mounts`, and the rest of the path. `None`
    /// when `path` is not on a mounted share. Pure: nothing on the share is
    /// looked at.
    #[must_use]
    pub fn locate(path: &Path, mounts: &[MountInfo]) -> Option<NetworkFolder> {
        if !path.is_absolute() {
            return None;
        }
        let (mount, share) = mounts
            .iter()
            .filter(|m| path.starts_with(&m.mount_point))
            .filter_map(|m| m.share().map(|s| (m, s)))
            .max_by_key(|(m, _)| m.mount_point.components().count())?;
        let rest = path.strip_prefix(&mount.mount_point).ok()?;
        Some(NetworkFolder {
            share,
            path: rest.to_path_buf(),
        })
    }

    /// Where the folder is now: the first mount of its share in `mounts`
    /// joined with its path. `None` while the share isn't mounted.
    #[must_use]
    pub fn path_in(&self, mounts: &[MountInfo]) -> Option<PathBuf> {
        self.mount_in(mounts)
            .map(|m| m.mount_point.join(&self.path))
    }

    /// The first mount of the folder's share in `mounts`.
    #[must_use]
    pub fn mount_in<'a>(&self, mounts: &'a [MountInfo]) -> Option<&'a MountInfo> {
        mounts
            .iter()
            .find(|m| m.share().is_some_and(|s| s == self.share))
    }

    /// A short name for the folder, as the status line shows it
    /// ("Rescanning Media…"): its own name, or the share's last name for
    /// the share itself.
    #[must_use]
    pub fn label(&self) -> String {
        if let Some(name) = self.path.file_name() {
            return name.to_string_lossy().into_owned();
        }
        match self.share.share.rsplit('/').next() {
            Some(last) if !last.is_empty() => last.to_string(),
            _ => self.share.server.clone(),
        }
    }
}

#[cfg(target_os = "macos")]
pub use macos::list_mounts;

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CStr, OsStr, c_char, c_int};
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use super::{MountFlags, MountInfo};

    /// Lists the mounted file systems with `getfsstat(MNT_NOWAIT)`.
    ///
    /// # Errors
    ///
    /// The `getfsstat` error.
    pub fn list_mounts() -> io::Result<Vec<MountInfo>> {
        let entry_size = c_int::try_from(std::mem::size_of::<libc::statfs>())
            .map_err(|_| io::Error::other("statfs too large"))?;
        // SAFETY: a null buffer asks only for the number of mounts.
        let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        // Mounts can appear between the two calls: leave room and retry
        // while the buffer comes back full.
        let mut capacity = usize::try_from(count).unwrap_or(0) + 8;
        loop {
            // SAFETY: `statfs` is plain old data; all-zero is a valid value.
            let mut buf: Vec<libc::statfs> = vec![unsafe { std::mem::zeroed() }; capacity];
            let bytes = c_int::try_from(capacity)
                .ok()
                .and_then(|n| n.checked_mul(entry_size))
                .ok_or_else(|| io::Error::other("too many mounts"))?;
            // SAFETY: `buf` holds `capacity` entries, `bytes` bytes in all.
            let got = unsafe { libc::getfsstat(buf.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
            if got < 0 {
                return Err(io::Error::last_os_error());
            }
            let got = usize::try_from(got).unwrap_or(0);
            if got >= capacity {
                capacity *= 2;
                continue;
            }
            buf.truncate(got);
            return Ok(buf.iter().map(to_mount_info).collect());
        }
    }

    fn to_mount_info(st: &libc::statfs) -> MountInfo {
        let mount_point = PathBuf::from(OsStr::from_bytes(c_field(&st.f_mntonname)));
        let fs_type = String::from_utf8_lossy(c_field(&st.f_fstypename)).into_owned();
        let device = String::from_utf8_lossy(c_field(&st.f_mntfromname)).into_owned();
        let flags = MountFlags::from_raw(st.f_flags, &fs_type);
        let is_root = mount_point == Path::new("/");
        MountInfo {
            mount_point,
            fs_type,
            device,
            flags,
            is_root,
        }
    }

    /// The bytes of a fixed-size, NUL-terminated `char` array (the whole
    /// array if it has no NUL).
    fn c_field(field: &[c_char]) -> &[u8] {
        // SAFETY: `c_char` and `u8` have the same size and alignment.
        let bytes: &[u8] =
            unsafe { std::slice::from_raw_parts(field.as_ptr().cast::<u8>(), field.len()) };
        CStr::from_bytes_until_nul(bytes).map_or(bytes, CStr::to_bytes)
    }
}
