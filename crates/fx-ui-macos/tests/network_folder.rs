//! Tests for `fx_ui_macos::network_folder`: schedules, the time field, the
//! settings line of a network folder and finding a folder's share.

use std::path::{Path, PathBuf};

use fx_ui_macos::network_folder::{
    DEFAULT_TIME, NetworkFolder, Schedule, ScheduleChoice, TimeOfDay, add_folder, network_mounts,
    share_of, split_mount_source,
};

fn media() -> NetworkFolder {
    NetworkFolder::new(
        "nas.local",
        "Media",
        Path::new(""),
        Path::new("/Volumes/Media"),
    )
}

#[test]
fn the_default_schedule_is_every_day_at_four() {
    assert_eq!(
        Schedule::default(),
        Schedule::DailyAt(TimeOfDay { hour: 4, minute: 0 })
    );
    assert_eq!(DEFAULT_TIME.to_string(), "04:00");
    assert_eq!(media().schedule, Schedule::default());
}

#[test]
fn the_time_field_reads_common_spellings() {
    let t = |h, m| Some(TimeOfDay { hour: h, minute: m });
    assert_eq!(TimeOfDay::parse("04:00"), t(4, 0));
    assert_eq!(TimeOfDay::parse("4:00"), t(4, 0));
    assert_eq!(TimeOfDay::parse(" 23:59 "), t(23, 59));
    assert_eq!(TimeOfDay::parse("4.30"), t(4, 30));
    assert_eq!(TimeOfDay::parse("0415"), t(4, 15));
    assert_eq!(TimeOfDay::parse("7"), t(7, 0));
    assert_eq!(TimeOfDay::parse("00:00"), t(0, 0));
    for bad in [
        "", ":", "24:00", "12:60", "ab", "12:", ":30", "1:2:3", "-1:00", "123:00", "12:345",
    ] {
        assert_eq!(TimeOfDay::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn schedules_round_trip_as_text() {
    for schedule in [
        Schedule::EveryHours(1),
        Schedule::EveryHours(2),
        Schedule::EveryHours(6),
        Schedule::EveryHours(12),
        Schedule::DailyAt(TimeOfDay { hour: 4, minute: 0 }),
        Schedule::DailyAt(TimeOfDay {
            hour: 23,
            minute: 5,
        }),
        Schedule::Manual,
    ] {
        assert_eq!(Schedule::parse(&schedule.to_text()), Some(schedule));
    }
    assert_eq!(Schedule::DailyAt(DEFAULT_TIME).to_text(), "daily:04:00");
    assert_eq!(Schedule::EveryHours(6).to_text(), "every:6");
    assert_eq!(Schedule::Manual.to_text(), "manual");
    for bad in [
        "",
        "weekly",
        "every:0",
        "every:x",
        "every:999",
        "daily:25:00",
        "daily:",
    ] {
        assert_eq!(Schedule::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn the_menu_is_the_boards_six_entries() {
    let labels: Vec<_> = ScheduleChoice::menu().iter().map(|c| c.label()).collect();
    assert_eq!(
        labels,
        [
            "Every hour",
            "Every 2 hours",
            "Every 6 hours",
            "Every 12 hours",
            "Every day at",
            "Only with Rescan Now"
        ]
    );
    let separated: Vec<_> = ScheduleChoice::menu()
        .iter()
        .map(|c| c.separated())
        .collect();
    assert_eq!(separated, [false, false, false, false, true, true]);
    assert_eq!(Schedule::default().choice(), ScheduleChoice::Daily);
    assert_eq!(Schedule::EveryHours(6).choice().label(), "Every 6 hours");
    assert_eq!(Schedule::Manual.choice(), ScheduleChoice::Manual);
    let time = TimeOfDay {
        hour: 3,
        minute: 30,
    };
    assert_eq!(
        ScheduleChoice::Daily.schedule(time),
        Schedule::DailyAt(time)
    );
    assert_eq!(
        ScheduleChoice::Hours(2).schedule(time),
        Schedule::EveryHours(2)
    );
    assert_eq!(ScheduleChoice::Manual.schedule(time), Schedule::Manual);
}

#[test]
fn a_folder_is_named_after_its_last_part_or_its_share() {
    let f = media();
    assert_eq!(f.name, "Media");
    assert_eq!(f.card_title(), "Media on nas.local");
    assert_eq!(f.row_path(), "nas.local \u{b7} /Volumes/Media");
    let inner = NetworkFolder::new(
        "nas.local",
        "Media",
        Path::new("Photos/2026"),
        Path::new("/Volumes/Media/Photos/2026"),
    );
    assert_eq!(inner.name, "2026");
}

#[test]
fn a_folder_line_round_trips_with_awkward_names() {
    let mut f = NetworkFolder::new(
        "nas|1.local",
        "My Share",
        Path::new("a b/c|d"),
        Path::new("/Volumes/My Share/a b/c|d"),
    );
    f.name = " Odd | name% ".to_owned();
    f.schedule = Schedule::EveryHours(6);
    let text = f.to_text();
    assert!(!text.contains('\n'));
    assert_eq!(text.split('|').count(), 6, "{text}");
    assert_eq!(NetworkFolder::parse(&text), Some(f));
    let plain = media();
    assert_eq!(NetworkFolder::parse(&plain.to_text()), Some(plain.clone()));
    assert_eq!(
        plain.to_text(),
        "nas.local|Media||/Volumes/Media|Media|daily:04:00"
    );
}

#[test]
fn a_bad_folder_line_does_not_read_and_a_bad_schedule_becomes_the_default() {
    assert_eq!(NetworkFolder::parse(""), None);
    assert_eq!(NetworkFolder::parse("a|b|c"), None);
    assert_eq!(
        NetworkFolder::parse("|Media||/Volumes/Media|Media|manual"),
        None
    );
    assert_eq!(NetworkFolder::parse("nas|Media|||Media|manual"), None);
    let f = NetworkFolder::parse("nas|Media||/Volumes/Media|Media|sometimes").unwrap();
    assert_eq!(f.schedule, Schedule::default());
}

#[test]
fn the_same_folder_is_added_once() {
    let mut list = vec![];
    assert!(add_folder(&mut list, media()));
    let mut moved = media();
    moved.mount_path = PathBuf::from("/Volumes/Media-1");
    assert!(!add_folder(&mut list, moved), "the mount point can change");
    let other = NetworkFolder::new(
        "nas.local",
        "Backups",
        Path::new(""),
        Path::new("/Volumes/Backups"),
    );
    assert!(add_folder(&mut list, other));
    assert_eq!(list.len(), 2);
    assert_eq!(media().key(), media().key());
}

#[test]
fn mount_sources_name_a_server_and_share() {
    let s = |a: &str, b: &str| Some((a.to_owned(), b.to_owned()));
    assert_eq!(
        split_mount_source("//me@nas.local/Media"),
        s("nas.local", "Media")
    );
    assert_eq!(
        split_mount_source("//nas.local/Media"),
        s("nas.local", "Media")
    );
    assert_eq!(
        split_mount_source("//GUEST:@nas/My%20Share"),
        s("nas", "My%20Share")
    );
    assert_eq!(
        split_mount_source("nas.local:/export/media"),
        s("nas.local", "media")
    );
    assert_eq!(split_mount_source("/dev/disk3s1"), None);
    assert_eq!(split_mount_source("map auto_home"), None);
}

#[test]
fn the_mount_table_gives_network_volumes_only() {
    let output = "\
/dev/disk3s1s1 on / (apfs, sealed, local, read-only, journaled)
devfs on /dev (devfs, local, nobrowse)
//me@nas.local/Media on /Volumes/Media (smbfs, nodev, nosuid, mounted by me)
nas.local:/export/backups on /Volumes/Backups (nfs, nodev, nosuid, mounted by me)
map auto_home on /System/Volumes/Data/home (autofs, automounted, nobrowse)
";
    assert_eq!(
        network_mounts(output),
        [
            (
                "//me@nas.local/Media".to_owned(),
                PathBuf::from("/Volumes/Media")
            ),
            (
                "nas.local:/export/backups".to_owned(),
                PathBuf::from("/Volumes/Backups")
            ),
        ]
    );
}

#[test]
fn a_chosen_folder_is_found_on_its_share() {
    let mounts = vec![
        (
            "//me@nas.local/Media".to_owned(),
            PathBuf::from("/Volumes/Media"),
        ),
        (
            "//me@nas.local/Backups".to_owned(),
            PathBuf::from("/Volumes/Backups"),
        ),
    ];
    let f = share_of(Path::new("/Volumes/Media/Photos/2026"), &mounts).unwrap();
    assert_eq!(f.server, "nas.local");
    assert_eq!(f.share, "Media");
    assert_eq!(f.path_in_share, Path::new("Photos/2026"));
    assert_eq!(f.mount_path, Path::new("/Volumes/Media/Photos/2026"));
    assert_eq!(f.name, "2026");
    let share = share_of(Path::new("/Volumes/Backups"), &mounts).unwrap();
    assert_eq!(share.path_in_share, Path::new(""));
    assert_eq!(share.name, "Backups");
    assert!(share_of(Path::new("/Users/me/Documents"), &mounts).is_none());
}

#[test]
fn the_server_shows_without_its_dns_sd_service_type() {
    use fx_ui_macos::network_folder::display_server;
    assert_eq!(display_server("nas._smb._tcp.local"), "nas.local");
    assert_eq!(display_server("nas._afpovertcp._tcp.local"), "nas.local");
    assert_eq!(display_server("nas._nfs._udp.local"), "nas.local");
    assert_eq!(display_server("My NAS._smb._tcp.local"), "My NAS.local");
    assert_eq!(display_server("nas._smb._tcp."), "nas.");
    for plain in [
        "nas.local",
        "nas",
        "192.168.1.5",
        "a._b.local",
        "nas._smb._http.local",
        "_smb._tcp.local",
    ] {
        assert_eq!(display_server(plain), plain, "{plain}");
    }
}

#[test]
fn rows_and_titles_use_the_display_server_but_the_key_keeps_the_stored_one() {
    let f = NetworkFolder::new(
        "nas._smb._tcp.local",
        "TV Shows",
        Path::new(""),
        Path::new("/Volumes/TV Shows"),
    );
    assert_eq!(f.row_path(), "nas.local \u{b7} /Volumes/TV Shows");
    assert_eq!(f.card_title(), "TV Shows on nas.local");
    assert_eq!(f.key().server, "nas._smb._tcp.local");
    assert_eq!(f.server, "nas._smb._tcp.local");
}
