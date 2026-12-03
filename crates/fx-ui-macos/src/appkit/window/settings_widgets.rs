//! The 0.7 Settings tabs' own views, beside the controls of
//! `settings_controls.rs`:
//!
//! - [`FieldControl`]: a single-line text field (the pattern Add field and
//!   the rescan time field) drawn over a pressed well that takes the
//!   design's green rim while it has the focus.
//! - [`DropPage`]: a tab's page, which takes folders dragged in from Finder
//!   onto the list zones the window sets.
//! - [`SettingsRoot`]: the window's content view, which takes the keyboard
//!   shortcuts between tabs (Command-1 to Command-5, and the arrow keys
//!   while a tab has the focus).
//! - [`Spinner`]: the design's spinner as a ring image the window turns
//!   with one timer while any spinner shows (and not at all when the user
//!   asked for reduced motion).
//! - [`progress_fill`]: the progress bar's gradient pill.
//!
//! Work in progress: the window doesn't use these yet.

#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::{Retained, Weak};
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAccessibility, NSControl, NSDragOperation, NSDraggingInfo, NSEvent, NSEventModifierFlags,
    NSFocusRingType, NSImage, NSPasteboardTypeFileURL, NSResponder, NSTextField, NSView,
};
use objc2_foundation::{NSArray, NSObject, NSPoint, NSRect, NSSize, NSString, NSURL};

use super::settings_controls::{FlippedView, Look, SettingsTarget, SurfaceView};
use super::surfaces::image_from_pixmaps;
use crate::settings_view::layout::Frame;
use crate::surface::{render_progress_fill, render_spinner};
use crate::theme::Rgb;

// ------------------------------------------------------------------ field

/// Instance variables of [`FieldControl`].
#[derive(Default)]
pub(super) struct FieldIvars {
    /// The pressed well behind the field.
    well: RefCell<Option<Retained<SurfaceView>>>,
    /// The well's look at rest and with the focus.
    looks: RefCell<[Look; 2]>,
    focused: Cell<bool>,
}

define_class!(
    // SAFETY: NSTextField may be subclassed; the override calls super.
    #[unsafe(super(NSTextField, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FxSettingsField"]
    #[ivars = FieldIvars]
    pub(super) struct FieldControl;

    impl FieldControl {
        /// The field took the focus: its well takes the green rim.
        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            // SAFETY: `becomeFirstResponder` takes nothing and returns BOOL.
            let ok: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if ok {
                self.set_focused(true);
            }
            ok
        }
    }
);

impl FieldControl {
    /// A field with VoiceOver label `label` and tag `tag`, drawn over
    /// `well`.
    pub(super) fn new(
        mtm: MainThreadMarker,
        tag: isize,
        label: &str,
        well: Retained<SurfaceView>,
    ) -> Retained<FieldControl> {
        let ivars = FieldIvars::default();
        *ivars.well.borrow_mut() = Some(well);
        let this = FieldControl::alloc(mtm).set_ivars(ivars);
        // SAFETY: `initWithFrame:` is NSView's designated initializer.
        let field: Retained<FieldControl> =
            unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setUsesSingleLineMode(true);
        field.setTag(tag);
        if let Some(cell) = field.cell() {
            cell.setScrollable(true);
            cell.setWraps(false);
        }
        field.setAccessibilityLabel(Some(&NSString::from_str(label)));
        field
    }

    /// The well's look at rest and with the focus.
    pub(super) fn set_looks(&self, rest: Look, focused: Look) {
        *self.ivars().looks.borrow_mut() = [rest, focused];
        self.show_well();
    }

    /// Whether the field has the focus.
    pub(super) fn is_focused(&self) -> bool {
        self.ivars().focused.get()
    }

    /// The focus came or went.
    pub(super) fn set_focused(&self, focused: bool) {
        self.ivars().focused.set(focused);
        self.show_well();
    }

    fn show_well(&self) {
        let look = {
            let looks = self.ivars().looks.borrow();
            looks[usize::from(self.ivars().focused.get())].clone()
        };
        if let Some(well) = &*self.ivars().well.borrow() {
            well.set_look(look);
        }
    }

    /// The field's text.
    pub(super) fn text(&self) -> String {
        self.stringValue().to_string()
    }

