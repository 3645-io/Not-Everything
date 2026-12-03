//! Calls onto the main thread from any thread: the glue the feature hooks
//! use to publish live state and to set the status bar's busy line.
//!
//! [`on_main`] queues a closure and asks a small main-thread object, made
//! once by [`install`], to run the queue with `performSelectorOnMainThread`
//! (as the window's other background threads wake the main thread). The
//! closure gets the window controller. [`set_status_activity`] keeps the
//! status bar's busy line for the window to read
//! ([`status_activity`]) and has the bar redrawn.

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
static ACTIVITY: Mutex<Option<String>> = Mutex::new(None);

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

/// Sets the status bar's busy line: while `Some`, it shows that text in
/// place of "Up to date"; `None` brings "Up to date" back. Callable from
/// any thread.
#[allow(dead_code)] // The features' hooks call it.
pub(crate) fn set_status_activity(text: Option<String>) {
    *lock(&ACTIVITY) = text;
    on_main(|c| c.update_status());
}

/// The status bar's busy line, if any.
pub(super) fn status_activity() -> Option<String> {
    lock(&ACTIVITY).clone()
}
