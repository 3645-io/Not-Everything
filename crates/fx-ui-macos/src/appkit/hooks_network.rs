//! The hook of run 6.1, network folders: network folders, their schedules and rescans.
//!
//! This is the one file that feature fills in. The Settings tabs have saved
//! the change to the settings file already; the stub does nothing more.
//! [`handle`] gets `AddNetworkFolder`, `RemoveNetworkFolder`, `SetSchedule`, `RescanNow` and `RescanAll`
//! (see [`crate::settings_pages::SettingsAction`]) on the main thread;
//! [`start`] runs once at launch with the engine and the publisher of this
//! part's live state; [`engine_changed`] runs if the app switches engines.
//!
//! ```text
//! pub(crate) fn handle(action: SettingsAction, ctx: &Ctx<'_>) {
//!     // AddNetworkFolder(f): tell the engine to walk f; SetSchedule(key, s): re-arm its timer;
//!     // RescanNow(key) / RescanAll: start the walks on the network scan thread.
//!     let mut map = HashMap::new();
//!     map.insert(key, NetworkLive { state: NetworkState::Connected, items, last_scan });
//!     ctx.live.network(map);          // every folder's state at once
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
