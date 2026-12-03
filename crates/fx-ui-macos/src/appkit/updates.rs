//! The updater: Sparkle 2, loaded from the app bundle at run time.
//!
//! Nothing links Sparkle. [`start`] loads `Contents/Frameworks/Sparkle.framework`
//! with `NSBundle` and reaches `SPUStandardUpdaterController` by name. A
//! build without the framework (the tests, CI, `cargo run`, a beta, a bundle
//! made without `--sparkle-framework`) has no updater: [`available`] is false,
//! [`state`] is `None` and every other function does nothing, so callers
//! need no special case beyond leaving their menu item out.
//!
//! Sparkle's standard user driver draws every window (the update alert, the
//! download progress). The daily check is silent: a check that finds
//! nothing or fails shows no window ([`UpdaterState::last_failed`] records
//! the failure, for the Updates tab's status line); only "Check for
//! Updates…" and "Check Now" are user-initiated and say so.
//!
//! The updater lives on the main thread, like all of AppKit: the functions
//! here are called from it, and the change callback ([`set_on_change`]) runs
//! on it.
//!
//! The glue for the Settings window:
//!
//! ```ignore
//! // At launch, with the saved setting (default on):
//! updates::start(mtm, UpdaterConfig { automatic_checks: settings.automatic_update_checks,
//!                                     feed_override: None });
//! // The Updates tab:
//! updates::set_on_change(Box::new(|state| refresh_updates_tab(state)));
//! updates::check_now();                       // Check Now
//! updates::set_automatic_checks(on);          // the switch
//! let state = updates::state();               // None: no updater, hide the tab's controls
//! ```

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSBundle, NSDate, NSError, NSString};

use crate::updates::UpdaterState;

/// Sparkle's error domain, as `SUErrors.h` names it.
const SPARKLE_ERROR_DOMAIN: &str = "SUSparkleErrorDomain";
/// `SUNoUpdateError`: the check worked and found nothing newer.
const NO_UPDATE_ERROR: isize = 1001;
/// `SUInstallationCanceledError`: the user declined to authorize an install.
const CANCELED_ERROR: isize = 4007;

/// How to start the updater.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdaterConfig {
    /// Whether the daily automatic check runs: the Settings switch
    /// (on by default). Sparkle keeps the value across launches.
    pub automatic_checks: bool,
    /// A feed to read instead of the bundle's `SUFeedURL`. Only the
    /// `measure` build's `--update-feed` sets it, so a shipped app can't be
    /// pointed elsewhere.
    pub feed_override: Option<String>,
}

/// What runs when the updater's state changes.
pub type ChangeCallback = Box<dyn Fn(UpdaterState)>;

struct DelegateIvars {
    feed_override: Option<Retained<NSString>>,
    checking: Cell<bool>,
    failed: Cell<bool>,
    on_change: RefCell<Option<ChangeCallback>>,
    /// Reads the updater's last check date for the state snapshot.
    updater: RefCell<Option<Retained<AnyObject>>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; the delegate only
    // implements `SPUUpdaterDelegate`'s optional methods.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FxUpdaterDelegate"]
    #[ivars = DelegateIvars]
    struct UpdaterDelegate;

    unsafe impl NSObjectProtocol for UpdaterDelegate {}

    impl UpdaterDelegate {
        /// The feed `--update-feed` names, in a `measure` build; nil
        /// otherwise, so Sparkle reads `SUFeedURL`.
        #[unsafe(method_id(feedURLStringForUpdater:))]
        fn feed_url_string(&self, _updater: &AnyObject) -> Option<Retained<NSString>> {
            self.ivars().feed_override.clone()
        }

        /// A check is about to start.
        #[unsafe(method(updater:mayPerformUpdateCheck:error:))]
        fn may_perform_update_check(
            &self,
            _updater: &AnyObject,
            _check: isize,
            _error: *mut *mut NSError,
        ) -> bool {
            self.ivars().checking.set(true);
            self.changed();
            true
        }

        #[unsafe(method(updater:didFindValidUpdate:))]
        fn did_find_valid_update(&self, _updater: &AnyObject, _item: &AnyObject) {
            // Sparkle's window takes over: the check itself is done.
            self.ivars().failed.set(false);
            self.ivars().checking.set(false);
            self.changed();
        }

        #[unsafe(method(updaterDidNotFindUpdate:))]
        fn did_not_find_update(&self, _updater: &AnyObject) {
            self.ivars().failed.set(false);
            self.ivars().checking.set(false);
            self.changed();
        }

