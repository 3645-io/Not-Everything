//! Tests for a network share's identity (`fx_fs_macos::volumes`, runs 6.1
//! and 6.2).
//!
//! Contract pinned here:
//! - `ShareIdentity::parse(fs_type, source)` reads the server and the share
//!   from a mount's file-system type (`smbfs`, `nfs`, `afpfs`, `webdav`)
//!   and source (`f_mntfromname`), and is `None` for any other type.
//! - The user, the password, the URL scheme and the Bonjour service type
//!   are not part of the identity; the server compares in lower case, and
//!   an SMB or AFP share name too (those servers ignore its case), while
//!   an NFS export path or a WebDAV path keeps its case.
//! - `NetworkFolder::locate(path, mounts)` finds the share a folder lies
//!   on and its path inside the share; `NetworkFolder::path_in(mounts)`
//!   finds where it is now, so a share that macOS mounts at
//!   `/Volumes/Media-1` the next time is the same folder.
//! - Only network mounts are shares; a local disk never is.
//! - All of it is pure and compiles on every host.

use std::path::{Path, PathBuf};

use fx_fs_macos::volumes::{MountFlags, MountInfo, NetworkFolder, ShareIdentity, ShareProtocol};

const MNT_LOCAL: u32 = 0x0000_1000;
/// `MNT_NOSUID | MNT_NODEV`, as macOS mounts a share.
const SHARE_FLAGS: u32 = 0x0000_0008 | 0x0000_0010;

fn mount(point: &str, fs_type: &str, source: &str, raw: u32) -> MountInfo {
    MountInfo {
        mount_point: PathBuf::from(point),
        fs_type: fs_type.to_string(),
        device: source.to_string(),
        flags: MountFlags::from_raw(raw, fs_type),
        is_root: point == "/",
    }
}

fn share(point: &str, fs_type: &str, source: &str) -> MountInfo {
    mount(point, fs_type, source, SHARE_FLAGS)
}

fn id(fs_type: &str, source: &str) -> ShareIdentity {
    ShareIdentity::parse(fs_type, source)
        .unwrap_or_else(|| panic!("{fs_type} {source} should parse"))
}

// ------------------------------------------------------------- parsing

#[test]
fn smb_sources_name_server_and_share() {
    let plain = id("smbfs", "//nas.local/Media");
    assert_eq!(plain.protocol, ShareProtocol::Smb);
    assert_eq!(plain.server, "nas.local");
    assert_eq!(plain.share, "Media");

    // A user, a domain, a guest login and a port are not the share.
    for source in [
        "//me@nas.local/Media",
        "//WORKGROUP;me@nas.local/Media",
        "//GUEST:@nas.local/Media",
        "smb://me@nas.local/Media",
        "//me@NAS.LOCAL/Media/",
    ] {
        let got = id("smbfs", source);
        assert_eq!(
            (got.server.as_str(), got.share.as_str()),
            ("nas.local", "Media"),
            "{source}"
        );
    }
}

#[test]
fn percent_escapes_and_bonjour_names_are_decoded() {
    let got = id("smbfs", "//me@Media%20Server._smb._tcp.local/My%20Files");
    assert_eq!(got.server, "media server.local");
    assert_eq!(got.share, "My Files");

    let afp = id("afpfs", "//me@NAS._afpovertcp._tcp.local/Photos");
    assert_eq!(afp.protocol, ShareProtocol::Afp);
    assert_eq!(afp.server, "nas.local");
    assert_eq!(afp.share, "Photos");

    // A trailing dot on a host name is the same host.
    assert_eq!(id("smbfs", "//nas.local./Media").server, "nas.local");
}

#[test]
fn nfs_sources_name_host_and_export() {
    let got = id("nfs", "nas.local:/volume1/Media");
    assert_eq!(got.protocol, ShareProtocol::Nfs);
    assert_eq!(got.server, "nas.local");
    assert_eq!(got.share, "volume1/Media");

    let v6 = id("nfs", "[fd00::2]:/export");
    assert_eq!(v6.server, "[fd00::2]");
    assert_eq!(v6.share, "export");

    let ip = id("nfs", "192.168.1.20:/");
    assert_eq!(ip.server, "192.168.1.20");
    assert_eq!(ip.share, "");
}

