//! Automatic updates with Sparkle 2: what the bundle tells Sparkle, and the
//! updater's state as plain data.
//!
//! The app does not link Sparkle. A bundle made with Sparkle carries
//! `Contents/Frameworks/Sparkle.framework`, and the app loads it at launch
//! and reaches its classes by name (`appkit::updates`). A build without the
//! framework (tests, CI, `cargo run`) has no updater and works as before.
//!
//! The channels ([`fx_channel::Channel`]) read separate feeds: the release
//! app the release feed, the Preview app its own, so a release candidate
//! replaces the previous candidate and never the daily app. A beta has no
//! feed, so no updater. [`info_plist_entries`] is the list of Sparkle keys
//! `make_bundle` writes into `Info.plist`; the feed, the EdDSA public key
//! and the rest are fixed at build time, and the shipped app has no option
//! to point elsewhere (`--update-feed` exists only in `measure` builds).
//!
//! What a shipped app does: one HTTPS request a day to its feed (a few KB,
//! no system profile), from the first launch and with no permission prompt;
//! it asks before installing; and it installs only an update whose archive
//! is signed with the EdDSA key named in `Info.plist` (checked before the
//! archive is unpacked) and whose app carries the same Developer ID team as
//! the running one (Sparkle's own check, which is why Full Disk Access
//! carries over).

#![forbid(unsafe_code)]

use std::time::SystemTime;

use fx_channel::Channel;

/// The release app's feed.
pub const RELEASE_FEED_URL: &str = "https://updates.3645.io/not-everything/appcast.xml";

/// The Preview app's feed.
pub const PREVIEW_FEED_URL: &str = "https://updates.3645.io/not-everything/preview/appcast.xml";

/// The seconds between two automatic checks: a day.
pub const CHECK_INTERVAL_SECONDS: u32 = 86_400;

/// Where the bundle keeps the framework, below `Contents/`.
pub const FRAMEWORK_DIR: &str = "Frameworks/Sparkle.framework";

/// The feed `channel` reads, or `None` for a channel that has no updater
/// (a beta).
pub const fn feed_url(channel: Channel) -> Option<&'static str> {
    match channel {
        Channel::Release => Some(RELEASE_FEED_URL),
        Channel::Rc => Some(PREVIEW_FEED_URL),
        Channel::Beta => None,
    }
}

/// A value of an `Info.plist` key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlistValue {
    /// A `<string>`.
    Text(String),
    /// A `<true/>` or `<false/>`.
    Bool(bool),
    /// An `<integer>`.
    Integer(u32),
}

/// The public key was missing or is not 32 bytes of base64.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicKeyError;

impl std::fmt::Display for PublicKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "the update public key must be the 44 characters Sparkle's generate_keys prints \
             (32 bytes in base64)",
        )
    }
}

impl std::error::Error for PublicKeyError {}

/// Whether `key` is an EdDSA public key as Sparkle writes it: 32 bytes in
/// base64, 43 characters and one `=`.
pub fn public_key_is_valid(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.len() != 44 || bytes[43] != b'=' {
        return false;
    }
    let data = &bytes[..43];
    if !data
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/')
    {
        return false;
    }
    // 32 bytes leave the last character's low two bits unused.
    let last = data[42];
    let six = match last {
        b'A'..=b'Z' => last - b'A',
        b'a'..=b'z' => last - b'a' + 26,
        b'0'..=b'9' => last - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    six & 0b11 == 0
}

/// The Sparkle keys of `Info.plist` for a bundle of `channel` holding
/// Sparkle, with the EdDSA `public_key`. A channel with no feed (a beta) has
/// no updater and gets no keys.
///
/// - `SUFeedURL`: the channel's feed.
/// - `SUPublicEDKey`: the key every update's archive and the feed are
///   signed with.
/// - `SUEnableAutomaticChecks` true and `SUScheduledCheckInterval` a day:
///   checks start at the first launch with no "may we check?" prompt (the
///   Settings switch can turn them off).
/// - `SUAutomaticallyUpdate` and `SUAllowsAutomaticUpdates` false: the app
///   asks before installing, and Sparkle's window has no automatic
///   install option.
/// - `SUEnableSystemProfiling` false: no profile is sent.
/// - `SUVerifyUpdateBeforeExtraction` true: the archive's EdDSA signature
///   is verified before it is unpacked.
/// - `SURequireSignedFeed` true: the feed itself must carry a valid EdDSA
///   signature, so a host that serves a forged feed cannot offer an update.
/// - `SUEnableJavaScript` false: the release notes are shown without
///   scripts.
///
/// # Errors
///
/// [`PublicKeyError`] when the channel has a feed and `public_key` is not a
/// valid key: a bundle that would check for updates it could never verify
/// is refused rather than written.
pub fn info_plist_entries(
    channel: Channel,
    public_key: &str,
) -> Result<Vec<(&'static str, PlistValue)>, PublicKeyError> {
    let Some(feed) = feed_url(channel) else {
        return Ok(Vec::new());
    };
    if !public_key_is_valid(public_key) {
        return Err(PublicKeyError);
    }
    Ok(vec![
        ("SUFeedURL", PlistValue::Text(feed.to_owned())),
        ("SUPublicEDKey", PlistValue::Text(public_key.to_owned())),
        ("SUEnableAutomaticChecks", PlistValue::Bool(true)),
        (
            "SUScheduledCheckInterval",
            PlistValue::Integer(CHECK_INTERVAL_SECONDS),
        ),
        ("SUAutomaticallyUpdate", PlistValue::Bool(false)),
        ("SUAllowsAutomaticUpdates", PlistValue::Bool(false)),
        ("SUEnableSystemProfiling", PlistValue::Bool(false)),
        ("SUVerifyUpdateBeforeExtraction", PlistValue::Bool(true)),
        ("SURequireSignedFeed", PlistValue::Bool(true)),
        ("SUEnableJavaScript", PlistValue::Bool(false)),
    ])
}

/// The updater's state, for the Settings window's Updates tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct UpdaterState {
    /// Whether an update check or an update is in progress.
    pub checking: bool,
    /// When the updater last asked the feed, if it ever did.
    pub last_check: Option<SystemTime>,
    /// Whether the last check failed (no network, a bad feed): the daily
    /// check shows no window for it, only this.
    pub last_failed: bool,
}

/// What the Updates tab shows for the updater's state: `None` (no updater in
/// this app) is `Unavailable`; a running check is `Checking`; otherwise a
/// failed last check is `CheckFailed` and anything else `UpToDate` (an update
/// that was found is Sparkle's window's business). The last check's time is
/// in Unix seconds.
pub fn live_of(state: Option<UpdaterState>) -> crate::settings_pages::UpdatesLive {
    use crate::settings_pages::{UpdatesLive, UpdatesState};
    let Some(state) = state else {
        return UpdatesLive {
            state: UpdatesState::Unavailable,
            last_checked: None,
        };
    };
    let last_checked = state
        .last_check
        .map(|t| match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
            Err(e) => -i64::try_from(e.duration().as_secs()).unwrap_or(i64::MAX),
        });
    let shown = if state.checking {
        UpdatesState::Checking
    } else if state.last_failed {
        UpdatesState::CheckFailed
    } else {
        UpdatesState::UpToDate
    };
    UpdatesLive {
        state: shown,
        last_checked,
    }
}
