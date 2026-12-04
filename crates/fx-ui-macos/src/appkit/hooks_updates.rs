//! The hook of run 2.6, updates: the automatic-check switch and Check Now.
//!
//! This is the one file that feature fills in. The Settings tabs have saved
//! the change to the settings file already; the stub does nothing more.
//! [`handle`] gets `SetAutomaticUpdateChecks` and `CheckForUpdatesNow`
//! (see [`crate::settings_pages::SettingsAction`]) on the main thread;
//! [`start`] runs once at launch with the engine and the publisher of this
//! part's live state; [`engine_changed`] runs if the app switches engines.
//!
//! ```text
//! pub(crate) fn handle(action: SettingsAction, ctx: &Ctx<'_>) {
//!     // SetAutomaticUpdateChecks(on): updater.set_automatic_checks(on);
//!     // CheckForUpdatesNow: updater.check_now();
//!     ctx.live.updates(UpdatesLive { state: UpdatesState::Checking, last_checked });
//!     // ...from the updater's callbacks, on any thread:
//!     live.updates(UpdatesLive { state: UpdatesState::UpToDate, last_checked });
//! }
//! ```

use std::sync::{Arc, OnceLock};

use fx_engine::Engine;

use super::settings_hooks::{Ctx, LivePublisher, Start};
use super::updates;
use crate::settings_pages::{SettingsAction, UpdatesLive, UpdatesState};
use crate::updates::live_of;

/// The publisher `start` was given (it is `Copy`, and usable from any
/// thread, so the updater's callback can hold it).
static LIVE: OnceLock<LivePublisher> = OnceLock::new();

/// Called once at launch, on the main thread, before the updater exists
/// (the updater starts with the saved switch, in `app.rs`, which then calls
/// [`updater_started`]). Keeps the publisher.
pub(crate) fn start(start: &Start) {
    let _ = LIVE.set(start.live);
}

/// The updater was started, or there isn't one: publish its state and have
/// every change of it published, on the main thread.
pub(crate) fn updater_started() {
    let Some(live) = LIVE.get().copied() else {
        return;
    };
    live.updates(live_of(updates::state()));
    if updates::available() {
        updates::set_on_change(Box::new(move |state| live.updates(live_of(Some(state)))));
    }
}

/// Called when the app switches to another engine (the full-access engine
/// after a limited launch): the updater doesn't use the engine.
pub(crate) fn engine_changed(_engine: &Arc<Engine>) {}

/// Called on the main thread for each action of this part, after its change
/// was saved: `ctx.settings` holds the new settings.
pub(crate) fn handle(action: SettingsAction, ctx: &Ctx<'_>) {
    match action {
        SettingsAction::SetAutomaticUpdateChecks(on) => updates::set_automatic_checks(on),
        SettingsAction::CheckForUpdatesNow => {
            if !updates::available() {
                return;
            }
            // Checking at once; the updater's callbacks take over.
            let last_checked = live_of(updates::state()).last_checked;
            ctx.live.updates(UpdatesLive {
                state: UpdatesState::Checking,
                last_checked,
            });
            updates::check_now();
        }
        _ => {}
    }
}