#[test]
fn webdav_sources_drop_scheme_and_user() {
    let got = id(
        "webdav",
        "https://me@dav.example.com/remote.php/dav/files/me/",
    );
    assert_eq!(got.protocol, ShareProtocol::WebDav);
    assert_eq!(got.server, "dav.example.com");
    assert_eq!(got.share, "remote.php/dav/files/me");

    let port = id("webdav", "http://127.0.0.1:8080/dav");
    assert_eq!(port.server, "127.0.0.1:8080");
    assert_eq!(port.share, "dav");
}

#[test]
fn local_types_and_malformed_sources_are_not_shares() {
    for (fs_type, source) in [
        ("apfs", "/dev/disk3s1s1"),
        ("exfat", "/dev/disk4s1"),
        ("autofs", "map auto_home"),
        ("devfs", "devfs"),
        ("smbfs", ""),
        ("smbfs", "//"),
        ("smbfs", "//nas.local"),
        ("smbfs", "//nas.local/"),
        ("nfs", "no-colon"),
        ("nfs", ":/export"),
        ("webdav", "https:///path"),
    ] {
        assert_eq!(
            ShareIdentity::parse(fs_type, source),
            None,
            "{fs_type} {source}"
        );
    }
}

// ------------------------------------------------------------- sameness

#[test]
fn smb_and_afp_share_names_ignore_case_nfs_and_webdav_do_not() {
    assert!(id("smbfs", "//me@NAS.local/MEDIA").same_share(&id("smbfs", "//nas.local/media")));
    assert_eq!(
        id("smbfs", "//me@NAS.local/MEDIA").key(),
        id("smbfs", "//nas.local/media").key()
    );
    // The same share served over AFP is the same share.
    assert!(id("afpfs", "//nas.local/Media").same_share(&id("smbfs", "//nas.local/Media")));

    assert!(!id("nfs", "nas.local:/Media").same_share(&id("nfs", "nas.local:/media")));
    assert!(!id("webdav", "http://h/Dav").same_share(&id("webdav", "http://h/dav")));

    // Another server or another share is another share.
    assert!(!id("smbfs", "//nas.local/Media").same_share(&id("smbfs", "//nas2.local/Media")));
    assert!(!id("smbfs", "//nas.local/Media").same_share(&id("smbfs", "//nas.local/Backup")));
}

#[test]
fn a_mount_is_a_share_only_when_it_is_a_network_mount() {
    let smb = share("/Volumes/Media", "smbfs", "//me@nas.local/Media");
    assert_eq!(smb.share(), Some(id("smbfs", "//nas.local/Media")));

    let disk = mount("/Volumes/Backup", "apfs", "/dev/disk5s1", MNT_LOCAL);
    assert_eq!(disk.share(), None);
}

// ------------------------------------------------------------- folders

#[test]
fn a_share_mounted_at_a_new_path_is_the_same_folder() {
    let first = vec![
        mount("/", "apfs", "/dev/disk3s1s1", MNT_LOCAL),
        share("/Volumes/Media", "smbfs", "//me@nas.local/Media"),
    ];
    let folder = NetworkFolder::locate(Path::new("/Volumes/Media/Movies/2024"), &first)
        .expect("a folder on a mounted share");
    assert_eq!(folder.share, id("smbfs", "//nas.local/Media"));
    assert_eq!(folder.path, PathBuf::from("Movies/2024"));
    assert_eq!(
        folder.path_in(&first),
        Some(PathBuf::from("/Volumes/Media/Movies/2024"))
    );

    // The next day macOS mounts it at another path (a folder named Media
    // was left in /Volumes), through its Bonjour name, without the user.
    let later = vec![
        mount("/", "apfs", "/dev/disk3s1s1", MNT_LOCAL),
        share("/Volumes/Media-1", "smbfs", "//NAS._smb._tcp.local/MEDIA"),
    ];
    assert_eq!(
        folder.path_in(&later),
        Some(PathBuf::from("/Volumes/Media-1/Movies/2024"))
    );
    assert_eq!(
        NetworkFolder::locate(Path::new("/Volumes/Media-1/Movies/2024"), &later),
        Some(folder.clone()),
        "found again from its new path, it is the same folder"
    );

    // Not mounted: not connected.
    let gone = vec![mount("/", "apfs", "/dev/disk3s1s1", MNT_LOCAL)];
    assert_eq!(folder.path_in(&gone), None);
}