    /// Shows `text`, unless the field is being edited or already shows it.
    pub(super) fn show_text(&self, text: &str) {
        if self.ivars().focused.get() || self.stringValue().to_string() == text {
            return;
        }
        self.setStringValue(&NSString::from_str(text));
    }
}

// ------------------------------------------------------------------- page

/// Instance variables of [`DropPage`].
#[derive(Default)]
pub(super) struct DropIvars {
    /// Where a folder dropped counts for a list: the zone (in the page's
    /// flipped space) and the list's number.
    zones: RefCell<Vec<(Frame, isize)>>,
    target: RefCell<Weak<SettingsTarget>>,
}

define_class!(
    // SAFETY: NSView may be subclassed; the overrides keep their contracts.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FxSettingsPage"]
    #[ivars = DropIvars]
    pub(super) struct DropPage;

    impl DropPage {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.operation(info)
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.operation(info)
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let list = self.zone_at(info);
            let folders = folders_in(info);
            let target = self.ivars().target.borrow().load();
            match (list, target) {
                (Some(list), Some(target)) if !folders.is_empty() => {
                    target.with_controller(|c| c.settings_dropped(list, folders));
                    true
                }
                _ => false,
            }
        }
    }
);

impl DropPage {
    /// An empty page that sends drops to `target`.
    pub(super) fn new(mtm: MainThreadMarker, target: &SettingsTarget) -> Retained<DropPage> {
        let ivars = DropIvars::default();
        *ivars.target.borrow_mut() = Weak::new(target);
        let this = DropPage::alloc(mtm).set_ivars(ivars);
        // SAFETY: `initWithFrame:` is NSView's designated initializer.
        let view: Retained<DropPage> =
            unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        view.setWantsLayer(true);
        // SAFETY: the type is an immutable framework constant.
        let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
        view.registerForDraggedTypes(&types);
        view
    }

    /// Sets where a drop counts, for lists numbered as in
    /// `settings_controls::tags::ROW`.
    pub(super) fn set_zones(&self, zones: Vec<(Frame, isize)>) {
        *self.ivars().zones.borrow_mut() = zones;
    }

    fn zone_at(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<isize> {
        let at: NSPoint = self.convertPoint_fromView(info.draggingLocation(), None);
        self.ivars()
            .zones
            .borrow()
            .iter()
            .find(|(f, _)| at.x >= f.x && at.x <= f.right() && at.y >= f.y && at.y <= f.bottom())
            .map(|(_, list)| *list)
    }

    fn operation(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
        if self.zone_at(info).is_some() && !folders_in(info).is_empty() {
            NSDragOperation::Copy
        } else {
            NSDragOperation::None
        }
    }
}

/// The folders on the dragging pasteboard: file URLs that name a directory.
fn folders_in(info: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<std::path::PathBuf> {
    let pasteboard = info.draggingPasteboard();
    let Some(items) = pasteboard.pasteboardItems() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            // SAFETY: the type is an immutable framework constant.
            let text = item.stringForType(unsafe { NSPasteboardTypeFileURL })?;
            let url = NSURL::URLWithString(&text)?;
            let path = std::path::PathBuf::from(url.path()?.to_string());
            path.is_dir().then_some(path)
        })
        .collect()
}

// ------------------------------------------------------------------- root

/// Instance variables of [`SettingsRoot`].
#[derive(Default)]
pub(super) struct RootIvars {
    target: RefCell<Weak<SettingsTarget>>,
}

define_class!(
    // SAFETY: NSView may be subclassed; the overrides keep their contracts.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FxSettingsRoot"]
    #[ivars = RootIvars]
    pub(super) struct SettingsRoot;

    impl SettingsRoot {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// Command-1 to Command-5 choose a tab; Left and Right move
        /// between tabs while one has the focus.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            if self.tab_key(event) {
                true
            } else {
                // SAFETY: `performKeyEquivalent:` takes one NSEvent and
                // returns BOOL.
                unsafe { msg_send![super(self), performKeyEquivalent: event] }
            }
        }
    }
);

