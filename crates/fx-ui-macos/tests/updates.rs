//! Tests for `fx_ui_macos::updates`: what the bundle tells Sparkle, per
//! channel, and the build number of a Preview build.
//!
//! Contract exercised here:
//!
//! - `feed_url(Channel) -> Option<&'static str>`: the release app reads the
//!   release feed, a release candidate the Preview feed, a beta has none (so
//!   it has no updater). The Preview app never names the release feed.
//! - `info_plist_entries(Channel, public_key) -> Result<Vec<(key, value)>,
//!   PublicKeyError>`: the Sparkle keys of `Info.plist`: the feed, the
//!   EdDSA public key, a daily automatic check from the first launch, no
//!   automatic install, no system profile, and verification before
//!   extraction and a signed feed. A beta gets none (`Ok(vec![])`); a
//!   channel with a feed but no valid key is refused.
//! - `public_key_is_valid(&str)`: 44 base64 characters for 32 bytes.
//! - `bundle_version(Channel, number)`: the release's build number alone
//!   (700), a Preview build's with its candidate's number (700.1).

use fx_channel::Channel;
use fx_ui_macos::bundle::bundle_version;
use fx_ui_macos::settings_pages::{UpdatesLive, UpdatesState};
use fx_ui_macos::updates::{
    CHECK_INTERVAL_SECONDS, PREVIEW_FEED_URL, PlistValue, PublicKeyError, RELEASE_FEED_URL,
    UpdaterState, feed_url, info_plist_entries, live_of, public_key_is_valid,
};
use std::time::{Duration, UNIX_EPOCH};

/// A well-formed key (32 bytes, base64), not a real one.
const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

