//! `MacPathStat` never stats a path on a network share (macOS only; runs
//! 6.1 and 6.2).
//!
//! A stat of a path on a share that stopped answering waits in the kernel,
//! and the writer, which applies every change on the Mac, would wait with
//! it. So the path stat refuses any path on a network mount (and the mount
//! point itself) without a system call on it, with an error that is not
//! "not found": the writer then leaves the index as it is. Changes on
//! shares are the network walker's.
//!
//! Contract pinned here:
//! - `MacPathStat::new()` counts the system's network mounts (the mount
//!   table, read again whenever a file system is mounted or unmounted).
//! - `MacPathStat::with_network_mounts(points)` counts `points` instead,
//!   for tests.
//! - A refused stat returns an error for which
//!   `path_stat::is_network_path_error` is true and whose kind is not
//!   `NotFound`; a path only sharing a prefix with a mount point, or
//!   outside every one, is stat'ed as before. The `/System/Volumes/Data`
//!   spelling of a path is refused too.

#![cfg(target_os = "macos")]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fx_fs::PathStat;
use fx_fs_macos::path_stat::{MacPathStat, is_network_path_error};
use fx_fs_macos::volumes::list_mounts;
use fx_testkit::disk_image::Scratch;

fn refused(result: io::Result<Option<fx_model::Entry>>) -> bool {
    match result {
        Err(e) => {
            assert_ne!(e.kind(), io::ErrorKind::NotFound, "{e}");
            is_network_path_error(&e)
        }
        Ok(_) => false,
    }
}

#[test]
fn paths_on_a_network_mount_are_refused_without_a_stat() {
    let scratch = Scratch::new("guard").unwrap();
    let share = scratch.path().join("Media");
    fs::create_dir_all(share.join("Movies")).unwrap();
    fs::write(share.join("Movies").join("film.mkv"), b"x").unwrap();
    let lookalike = scratch.path().join("Media Archive");
    fs::create_dir(&lookalike).unwrap();
    let stat = MacPathStat::with_network_mounts(vec![share.clone()]);

    // Paths that exist are refused all the same: they are not looked at.
    assert!(refused(stat.stat(&share.join("Movies").join("film.mkv"))));
    assert!(refused(stat.stat(&share.join("Movies"))));
    assert!(refused(stat.stat(&share)), "the mount point itself");
    assert!(refused(stat.stat(&share.join("Movies/./film.mkv"))));
    // A path that doesn't exist is refused, not reported gone: a stat
    // would have said `Ok(None)`.
    assert!(refused(stat.stat(&share.join("missing"))));

    // Outside the mount, as before.
    let entry = stat.stat(&lookalike).unwrap().expect("a folder");
    assert_eq!(entry.name, "Media Archive");
    assert!(stat.stat(scratch.path()).unwrap().is_some());
    assert!(
        stat.stat(&scratch.path().join("nothing"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn the_data_volume_spelling_of_a_share_path_is_refused() {
    let stat = MacPathStat::with_network_mounts(vec![PathBuf::from("/Volumes/NE-test-share")]);
    // Neither exists; a stat would say `Ok(None)`.
    assert!(refused(stat.stat(Path::new(
        "/System/Volumes/Data/Volumes/NE-test-share/x"
    ))));
    assert!(refused(stat.stat(Path::new("/Volumes/NE-test-share/x"))));
    assert!(
        stat.stat(Path::new("/Volumes/NE-test-share-2/x"))
            .unwrap()
            .is_none()
    );

    let data =
        MacPathStat::with_network_mounts(vec![PathBuf::from("/System/Volumes/Data/NE-test-home")]);
    assert!(refused(data.stat(Path::new("/NE-test-home/me/file"))));
}

#[test]
fn the_error_is_told_apart_from_other_errors() {
    assert!(!is_network_path_error(&io::Error::from(
        io::ErrorKind::PermissionDenied
    )));
    assert!(!is_network_path_error(&io::Error::other("other")));
}

#[test]
fn the_default_guard_refuses_the_systems_network_mounts() {
    let stat = MacPathStat::new();
    // Local paths are stat'ed as before.
    assert!(stat.stat(Path::new("/")).unwrap().is_some());
    assert!(stat.stat(Path::new("/Applications")).unwrap().is_some());
    // Each network mount this Mac has now (an automount such as the home
    // folders' map is one: `MNT_LOCAL` is clear) is refused, and so is a
    // path below it.
    for mount in list_mounts().unwrap() {
        if !mount.flags.network || mount.mount_point == Path::new("/") {
            continue;
        }
        let below = mount.mount_point.join("NE-not-there");
        assert!(
            refused(stat.stat(&below)),
            "{} ({})",
            below.display(),
            mount.fs_type
        );
    }
}

#[test]
fn a_clone_keeps_its_guard() {
    let scratch = Scratch::new("guard-clone").unwrap();
    let stat = MacPathStat::with_network_mounts(vec![scratch.path().to_path_buf()]);
    let copy = stat.clone();
    assert!(refused(copy.stat(scratch.path())));
}
