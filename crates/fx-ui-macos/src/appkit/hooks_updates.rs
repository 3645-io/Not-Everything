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

use std::sync::Arc;

use fx_engine::Engine;

use super::settings_hooks::{Ctx, Start};
use crate::settings_pages::SettingsAction;

/// Called once at launch, on the main thread. Keep `start.live` (it is
/// `Copy` and usable from any thread) and attach to `start.engine`.
pub(crate) fn start(_start: &Start) {}

/// Called when the app switches to another engine (the full-access engine
/// after a limited launch).
pub(crate) fn engine_changed(_engine: &Arc<Engine>) {}

/// Called on the main thread for each action of this part, after its change
/// was saved: `ctx.settings` holds the new settings.
pub(crate) fn handle(_action: SettingsAction, _ctx: &Ctx<'_>) {}
