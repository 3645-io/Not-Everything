//! Where the Settings tabs' requests meet the features behind them.
//!
//! Every [`SettingsAction`] the tabs send (after the change was saved to the
//! settings file) goes through [`dispatch`], on the main thread, to the hook
//! of the feature that does the work ([`hook_of`]):
//!
//! | part | file | actions |
//! | --- | --- | --- |
//! | rules | `hooks_rules.rs` | leave out / search again / add back folders, patterns, profiles |
//! | network | `hooks_network.rs` | add / remove network folder, schedule, rescan now / all |
//! | updates | `hooks_updates.rs` | automatic checks, check now |
//!
//! Each feature branch fills in its own hook file and touches no other, so
//! the branches don't overlap. A hook has:
//!
//! - `start(&Start)`, called once at launch with the engine the app opened
//!   (`None` in a synthetic measurement run) and a [`LivePublisher`];
//! - `engine_changed(&Arc<Engine>)`, called when the app switches to
//!   the full-access engine after a limited launch (so a hook that attached
//!   to the first engine can attach to the new one);
//! - `handle(SettingsAction, &Ctx)`, called on the main thread for each of
//!   its actions, with the settings as saved and the publisher.
//!
//! A hook publishes only its own part of what the tabs show
//! ([`LivePublisher::rules`], [`LivePublisher::network`],
//! [`LivePublisher::updates`]), from any thread; and may set its own slot
//! of the status bar's busy line with
//! `window::set_status_activity(StatusPart::…, text)`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fx_engine::Engine;

use super::window;
use super::{hooks_network, hooks_rules, hooks_updates};
use crate::network_folder::NetworkKey;
use crate::settings::Settings;
use crate::settings_pages::{
    Applying, HookPart, NetworkLive, SettingsAction, SettingsLive, UpdatesLive, hook_of,
};

/// What the tabs show of the app's live state, one part per feature.
static LIVE: Mutex<Option<SettingsLive>> = Mutex::new(None);

fn with_live<T>(f: impl FnOnce(&mut SettingsLive) -> T) -> T {
    let mut guard = LIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(guard.get_or_insert_with(SettingsLive::default))
}

/// The live state as last published, for the Settings window to draw.
pub(crate) fn live_snapshot() -> SettingsLive {
    with_live(|l| l.clone())
}

/// Replaces the live state wholesale (a `--settings-demo` run).
#[cfg(feature = "measure")]
pub(crate) fn set_live_for_demo(live: SettingsLive) {
    with_live(|l| *l = live);
}

/// How a hook publishes its part of the live state. Copy it freely; every
/// method may be called from any thread and redraws the Settings window on
/// the main thread.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LivePublisher;

impl LivePublisher {
    /// The Exclude tab's status line ("Leaving 12,408 items out of
    /// search…") while `Some`.
    #[allow(dead_code)] // The rules hook calls it.
    pub(crate) fn rules(&self, applying: Option<Applying>) {
        with_live(|l| l.applying = applying);
        refresh();
    }

    /// Every network folder's state; a folder not in the map shows as not
    /// connected.
    #[allow(dead_code)] // The network hook calls it.
    pub(crate) fn network(&self, folders: HashMap<NetworkKey, NetworkLive>) {
        with_live(|l| l.network = folders);
        refresh();
    }

    /// The Updates tab's state.
    #[allow(dead_code)] // The updates hook calls it.
    pub(crate) fn updates(&self, updates: UpdatesLive) {
        with_live(|l| l.updates = updates);
        refresh();
    }
}

fn refresh() {
    window::on_main(|c| c.refresh_settings());
}

/// What a hook gets at launch.
#[allow(dead_code)] // The features' hooks read the fields.
pub(crate) struct Start {
    /// The engine the app opened over the root; `None` for a synthetic
    /// measurement run.
    pub engine: Option<Arc<Engine>>,
    /// Publishes the hook's part of the live state.
    pub live: LivePublisher,
    /// The engine is the limited one (no Full Disk Access): it leaves the
    /// protected folders and `/Volumes` out. The full-access engine comes
    /// through `engine_changed` once access is granted.
    pub limited: bool,
}

/// What a hook gets with each action.
#[allow(dead_code)] // The features' hooks read the fields.
pub(crate) struct Ctx<'a> {
    /// The settings, with the change already saved.
    pub settings: &'a Settings,
    /// Publishes the hook's part of the live state.
    pub live: LivePublisher,
}

/// Starts every hook, once, at launch; `limited` when the engine is the
/// limited one.
pub(crate) fn start(engine: Option<Arc<Engine>>, limited: bool) {
    let start = Start {
        engine,
        live: LivePublisher,
        limited,
    };
    hooks_rules::start(&start);
    hooks_network::start(&start);
    hooks_updates::start(&start);
}

/// Tells every hook the app switched to another engine.
pub(crate) fn engine_changed(engine: &Arc<Engine>) {
    hooks_rules::engine_changed(engine);
    hooks_network::engine_changed(engine);
    hooks_updates::engine_changed(engine);
}

/// Sends `action` to the hook that does its work, on the main thread.
pub(crate) fn dispatch(action: SettingsAction, ctx: &Ctx<'_>) {
    match hook_of(&action) {
        HookPart::Rules => hooks_rules::handle(action, ctx),
        HookPart::Network => hooks_network::handle(action, ctx),
        HookPart::Updates => hooks_updates::handle(action, ctx),
    }
}