#[test]
fn the_share_root_itself_is_a_folder_with_an_empty_path() {
    let mounts = vec![share("/Volumes/Media", "smbfs", "//nas.local/Media")];
    let folder = NetworkFolder::locate(Path::new("/Volumes/Media"), &mounts).expect("the share");
    assert_eq!(folder.path, PathBuf::new());
    assert_eq!(
        folder.path_in(&mounts),
        Some(PathBuf::from("/Volumes/Media"))
    );
}

#[test]
fn local_folders_and_lookalike_paths_are_not_network_folders() {
    let mounts = vec![
        mount("/", "apfs", "/dev/disk3s1s1", MNT_LOCAL),
        share("/Volumes/Media", "smbfs", "//nas.local/Media"),
        mount("/Volumes/Backup", "apfs", "/dev/disk5s1", MNT_LOCAL),
    ];
    for path in [
        "/Users/me/Movies",
        "/Volumes/Backup/Media",
        // Shares a prefix with the mount point but is another folder.
        "/Volumes/Media Archive/x",
        "/Volumes",
        "relative/Media",
    ] {
        assert_eq!(
            NetworkFolder::locate(Path::new(path), &mounts),
            None,
            "{path}"
        );
    }
}

#[test]
fn the_deepest_mount_wins() {
    // A share mounted inside a folder of another share (possible with
    // mount_smbfs): the folder is on the inner one.
    let mounts = vec![
        share("/Users/me/nas", "smbfs", "//nas.local/Home"),
        share("/Users/me/nas/media", "nfs", "nas.local:/volume1/Media"),
    ];
    let folder =
        NetworkFolder::locate(Path::new("/Users/me/nas/media/Films"), &mounts).expect("a folder");
    assert_eq!(folder.share, id("nfs", "nas.local:/volume1/Media"));
    assert_eq!(folder.path, PathBuf::from("Films"));
}

#[test]
fn a_share_mounted_twice_resolves_to_its_first_mount() {
    let mounts = vec![
        share("/Volumes/Media", "smbfs", "//nas.local/Media"),
        share("/Volumes/Media-1", "smbfs", "//other@nas.local/Media"),
    ];
    let folder = NetworkFolder {
        share: id("smbfs", "//nas.local/Media"),
        path: PathBuf::from("Movies"),
    };
    assert_eq!(
        folder.path_in(&mounts),
        Some(PathBuf::from("/Volumes/Media/Movies"))
    );
}

#[test]
fn the_folder_key_names_share_and_path() {
    let a = NetworkFolder {
        share: id("smbfs", "//me@NAS.local/Media"),
        path: PathBuf::from("Movies"),
    };
    let b = NetworkFolder {
        share: id("smbfs", "//nas.local/media"),
        path: PathBuf::from("Movies"),
    };
    assert_eq!(a.share.key(), b.share.key());
    assert!(a.share.key().contains("nas.local"));
    assert_eq!(a.label(), "Movies");
    let root = NetworkFolder {
        share: id("smbfs", "//nas.local/Media"),
        path: PathBuf::new(),
    };
    assert_eq!(root.label(), "Media");
}

#[cfg(target_os = "macos")]
#[test]
fn the_mounted_shares_come_from_the_mount_table_with_their_keys() {
    use fx_fs_macos::network::{MacShareMounts, ShareMounts};
    use fx_fs_macos::volumes::list_mounts;
    let shares = MacShareMounts.mounted().expect("the mount table reads");
    let mounts = list_mounts().expect("the mount table reads");
    // One per network mount naming a share, with the key its identity gives.
    let expected: Vec<(String, std::path::PathBuf)> = mounts
        .iter()
        .filter_map(|m| m.share().map(|s| (s.key(), m.mount_point.clone())))
        .collect();
    let got: Vec<(String, std::path::PathBuf)> = shares
        .iter()
        .map(|s| (s.key.clone(), s.mount_point.clone()))
        .collect();
    assert_eq!(got, expected);
    assert!(
        shares
            .iter()
            .all(|s| s.mount_point.is_absolute() && !s.key.is_empty())
    );
}