        #[unsafe(method(updater:didAbortWithError:))]
        fn did_abort_with_error(&self, _updater: &AnyObject, error: &NSError) {
            self.finished(Some(error));
        }

        #[unsafe(method(updater:didFinishUpdateCycleForUpdateCheck:error:))]
        fn did_finish_update_cycle(
            &self,
            _updater: &AnyObject,
            _check: isize,
            error: Option<&NSError>,
        ) {
            self.finished(error);
        }
    }
);

impl UpdaterDelegate {
    fn new(mtm: MainThreadMarker, feed_override: Option<&str>) -> Retained<UpdaterDelegate> {
        let this = UpdaterDelegate::alloc(mtm).set_ivars(DelegateIvars {
            feed_override: feed_override.map(NSString::from_str),
            checking: Cell::new(false),
            failed: Cell::new(false),
            on_change: RefCell::new(None),
            updater: RefCell::new(None),
        });
        // SAFETY: `init` is NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }

    /// An update cycle ended, with `error` when it did not end well. Not
    /// finding an update and declining an install are not failures.
    fn finished(&self, error: Option<&NSError>) {
        let failed = error.is_some_and(|e| {
            let in_sparkle = e.domain().to_string() == SPARKLE_ERROR_DOMAIN;
            !(in_sparkle && matches!(e.code(), NO_UPDATE_ERROR | CANCELED_ERROR))
        });
        if let Some(e) = error.filter(|_| failed) {
            // Quietly: the daily check shows no window.
            eprintln!("update check failed: {}", e.localizedDescription());
        }
        let ivars = self.ivars();
        ivars.failed.set(failed);
        ivars.checking.set(false);
        self.changed();
    }

    /// The state snapshot, from the delegate's flags and the updater.
    fn snapshot(&self) -> UpdaterState {
        let ivars = self.ivars();
        let last_check = ivars.updater.borrow().as_ref().and_then(|u| {
            // SAFETY: `lastUpdateCheckDate` takes no arguments and returns
            // an NSDate or nil.
            let date: Option<Retained<NSDate>> = unsafe { msg_send![&**u, lastUpdateCheckDate] };
            date.map(|d| {
                let seconds = d.timeIntervalSince1970();
                if seconds >= 0.0 {
                    UNIX_EPOCH + Duration::from_secs_f64(seconds)
                } else {
                    UNIX_EPOCH
                }
            })
        });
        UpdaterState {
            checking: ivars.checking.get(),
            last_check,
            last_failed: ivars.failed.get(),
        }
    }

    fn changed(&self) {
        let state = self.snapshot();
        if let Some(callback) = self.ivars().on_change.borrow().as_ref() {
            callback(state);
        }
    }
}

/// The running updater.
struct Updater {
    /// `SPUStandardUpdaterController`: the target of "Check for Updates…".
    controller: Retained<AnyObject>,
    /// `SPUUpdater`.
    updater: Retained<AnyObject>,
    delegate: Retained<UpdaterDelegate>,
}

thread_local! {
    /// The app's updater, set once by [`start`]; AppKit is single-threaded,
    /// so only the main thread ever sees it.
    static UPDATER: RefCell<Option<Rc<Updater>>> = const { RefCell::new(None) };
}

fn current() -> Option<Rc<Updater>> {
    UPDATER.with(|u| u.borrow().clone())
}

/// Loads Sparkle from the bundle and starts the updater. Returns whether an
/// updater is running: false without the framework, without `SUPublicEDKey`
/// in the bundle, without a feed (the bundle's `SUFeedURL` or the override)
/// or when Sparkle refuses to start. Nothing is shown in any of those cases.
/// Call it once, on the main thread, before building the menus.
pub fn start(mtm: MainThreadMarker, config: UpdaterConfig) -> bool {
    if current().is_some() {
        return true;
    }
    match try_start(mtm, &config) {
        Some(updater) => {
            UPDATER.with(|u| *u.borrow_mut() = Some(Rc::new(updater)));
            true
        }
        None => false,
    }
}

fn try_start(mtm: MainThreadMarker, config: &UpdaterConfig) -> Option<Updater> {
    let main = NSBundle::mainBundle();
    // Only a bundle that says where to look and what to trust has an
    // updater; Sparkle would alert about a bundle that doesn't.
    let key = |name: &str| main.objectForInfoDictionaryKey(&NSString::from_str(name));
    key("SUPublicEDKey")?;
    if config.feed_override.is_none() {
        key("SUFeedURL")?;
    }
    let frameworks = main.privateFrameworksPath()?;
    // `Contents/Frameworks/Sparkle.framework` ([`crate::updates::FRAMEWORK_DIR`]).
    let path = NSString::from_str(&format!("{frameworks}/Sparkle.framework"));
    let framework = NSBundle::bundleWithPath(&path)?;
    // SAFETY: loading the framework the bundle ships runs its initializers,
    // as linking it would have; it is signed with the app's team and the
    // hardened runtime's library validation checks that.
    if let Err(e) = unsafe { framework.loadAndReturnError() } {
        eprintln!("the updater did not load: {}", e.localizedDescription());
        return None;
    }
    let Some(class) = AnyClass::get(c"SPUStandardUpdaterController") else {
        eprintln!("the updater did not load: Sparkle has no SPUStandardUpdaterController");
        return None;
    };

    let delegate = UpdaterDelegate::new(mtm, config.feed_override.as_deref());
    let no_driver_delegate: Option<&AnyObject> = None;
    // SAFETY: `-initWithStartingUpdater:updaterDelegate:userDriverDelegate:`
    // takes a BOOL and two optional delegates and returns the controller.
    // Not starting here lets `startUpdater:` below report a failure quietly
    // (the controller would show an alert). The updater keeps the delegate
    // weakly; the `Updater` keeps it alive.
    let controller: Retained<AnyObject> = unsafe {
        msg_send![
            msg_send![class, alloc],
            initWithStartingUpdater: false,
            updaterDelegate: &*delegate,
            userDriverDelegate: no_driver_delegate
        ]
    };
    // SAFETY: `-updater` returns the controller's SPUUpdater.
    let updater: Retained<AnyObject> = unsafe { msg_send![&*controller, updater] };
    *delegate.ivars().updater.borrow_mut() = Some(updater.clone());
    // SAFETY: `-setAutomaticallyChecksForUpdates:` takes a BOOL; set before
    // starting, as Sparkle's documentation asks.
    unsafe {
        let _: () = msg_send![&*updater, setAutomaticallyChecksForUpdates: config.automatic_checks];
    }
    // SAFETY: `-startUpdater:` takes an NSError out-parameter, returns BOOL
    // and must run on the main thread, which `mtm` shows.
    let started: Result<(), Retained<NSError>> = unsafe { msg_send![&*updater, startUpdater: _] };
    if let Err(e) = started {
        eprintln!("the updater did not start: {}", e.localizedDescription());
        return None;
    }
    Some(Updater {
        controller,
        updater,
        delegate,
    })
}

/// Whether the app has an updater.
pub fn available() -> bool {
    current().is_some()
}

/// Checks for an update now, the way "Check for Updates…" does: Sparkle's
/// window shows a progress sheet, an available update or "up to date", and a
/// failure. Does nothing without an updater.
pub fn check_now() {
    let Some(u) = current() else { return };
    // SAFETY: `-checkForUpdates` takes no arguments; called on the main
    // thread, the only thread that reaches `current`.
    unsafe {
        let _: () = msg_send![&*u.updater, checkForUpdates];
    }
}

/// Turns the daily automatic check on or off (Sparkle keeps the choice).
pub fn set_automatic_checks(on: bool) {
    let Some(u) = current() else { return };
    // SAFETY: `-setAutomaticallyChecksForUpdates:` takes a BOOL.
    unsafe {
        let _: () = msg_send![&*u.updater, setAutomaticallyChecksForUpdates: on];
    }
}

/// Whether the daily automatic check is on; `None` without an updater.
pub fn automatic_checks() -> Option<bool> {
    let u = current()?;
    // SAFETY: `-automaticallyChecksForUpdates` takes no arguments and
    // returns BOOL.
    Some(unsafe { msg_send![&*u.updater, automaticallyChecksForUpdates] })
}

/// The updater's state; `None` without an updater.
pub fn state() -> Option<UpdaterState> {
    Some(current()?.delegate.snapshot())
}

/// Has `callback` run, on the main thread, whenever the state changes: a
/// check starts, finds something or ends, with or without an error. Replaces
/// the previous callback. Does nothing without an updater.
pub fn set_on_change(callback: ChangeCallback) {
    if let Some(u) = current() {
        *u.delegate.ivars().on_change.borrow_mut() = Some(callback);
    }
}

/// The object the main menu's "Check for Updates…" item targets, which
/// Sparkle enables and disables itself (greyed while a check runs).
pub(super) fn menu_target() -> Option<Retained<AnyObject>> {
    Some(current()?.controller.clone())
}