impl SettingsRoot {
    /// An empty, layer-backed content view that sends tab keys to `target`.
    pub(super) fn new(mtm: MainThreadMarker, target: &SettingsTarget) -> Retained<SettingsRoot> {
        let ivars = RootIvars::default();
        *ivars.target.borrow_mut() = Weak::new(target);
        let this = SettingsRoot::alloc(mtm).set_ivars(ivars);
        // SAFETY: `initWithFrame:` is NSView's designated initializer.
        let view: Retained<SettingsRoot> =
            unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        view.setWantsLayer(true);
        view
    }

    fn tab_key(&self, event: &NSEvent) -> bool {
        let Some(target) = self.ivars().target.borrow().load() else {
            return false;
        };
        let flags = event.modifierFlags() & NSEventModifierFlags::DeviceIndependentFlagsMask;
        let mut handled = false;
        if flags == NSEventModifierFlags::Command {
            let text = event
                .charactersIgnoringModifiers()
                .map(|s| s.to_string())
                .unwrap_or_default();
            if let Some(digit) = text.chars().next() {
                target.with_controller(|c| handled = c.settings_tab_digit(digit));
            }
        } else if flags.is_empty() {
            // kVK_LeftArrow and kVK_RightArrow.
            let left = match event.keyCode() {
                123 => Some(true),
                124 => Some(false),
                _ => None,
            };
            if let Some(left) = left {
                target.with_controller(|c| handled = c.settings_tab_arrow(left));
            }
        }
        handled
    }
}

// ---------------------------------------------------------------- spinner

/// The steps of a turn: one picture each, 15 degrees apart.
pub(super) const SPINNER_STEPS: usize = 24;

/// The time between steps: a turn takes 0.9 seconds (`.ne-spin`).
pub(super) const SPINNER_INTERVAL: f64 = 0.9 / SPINNER_STEPS as f64;

/// The pictures of a spinner's turn for a ring and an arc colour.
type Pictures = (Rgb, Rgb, Vec<Retained<NSImage>>);

/// A spinner: a view and its pictures for the current colours.
pub(super) struct Spinner {
    /// The view; hidden while nothing spins.
    pub view: Retained<SurfaceView>,
    pictures: RefCell<Option<Pictures>>,
}

impl Spinner {
    /// A hidden spinner.
    pub(super) fn new(mtm: MainThreadMarker) -> Rc<Spinner> {
        let view = SurfaceView::new(mtm);
        view.setHidden(true);
        Rc::new(Spinner {
            view,
            pictures: RefCell::new(None),
        })
    }

    /// Shows the spinner at `frame` (in its parent's flipped space) in
    /// `ring` and `arc` colours, at step `step`; `None` hides it.
    pub(super) fn set(
        &self,
        frame: Option<Frame>,
        ring: Rgb,
        arc: Rgb,
        scales: &[f64],
        step: usize,
    ) {
        let Some(frame) = frame else {
            self.view.setHidden(true);
            return;
        };
        self.view.setHidden(false);
        let mut pictures = self.pictures.borrow_mut();
        let stale = pictures
            .as_ref()
            .is_none_or(|(r, a, _)| *r != ring || *a != arc);
        if stale {
            let (size, width) = crate::theme::metrics::SPINNER;
            let images = (0..SPINNER_STEPS)
                .map(|n| {
                    let angle = 360.0 * n as f64 / SPINNER_STEPS as f64;
                    let maps: Vec<_> = scales
                        .iter()
                        .map(|&s| render_spinner(size, width, ring, arc, angle, s))
                        .collect();
                    image_from_pixmaps(NSSize::new(size, size), &maps)
                })
                .collect();
            *pictures = Some((ring, arc, images));
        }
        if let Some((_, _, images)) = &*pictures {
            self.view
                .set(frame, Look::Picture(images[step % SPINNER_STEPS].clone()));
        }
    }

    /// Whether the spinner shows.
    pub(super) fn is_shown(&self) -> bool {
        !self.view.isHidden()
    }
}

/// The progress bar's filled part, `width` × `height` points, as a look.
pub(super) fn progress_fill(width: f64, height: f64, scales: &[f64]) -> Look {
    let maps: Vec<_> = scales
        .iter()
        .map(|&s| render_progress_fill(width, height, s))
        .collect();
    Look::Picture(image_from_pixmaps(NSSize::new(width, height), &maps))
}

/// A plain flipped container for a tab's views.
pub(super) fn container(mtm: MainThreadMarker) -> Retained<FlippedView> {
    FlippedView::new(mtm)
}
