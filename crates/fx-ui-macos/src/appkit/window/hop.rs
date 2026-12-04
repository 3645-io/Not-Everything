//! Calls onto the main thread from any thread: the glue the feature hooks
//! use to publish live state and to set the status bar's busy line.
//!
//! [`on_main`] queues a closure and asks a small main-thread object, made
//! once by [`install`], to run the queue with `performSelectorOnMainThread`
//! (as the window's other background threads wake the main thread). The
//! closure gets the window controller. [`set_status_activity`] keeps a
//! part's busy line for the status bar, one slot per [`StatusPart`], for
//! the window to read ([`status_activity`]), and has the bar redrawn.

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};

use super::classes::WinController;

type Job = Box<dyn FnOnce(&WinController) + Send>;

static QUEUE: Mutex<Vec<Job>> = Mutex::new(Vec::new());
/// The hop object's address; 0 until [`install`] made it. The object lives
/// for the rest of the process.
static HOP: AtomicUsize = AtomicUsize::new(0);
static ACTIVITY: Mutex<Activities> = Mutex::new(Activities::new());

thread_local! {
    static CONTROLLER: RefCell<Option<Weak<WinController>>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; the class has no
    // Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FxSettingsHop"]
    pub(super) struct Hop;

    impl Hop {
        /// Runs what was queued, on the main thread.
        #[unsafe(method(hop:))]
        fn hop(&self, _object: Option<&AnyObject>) {
            let jobs = std::mem::take(&mut *lock(&QUEUE));
            let controller = CONTROLLER.with(|c| c.borrow().as_ref().and_then(Weak::load));
            if let Some(controller) = controller {
                for job in jobs {
                    job(&controller);
                }
            }
        }
    }
);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Makes the hop object for `controller`. Called once, on the main thread,
/// when the resident app starts.
pub(super) fn install(controller: &WinController) {
    let mtm = MainThreadMarker::from(controller);
    CONTROLLER.with(|c| *c.borrow_mut() = Some(Weak::new(controller)));
    let this = Hop::alloc(mtm).set_ivars(());
    // SAFETY: `init` is NSObject's designated initializer.
    let hop: Retained<Hop> = unsafe { msg_send![super(this), init] };
    HOP.store(Retained::into_raw(hop) as usize, Ordering::Release);
}

/// Runs `job` on the main thread with the window controller, soon; callable
/// from any thread. Nothing runs before [`install`]; what was queued then
/// runs after.
pub(crate) fn on_main(job: impl FnOnce(&WinController) + Send + 'static) {
    lock(&QUEUE).push(Box::new(job));
    let address = HOP.load(Ordering::Acquire);
    if address == 0 {
        return;
    }
    // SAFETY: the address is a leaked, never-released `Hop` made by
    // `install`; `performSelectorOnMainThread:withObject:waitUntilDone:` may
    // be sent from any thread and `hop:` takes one object argument.
    unsafe {
        let hop = &*(address as *const AnyObject);
        let _: () = msg_send![
            hop,
            performSelectorOnMainThread: sel!(hop:),
            withObject: std::ptr::null::<AnyObject>(),
            waitUntilDone: false
        ];
    }
}

/// A part of the app that puts a busy line in the status bar. Each part has
/// a slot of its own, so one part's `None` never clears another's line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // The network folders' hook sets `Network`.
pub(crate) enum StatusPart {
    /// Folder rules being applied ("Applying folder rules…"): short-lived,
    /// so it shows over the network's line.
    Rules,
    /// Network folders being rescanned or reconnected.
    Network,
}

/// The parts' busy lines, one slot each.
#[derive(Debug)]
struct Activities {
    rules: Option<String>,
    network: Option<String>,
}

impl Activities {
    const fn new() -> Self {
        Self {
            rules: None,
            network: None,
        }
    }

    fn slot(&mut self, part: StatusPart) -> &mut Option<String> {
        match part {
            StatusPart::Rules => &mut self.rules,
            StatusPart::Network => &mut self.network,
        }
    }

    fn set(&mut self, part: StatusPart, text: Option<String>) {
        *self.slot(part) = text;
    }

    /// `part`'s own line.
    #[cfg(test)]
    fn of(&self, part: StatusPart) -> Option<&str> {
        match part {
            StatusPart::Rules => self.rules.as_deref(),
            StatusPart::Network => self.network.as_deref(),
        }
    }

    /// The line the bar shows: the rules' while both parts are busy (it is
    /// short-lived), else whichever is busy; `None` shows "Up to date".
    fn shown(&self) -> Option<&str> {
        self.rules.as_deref().or(self.network.as_deref())
    }
}

/// Sets `part`'s busy line in the status bar: while `Some`, the bar shows
/// it in place of "Up to date" (the rules' line over the network's while
/// both are set); `None` clears `part`'s line only. Callable from any
/// thread.
pub(crate) fn set_status_activity(part: StatusPart, text: Option<String>) {
    lock(&ACTIVITY).set(part, text);
    on_main(|c| c.update_status());
}

/// The status bar's busy line, if any part has one.
pub(super) fn status_activity() -> Option<String> {
    lock(&ACTIVITY).shown().map(str::to_owned)
}

/// `part`'s own busy line, for tests.
#[cfg(test)]
pub(crate) fn status_activity_of(part: StatusPart) -> Option<String> {
    lock(&ACTIVITY).of(part).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETWORK: &str = "Rescanning Media\u{2026}";
    const RULES: &str = "Applying folder rules\u{2026}";

    #[test]
    fn each_part_has_its_own_slot_and_rules_shows_first() {
        let mut a = Activities::new();
        assert_eq!(a.shown(), None, "Up to date");

        a.set(StatusPart::Network, Some(NETWORK.to_owned()));
        assert_eq!(a.shown(), Some(NETWORK));

        // Both busy: the rules' line, which is short-lived.
        a.set(StatusPart::Rules, Some(RULES.to_owned()));
        assert_eq!(a.shown(), Some(RULES));

        // The rules done: the network line is back, not "Up to date".
        a.set(StatusPart::Rules, None);
        assert_eq!(a.shown(), Some(NETWORK));

        // One part's None never clears the other's line.
        a.set(StatusPart::Rules, Some(RULES.to_owned()));
        a.set(StatusPart::Network, None);
        assert_eq!(a.shown(), Some(RULES));
        assert_eq!(a.of(StatusPart::Network), None);
        assert_eq!(a.of(StatusPart::Rules), Some(RULES));

        a.set(StatusPart::Rules, None);
        assert_eq!(a.shown(), None, "Up to date");
    }
}