fn value<'a>(entries: &'a [(&'static str, PlistValue)], key: &str) -> Option<&'a PlistValue> {
    entries.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
}

#[test]
fn each_channel_reads_its_own_feed() {
    assert_eq!(feed_url(Channel::Release), Some(RELEASE_FEED_URL));
    assert_eq!(feed_url(Channel::Rc), Some(PREVIEW_FEED_URL));
    assert_eq!(feed_url(Channel::Beta), None);
    assert_eq!(
        RELEASE_FEED_URL,
        "https://updates.3645.io/not-everything/appcast.xml"
    );
    assert_eq!(
        PREVIEW_FEED_URL,
        "https://updates.3645.io/not-everything/preview/appcast.xml"
    );
}

#[test]
fn the_feeds_are_https() {
    for url in [RELEASE_FEED_URL, PREVIEW_FEED_URL] {
        assert!(url.starts_with("https://"), "{url}");
    }
}

#[test]
fn a_preview_build_never_names_the_release_feed() {
    for channel in [Channel::Rc, Channel::Beta] {
        let entries = info_plist_entries(channel, KEY).unwrap();
        for (key, v) in &entries {
            if let PlistValue::Text(text) = v {
                assert_ne!(text, RELEASE_FEED_URL, "{channel:?} {key}");
                assert!(!text.contains(RELEASE_FEED_URL), "{channel:?} {key}");
            }
        }
    }
    // The Preview feed is not a prefix-match of the release one either.
    assert!(!PREVIEW_FEED_URL.contains(RELEASE_FEED_URL));
}

#[test]
fn the_release_and_the_candidate_get_the_updater_keys() {
    for (channel, feed) in [
        (Channel::Release, RELEASE_FEED_URL),
        (Channel::Rc, PREVIEW_FEED_URL),
    ] {
        let e = info_plist_entries(channel, KEY).unwrap();
        assert_eq!(
            value(&e, "SUFeedURL"),
            Some(&PlistValue::Text(feed.into())),
            "{channel:?}"
        );
        assert_eq!(
            value(&e, "SUPublicEDKey"),
            Some(&PlistValue::Text(KEY.into()))
        );
        // On from the first launch, daily, with no permission prompt.
        assert_eq!(
            value(&e, "SUEnableAutomaticChecks"),
            Some(&PlistValue::Bool(true))
        );
        assert_eq!(CHECK_INTERVAL_SECONDS, 86_400);
        assert_eq!(
            value(&e, "SUScheduledCheckInterval"),
            Some(&PlistValue::Integer(86_400))
        );
        // Ask before installing, and never offer to install silently.
        assert_eq!(
            value(&e, "SUAutomaticallyUpdate"),
            Some(&PlistValue::Bool(false))
        );
        assert_eq!(
            value(&e, "SUAllowsAutomaticUpdates"),
            Some(&PlistValue::Bool(false))
        );
        // No system profile.
        assert_eq!(
            value(&e, "SUEnableSystemProfiling"),
            Some(&PlistValue::Bool(false))
        );
        // Verify the archive's signature before unpacking it, and the feed's.
        assert_eq!(
            value(&e, "SUVerifyUpdateBeforeExtraction"),
            Some(&PlistValue::Bool(true))
        );
        assert_eq!(
            value(&e, "SURequireSignedFeed"),
            Some(&PlistValue::Bool(true))
        );
        // No web view with scripts in the update window.
        assert_eq!(
            value(&e, "SUEnableJavaScript"),
            Some(&PlistValue::Bool(false))
        );
    }
}

#[test]
fn keys_are_unique() {
    let e = info_plist_entries(Channel::Release, KEY).unwrap();
    let mut keys: Vec<_> = e.iter().map(|(k, _)| *k).collect();
    keys.sort_unstable();
    let n = keys.len();
    keys.dedup();
    assert_eq!(keys.len(), n);
}

#[test]
fn a_beta_has_no_updater_keys() {
    assert_eq!(info_plist_entries(Channel::Beta, KEY), Ok(vec![]));
    assert_eq!(info_plist_entries(Channel::Beta, ""), Ok(vec![]));
}

#[test]
fn a_channel_with_a_feed_refuses_a_missing_or_malformed_key() {
    for channel in [Channel::Release, Channel::Rc] {
        for bad in [
            "",
            "   ",
            "not a key",
            "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            "AAEC",
        ] {
            assert_eq!(
                info_plist_entries(channel, bad),
                Err(PublicKeyError),
                "{channel:?} {bad:?}"
            );
        }
    }
}

#[test]
fn a_public_key_is_32_bytes_of_base64() {
    assert!(public_key_is_valid(KEY));
    // Too short, too long, bad characters, padding in the wrong place.
    assert!(!public_key_is_valid(""));
    assert!(!public_key_is_valid(&KEY[..43]));
    assert!(!public_key_is_valid(&format!("{KEY}A")));
    assert!(!public_key_is_valid(
        "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8!"
    ));
    assert!(!public_key_is_valid(
        "=AECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"
    ));
    // The key's last character is the padding of 32 bytes.
    assert!(!public_key_is_valid(
        "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh88"
    ));
}

#[test]
fn a_release_keeps_its_plain_build_number_and_a_candidate_adds_its_own() {
    assert_eq!(bundle_version(Channel::Release, 0, 700), "700");
    assert_eq!(bundle_version(Channel::Rc, 1, 700), "700.1");
    assert_eq!(bundle_version(Channel::Rc, 2, 700), "700.2");
    assert_eq!(bundle_version(Channel::Beta, 3, 700), "700.3");
    assert_eq!(bundle_version(Channel::Rc, 12, 200), "200.12");
}

#[test]
fn rc_2_is_newer_than_rc_1_by_sparkle_s_comparison() {
    // Sparkle compares dotted numbers part by part, numerically.
    let parts = |s: &str| -> Vec<u32> { s.split('.').map(|p| p.parse().unwrap()).collect() };
    let rc1 = bundle_version(Channel::Rc, 1, 700);
    let rc2 = bundle_version(Channel::Rc, 2, 700);
    let rc10 = bundle_version(Channel::Rc, 10, 700);
    assert!(parts(&rc2) > parts(&rc1));
    assert!(parts(&rc10) > parts(&rc2));
}

#[test]
fn the_updates_tab_shows_the_updater_state() {
    let at = Some(UNIX_EPOCH + Duration::from_secs(1_796_212_800));
    let base = UpdaterState {
        checking: false,
        last_check: at,
        last_failed: false,
    };
    // No updater: unavailable, with no time.
    assert_eq!(
        live_of(None),
        UpdatesLive {
            state: UpdatesState::Unavailable,
            last_checked: None
        }
    );
    // Up to date, with the time of the last check.
    assert_eq!(
        live_of(Some(base)),
        UpdatesLive {
            state: UpdatesState::UpToDate,
            last_checked: Some(1_796_212_800)
        }
    );
    // Never checked.
    assert_eq!(
        live_of(Some(UpdaterState::default())),
        UpdatesLive {
            state: UpdatesState::UpToDate,
            last_checked: None
        }
    );
    // A check running wins over an earlier failure.
    let checking = UpdaterState {
        checking: true,
        last_failed: true,
        ..base
    };
    assert_eq!(live_of(Some(checking)).state, UpdatesState::Checking);
    // The last check failed.
    let failed = UpdaterState {
        last_failed: true,
        ..base
    };
    assert_eq!(
        live_of(Some(failed)),
        UpdatesLive {
            state: UpdatesState::CheckFailed,
            last_checked: Some(1_796_212_800)
        }
    );
}
