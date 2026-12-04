//! The Settings window: the canvas's Settings board in Light and Dark,
//! drawn with the 3645 surfaces.
//!
//! A top bar with only the title, under the traffic lights, over a
//! scrolling sheet of raised cards (General, Search, Appearance, App Icon,
//! Full Disk Access) and a footnote with the version. What each row says is
//! [`crate::settings_view`]; where everything goes is
//! [`crate::settings_view::layout`]; the views and controls are in
//! `settings_controls.rs`. The window is 640 points wide, as tall as its
//! contents up to the screen's height (then the sheet scrolls), and can be
//! made shorter.
//!
//! The General card's key caps record a new summon hotkey (the shortcut
//! recorder board): a click, or Space or Return with the focus on them,
//! starts recording ([`crate::shortcut_recorder`]); the shortcut typed is
//! registered in place of the old one ([`crate::hotkey_slot`]), saved, and
//! shown on the menu-bar menu, or refused with the reason in the row's
//! caption while the old one keeps working. "Use Default" puts the app's
//! default back.
//!
//! Every change applies and is saved at once; there is no OK button. The
//! window is built the first time it is shown and only hidden when closed;
//! closing it releases the six icon images it decoded (only the current
//! theme's). It follows the app's effective appearance, observed with
//! key-value observing, which also sets the Dock icon
//! (`NSApp.applicationIconImage`, [`dock_tile`]: the chosen design and, in
//! a release candidate or beta, its corner ribbon, drawn by `ribbon.rs`).
//! While it shows, it follows the login item and Full Disk Access too:
//! the menu-bar menu's Launch at Login item and the Settings switch change
//! the same login item, and each shows the other's change.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;

use fx_channel::Channel;
use fx_fs::AccessState;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityRadioGroupRole, NSAppearance, NSAppearanceNameAqua,
    NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType, NSBeep, NSImage, NSMenu,
    NSMenuItem, NSScreen, NSScrollView, NSTextAlignment, NSTitlebarSeparatorStyle, NSView,
    NSWindow, NSWindowButton, NSWindowCollectionBehavior, NSWindowStyleMask,
    NSWindowTitleVisibility,
};
use objc2_foundation::{
    NSArray, NSData, NSEdgeInsets, NSKeyValueObservingOptions,
    NSObjectNSKeyValueObserverRegistration, NSPoint, NSRect, NSSize, NSString, ns_string,
};

use super::classes::WinController;
use super::paint;
use super::resident::activate;
use super::ribbon::with_ribbon;
use super::settings_controls::{
    ChoiceControl, ChoiceLooks, FlippedView, Look, PushControl, PushLooks, SettingsTarget,
    SheetView, ShortcutControl, ShortcutLooks, SurfaceView, SwitchControl, SwitchLooks, TextView,
    keep_unclipped, ns_color, ns_rect, tags,
};
use super::settings_tabs::{ExcludeUi, Kit, Local, NetworkUi, PageInput, UpdatesUi};
use super::settings_widgets::{DropPage, SettingsRoot};
use super::surfaces::SurfaceCache;
use crate::APP_NAME;
use crate::app_icon::{AppIcon, DockIcon};
use crate::appearance::AppearanceMode;
use crate::appkit::login_item::{self, LoginItemStatus};
use crate::build_info::BuildInfo;
use crate::dock_ribbon::{DockTile, dock_tile};
use crate::file_glyph::Glyph;
use crate::hotkey::{HotkeySpec, Modifiers, Refusal};
use crate::hotkey_slot::{Applied, apply};
use crate::network_folder::{DEFAULT_TIME, NetworkFolder, Schedule, ScheduleChoice, TimeOfDay};
use crate::settings::Settings;
use crate::settings_pages::{SettingsAction, SettingsLive, SettingsTab};
use crate::settings_view::layout::{self, Frame, Sheet, TabbedBar};
use crate::settings_view::{
    APPEARANCE_NOTE, HOTKEY_LABEL, HOTKEY_RECORDING_HINT, HotkeyRow, ICON_LABEL, LOGIN_LABEL,
    LoginState, SECTIONS, TITLE, YOUR_FILES_FIRST_LABEL, access_row, appearance_segments, footnote,
    hotkey_reset_title, hotkey_row, icon_note, icon_tiles, login_row, your_files_first_row,
};
use crate::shortcut_recorder::{Input, Output};
use crate::surface::Surface;
use crate::theme::{RADIUS_MD, RADIUS_SM, Rgba, Theme, Token, metrics, styles};

/// The window's width: the sheet's widest.
const WIDTH: f64 = metrics::SETTINGS_WIDTH;
/// The shortest the user can make the sheet's visible part.
const MIN_SHEET: f64 = 240.0;
/// Where the traffic lights' middle is when the window can't say: the
/// board's (10 + 24 / 2).
const BOARD_LIGHTS_CENTER: f64 = 22.0;
/// The Dock icon image size: the Dock's largest tile.
const DOCK_IMAGE: f64 = 128.0;

#[cfg(feature = "measure")]
thread_local! {
    /// The home folder a `--settings-demo` run abbreviates, in place of the
    /// real one.
    static DEMO_HOME: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
    /// The Full Disk Access a `--settings-demo` run shows, in place of the
    /// real one.
    static DEMO_ACCESS: Cell<Option<AccessState>> = const { Cell::new(None) };
}

/// The home folder the lists abbreviate as "~".
fn home_folder() -> Option<std::path::PathBuf> {
    #[cfg(feature = "measure")]
    if let Some(home) = DEMO_HOME.with(|h| h.borrow().clone()) {
        return Some(home);
    }
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(std::path::PathBuf::from)
}

/// The Full Disk Access the window shows: `real`, or a demo's.
fn shown_access(real: AccessState) -> AccessState {
    #[cfg(feature = "measure")]
    if let Some(access) = DEMO_ACCESS.with(Cell::get) {
        return access;
    }
    real
}

/// Now, in Unix seconds.
fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// The key path the window controller observes on `NSApp`.
fn appearance_key() -> &'static NSString {
    ns_string!("effectiveAppearance")
}

/// What the window shows: the settings and the states it follows.
struct ViewState {
    settings: Settings,
    /// The modifiers held while the caps record; `None` at rest.
    recording: Option<Modifiers>,
    /// Why the summon hotkey isn't the one last picked, or isn't working.
    hotkey_error: Option<Refusal>,
    login: LoginState,
    login_error: Option<String>,
    access: AccessState,
    theme: Theme,
    /// What the app reports to the Exclude, Network and Updates tabs.
    live: SettingsLive,
    /// Now, in Unix seconds, for "today at 04:00".
    now: i64,
    /// The home folder, shown as "~" in the lists.
    home: Option<std::path::PathBuf>,
}

/// A row's name and caption.
struct RowText {
    label: Retained<TextView>,
    caption: Retained<TextView>,
}

impl RowText {
    fn new(mtm: MainThreadMarker, sheet: &NSView) -> RowText {
        let row = RowText {
            label: TextView::new(mtm, true),
            caption: TextView::new(mtm, true),
        };
        sheet.addSubview(&row.label);
        sheet.addSubview(&row.caption);
        row
    }

    /// Shows the name and caption (an error in `danger-ink`).
    fn set(&self, theme: Theme, label: &str, caption: &str, error: bool) {
        let left = NSTextAlignment::Left;
        self.label.set(
            label,
            &styles::SETTING_LABEL,
            theme.color(Token::InkStrong),
            left,
        );
        let tone = if error {
            Token::DangerInk
        } else {
            Token::Muted
        };
        self.caption
            .set(caption, &styles::SETTING_CAPTION, theme.color(tone), left);
    }

    /// The caption's height beside a control `control_width` wide.
    fn caption_height(&self, content_width: f64, control_width: f64) -> f64 {
        self.caption
            .height(layout::row_text_width(content_width, control_width))
    }

    /// Places the name at `text`'s top (indented by `indent`) and the
    /// caption under it.
    fn place(&self, text: Frame, caption_height: f64, indent: f64) {
        let line = styles::SETTING_LABEL.line_height;
        self.label.place(Frame::new(
            text.x + indent,
            text.y,
            text.width - indent,
            line,
        ));
        self.caption.place(Frame::new(
            text.x,
            text.y + line + layout::CAPTION_GAP,
            text.width,
            caption_height,
        ));
    }
}

/// An icon pick and the views inside it.
struct Pick {
    icon: AppIcon,
    button: Retained<ChoiceControl>,
    image: Retained<SurfaceView>,
    name: Retained<TextView>,
    tag: Option<(Retained<SurfaceView>, Retained<TextView>, &'static str)>,
}

/// The six icons of one theme, in [`AppIcon::ALL`]'s order (`None` for
/// one that would not decode).
type Icons = (Theme, Vec<Option<Retained<NSImage>>>);

/// A tab of the tab bar: its button, icon and label.
struct TabUi {
    tab: SettingsTab,
    button: Retained<ChoiceControl>,
    icon: Retained<objc2_app_kit::NSImageView>,
    label: Retained<TextView>,
}

/// A key cap: its surface and label.
struct Cap {
    surface: Retained<SurfaceView>,
    label: Retained<TextView>,
}

/// The Settings window's views.
#[derive(Clone)]
pub(crate) struct SettingsUi(Rc<Ui>);

struct Ui {
    mtm: MainThreadMarker,
    window: Retained<NSWindow>,
    target: Retained<SettingsTarget>,
    cache: SurfaceCache,
    root: Retained<SettingsRoot>,
    tab_group: Retained<FlippedView>,
    tabs: Vec<TabUi>,
    theme_cell: Rc<Cell<Theme>>,
    general_page: Retained<FlippedView>,
    appearance_page: Retained<FlippedView>,
    exclude_page: Retained<DropPage>,
    network_page: Retained<FlippedView>,
    updates_page: Retained<FlippedView>,
    exclude: ExcludeUi,
    network: NetworkUi,
    updates: UpdatesUi,
    local: RefCell<Local>,
    tab: Cell<SettingsTab>,
    step: Cell<usize>,
    timer: RefCell<Option<Retained<objc2_foundation::NSTimer>>>,
    popover: RefCell<Option<Retained<objc2_app_kit::NSPopover>>>,
    /// Whether the user closed the window (it is hidden, not just behind).
    closed: Cell<bool>,
    top_bar: Retained<SurfaceView>,
    title: Retained<TextView>,
    scroll: Retained<NSScrollView>,
    sheet: Retained<SheetView>,
    cards: Vec<Retained<SurfaceView>>,
    card_titles: Vec<Retained<TextView>>,
    hotkey: RowText,
    /// The summon hotkey's caps, which record a new one; the caps and the
    /// hint are its subviews.
    recorder: Retained<ShortcutControl>,
    caps: RefCell<Vec<Cap>>,
    hint: Retained<TextView>,
    reset: Retained<PushControl>,
    reset_label: Retained<TextView>,
    login: RowText,
    login_divider: Retained<SurfaceView>,
    login_switch: Retained<SwitchControl>,
    files: RowText,
    files_switch: Retained<SwitchControl>,
    segments_surface: Retained<SurfaceView>,
    segments_group: Retained<FlippedView>,
    segments: Vec<(AppearanceMode, Retained<ChoiceControl>, Retained<TextView>)>,
    appearance_note: Retained<TextView>,
    icons_group: Retained<FlippedView>,
    picks: Vec<Pick>,
    icon_note: Retained<TextView>,
    access_dot: Retained<SurfaceView>,
    access: RowText,
    access_button: Retained<PushControl>,
    access_button_label: Retained<TextView>,
    /// The six icons of one theme, decoded while the window shows.
    icons: RefCell<Option<Icons>>,
    bar: Cell<TabbedBar>,
    sheet_height: Cell<f64>,
    /// The tallest the window was last allowed to be.
    max_height: Cell<f64>,
}

impl SettingsUi {
    /// Builds the (hidden) window for `controller`.
    fn new(mtm: MainThreadMarker, controller: &WinController) -> SettingsUi {
        let target = SettingsTarget::new(mtm, controller);
        let t: &AnyObject = target.as_ref();
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView;
        // SAFETY: valid frame, style and backing; the window is released
        // only through its Retained handle (see setReleasedWhenClosed).
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, 600.0)),
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: we own `window` through a Retained, so AppKit must not
        // also release it on close.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(TITLE));
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
        window.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenNone);
        window.setAutorecalculatesKeyViewLoop(true);
        window.setDelegate(Some(ProtocolObject::from_ref(&*target)));

        let root = SettingsRoot::new(mtm, &target);
        window.setContentView(Some(&root));
        let scroll = NSScrollView::new(mtm);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setContentInsets(NSEdgeInsets {
            top: 0.0,
            left: 0.0,
            bottom: 0.0,
            right: 0.0,
        });
        let sheet = SheetView::new(mtm);
        scroll.setDocumentView(Some(&sheet));
        root.addSubview(&scroll);
        let top_bar = SurfaceView::new(mtm);
        root.addSubview(&top_bar);
        let title = TextView::new(mtm, false);
        root.addSubview(&title);

        // One page per tab, each as large as the sheet; a tab shows its own.
        let general = FlippedView::new(mtm);
        let appearance = FlippedView::new(mtm);
        let exclude_page = DropPage::new(mtm, &target);
        let network_page = FlippedView::new(mtm);
        let updates_page = FlippedView::new(mtm);
        for (page, tab) in [
            (&*general, SettingsTab::General),
            (&*appearance, SettingsTab::Appearance),
            (&*network_page, SettingsTab::Network),
            (&*updates_page, SettingsTab::Updates),
        ] {
            page.setAccessibilityElement(true);
            // SAFETY: the role is an immutable framework constant.
            page.setAccessibilityRole(Some(unsafe { objc2_app_kit::NSAccessibilityGroupRole }));
            page.setAccessibilityLabel(Some(&NSString::from_str(tab.title())));
        }
        exclude_page.setAccessibilityElement(true);
        // SAFETY: the role is an immutable framework constant.
        exclude_page.setAccessibilityRole(Some(unsafe { objc2_app_kit::NSAccessibilityGroupRole }));
        exclude_page.setAccessibilityLabel(Some(&NSString::from_str(SettingsTab::Exclude.title())));
        for page in [
            &*general,
            &*appearance,
            &**exclude_page,
            &*network_page,
            &*updates_page,
        ] {
            sheet.addSubview(page);
        }
        let page_of = |n: usize| -> &NSView {
            if n == 2 || n == 3 {
                &appearance
            } else {
                &general
            }
        };
        let cards: Vec<Retained<SurfaceView>> = SECTIONS
            .iter()
            .enumerate()
            .map(|(n, _)| {
                let card = SurfaceView::new(mtm);
                page_of(n).addSubview(&card);
                card
            })
            .collect();
        let card_titles: Vec<Retained<TextView>> = SECTIONS
            .iter()
            .enumerate()
            .map(|(n, _)| {
                let title = TextView::new(mtm, true);
                page_of(n).addSubview(&title);
                title
            })
            .collect();

        // General.
        let hotkey = RowText::new(mtm, &general);
        let recorder = ShortcutControl::new(mtm, &target, SettingsTarget::shortcut_action());
        general.addSubview(&recorder);
        sheet.set_recorder(&recorder);
        let hint = TextView::new(mtm, false);
        recorder.addSubview(&hint);
        // "Use Default" has no surface: a link-style button (`.linkbtn`).
        let reset_surface = SurfaceView::new(mtm);
        general.addSubview(&reset_surface);
        let reset = PushControl::new(
            mtm,
            &hotkey_reset_title(HotkeySpec::default()),
            reset_surface,
            t,
            SettingsTarget::reset_action(),
        );
        let reset_label = TextView::new(mtm, false);
        reset.addSubview(&reset_label);
        general.addSubview(&reset);
        let login_divider = SurfaceView::new(mtm);
        general.addSubview(&login_divider);
        let login = RowText::new(mtm, &general);
        let login_switch = SwitchControl::new(mtm, LOGIN_LABEL, t, SettingsTarget::login_action());
        general.addSubview(&login_switch);

        // Search.
        let files = RowText::new(mtm, &general);
        let files_switch = SwitchControl::new(
            mtm,
            YOUR_FILES_FIRST_LABEL,
            t,
            SettingsTarget::your_files_first_action(),
        );
        general.addSubview(&files_switch);

        // Appearance.
        let segments_surface = SurfaceView::new(mtm);
        appearance.addSubview(&segments_surface);
        let segments_group = FlippedView::new(mtm);
        segments_group.setAccessibilityElement(true);
        // SAFETY: the role is an immutable framework constant.
        segments_group.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioGroupRole }));
        segments_group.setAccessibilityLabel(Some(&NSString::from_str(SECTIONS[2])));
        appearance.addSubview(&segments_group);
        let segments = appearance_segments()
            .enumerate()
            .map(|(n, (mode, title))| {
                let button = ChoiceControl::new(
                    mtm,
                    title,
                    isize::try_from(n).unwrap_or(-1),
                    false,
                    t,
                    SettingsTarget::appearance_action(),
                );
                let label = TextView::new(mtm, false);
                button.addSubview(&label);
                segments_group.addSubview(&button);
                (mode, button, label)
            })
            .collect();
        let appearance_note = TextView::new(mtm, true);
        appearance.addSubview(&appearance_note);

        // App Icon.
        let icons_group = FlippedView::new(mtm);
        icons_group.setAccessibilityElement(true);
        // SAFETY: the role is an immutable framework constant.
        icons_group.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioGroupRole }));
        icons_group.setAccessibilityLabel(Some(&NSString::from_str(ICON_LABEL)));
        appearance.addSubview(&icons_group);
        let picks = icon_tiles()
            .enumerate()
            .map(|(n, tile)| {
                let spoken = match tile.badge {
                    Some(badge) => format!("{}, {badge}", tile.title),
                    None => tile.title.to_owned(),
                };
                let button = ChoiceControl::new(
                    mtm,
                    &spoken,
                    isize::try_from(n).unwrap_or(-1),
                    true,
                    t,
                    SettingsTarget::icon_action(),
                );
                let image = SurfaceView::new(mtm);
                button.addSubview(&image);
                let name = TextView::new(mtm, false);
                button.addSubview(&name);
                let tag = tile.badge.map(|badge| {
                    let surface = SurfaceView::new(mtm);
                    button.addSubview(&surface);
                    let label = TextView::new(mtm, false);
                    button.addSubview(&label);
                    (surface, label, badge)
                });
                icons_group.addSubview(&button);
                Pick {
                    icon: tile.icon,
                    button,
                    image,
                    name,
                    tag,
                }
            })
            .collect();
        let icon_note = TextView::new(mtm, true);
        appearance.addSubview(&icon_note);

        // Full Disk Access.
        let access_dot = SurfaceView::new(mtm);
        general.addSubview(&access_dot);
        let access = RowText::new(mtm, &general);
        let button_surface = SurfaceView::new(mtm);
        general.addSubview(&button_surface);
        let access_button = PushControl::new(
            mtm,
            crate::settings_view::ACCESS_SETTINGS_BUTTON,
            button_surface,
            t,
            SettingsTarget::access_action(),
        );
        let access_button_label = TextView::new(mtm, false);
        access_button.addSubview(&access_button_label);
        general.addSubview(&access_button);

        // The tab bar, over the top bar.
        let tab_group = FlippedView::new(mtm);
        tab_group.setAccessibilityElement(true);
        // SAFETY: the role is an immutable framework constant.
        tab_group.setAccessibilityRole(Some(unsafe { objc2_app_kit::NSAccessibilityTabGroupRole }));
        tab_group
            .setAccessibilityLabel(Some(&NSString::from_str(crate::settings_pages::TABS_LABEL)));
        root.addSubview(&tab_group);
        let theme_cell = Rc::new(Cell::new(Theme::Light));
        let tabs: Vec<TabUi> = SettingsTab::ALL
            .into_iter()
            .map(|tab| {
                let button = ChoiceControl::new(
                    mtm,
                    tab.accessibility_label(),
                    tags::TAB + isize::try_from(tab.index()).unwrap_or(0),
                    true,
                    t,
                    SettingsTarget::pressed_action(),
                );
                tab_group.addSubview(&button);
                let icon = objc2_app_kit::NSImageView::new(mtm);
                icon.setImageScaling(objc2_app_kit::NSImageScaling::ScaleNone);
                icon.setAccessibilityElement(false);
                button.addSubview(&icon);
                let label = TextView::new(mtm, false);
                button.addSubview(&label);
                TabUi {
                    tab,
                    button,
                    icon,
                    label,
                }
            })
            .collect();

        let cache = SurfaceCache::new();
        let kit = Kit {
            mtm,
            cache: &cache,
            theme: Theme::Light,
        };
        let exclude = ExcludeUi::new(&kit, &exclude_page, &target);
        let network = NetworkUi::new(&kit, &network_page, &target);
        let updates = UpdatesUi::new(&kit, &updates_page, &target);

        let unclipped: [&NSView; 4] = [&root, &sheet, &segments_group, &icons_group];
        for view in unclipped {
            keep_unclipped(view);
        }

        SettingsUi(Rc::new(Ui {
            mtm,
            window,
            target,
            cache,
            root,
            tab_group,
            tabs,
            theme_cell,
            general_page: general,
            appearance_page: appearance,
            exclude_page,
            network_page,
            updates_page,
            exclude,
            network,
            updates,
            local: RefCell::new(Local::default()),
            tab: Cell::new(SettingsTab::General),
            step: Cell::new(0),
            timer: RefCell::new(None),
            popover: RefCell::new(None),
            closed: Cell::new(false),
            top_bar,
            title,
            scroll,
            sheet,
            cards,
            card_titles,
            hotkey,
            recorder,
            caps: RefCell::new(Vec::new()),
            hint,
            reset,
            reset_label,
            login,
            login_divider,
            login_switch,
            files,
            files_switch,
            segments_surface,
            segments_group,
            segments,
            appearance_note,
            icons_group,
            picks,
            icon_note,
            access_dot,
            access,
            access_button,
            access_button_label,
            icons: RefCell::new(None),
            bar: Cell::new(layout::tabbed_top_bar(BOARD_LIGHTS_CENTER)),
            sheet_height: Cell::new(0.0),
            max_height: Cell::new(0.0),
        }))
    }

    /// Whether the window is on screen (shown and not closed).
    pub(super) fn is_visible(&self) -> bool {
        self.0.window.isVisible()
    }

    /// Shows `state`.
    fn update(&self, state: &ViewState) {
        let ui = &*self.0;
        let theme = state.theme;
        ui.window
            .setBackgroundColor(Some(&ns_color(theme.color(Token::Ground))));
        ui.ensure_icons(theme);
        ui.set_texts(state);
        ui.layout(state);
        ui.layout_root();
        ui.window
            .setTitle(&NSString::from_str(ui.tab.get().title()));
        ui.sync_timer(state);
        for other in Theme::ALL.into_iter().filter(|&t| t != theme) {
            ui.cache.forget_theme(other);
        }
    }

    /// Sizes the window for its contents, at most the screen's height,
    /// keeping its top edge; the `first` time, as tall as allowed.
    fn fit_window(&self, first: bool) {
        self.0.fit_window(first);
    }

    /// Lets the icon images go (the window closed).
    fn release_icons(&self) {
        let ui = &*self.0;
        *ui.icons.borrow_mut() = None;
        for pick in &ui.picks {
            pick.image.set_look(Look::None);
            pick.button.reset_hover();
        }
        ui.recorder.reset_hover();
        ui.exclude.reset_hover();
        ui.network.reset_hover();
    }
}

impl Ui {
    /// Whether something on the selected tab spins: the Exclude status
    /// line while a change is applied, a network folder rescanning, a
    /// running update check.
    fn spins(&self, state: &ViewState) -> bool {
        use crate::settings_pages::{NetworkState, UpdatesState};
        match self.tab.get() {
            SettingsTab::Exclude => state.live.applying.is_some(),
            SettingsTab::Network => state
                .settings
                .network_folders
                .iter()
                .any(|f| matches!(state.live.of(f).state, NetworkState::Rescanning { .. })),
            SettingsTab::Updates => state.live.updates.state == UpdatesState::Checking,
            _ => false,
        }
    }

    /// Runs the spinner timer while something spins, unless the user asked
    /// for reduced motion; stops it otherwise.
    fn sync_timer(&self, state: &ViewState) {
        let reduce =
            objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        let want = self.spins(state) && !reduce && self.window.isVisible();
        let mut timer = self.timer.borrow_mut();
        match (want, timer.is_some()) {
            (true, false) => {
                let t: &AnyObject = self.target.as_ref();
                // SAFETY: the target implements `spinTick:` as
                // `-(void)spinTick:(NSTimer *)timer` and is kept by this
                // window; the timer is stopped when nothing spins or the
                // window closes.
                let created = unsafe {
                    objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                        super::settings_widgets::SPINNER_INTERVAL,
                        t,
                        SettingsTarget::spin_action(),
                        None,
                        true,
                    )
                };
                *timer = Some(created);
            }
            (false, true) => {
                if let Some(t) = timer.take() {
                    t.invalidate();
                }
            }
            _ => {}
        }
    }

    fn stop_timer(&self) {
        if let Some(t) = self.timer.borrow_mut().take() {
            t.invalidate();
        }
    }

    /// The syntax popover's content: the title and the six examples with
    /// what each means, on the panel colour.
    fn syntax_view(&self, theme: Theme) -> (Retained<FlippedView>, NSSize) {
        use crate::settings_pages::{SYNTAX_ROWS, SYNTAX_TITLE};
        let kit = Kit {
            mtm: self.mtm,
            cache: &self.cache,
            theme,
        };
        let [pad_y, pad_x] = metrics::POPOVER_PADDING;
        let width = metrics::POPOVER_WIDTH;
        let root = FlippedView::new(self.mtm);
        let back = SurfaceView::new(self.mtm);
        root.addSubview(&back);
        let title = TextView::new(self.mtm, true);
        root.addSubview(&title);
        title.set(
            SYNTAX_TITLE,
            &styles::POPOVER_TITLE,
            theme.color(Token::InkStrong),
            NSTextAlignment::Left,
        );
        let line = styles::POPOVER_TITLE.line_height;
        title.place(Frame::new(pad_x, pad_y, width - 2.0 * pad_x, line));
        let mut codes = Vec::new();
        for (code, meaning) in SYNTAX_ROWS {
            let c = TextView::new(self.mtm, true);
            let m = TextView::new(self.mtm, true);
            let surface = SurfaceView::new(self.mtm);
            root.addSubview(&surface);
            root.addSubview(&c);
            root.addSubview(&m);
            c.set(
                code,
                &styles::SYNTAX_CODE,
                theme.color(Token::InkStrong),
                NSTextAlignment::Left,
            );
            m.set(
                meaning,
                &styles::SETTING_NOTE,
                theme.color(Token::Muted),
                NSTextAlignment::Left,
            );
            codes.push((surface, c, m));
        }
        let px = metrics::CODE_PADDING_X;
        let col = codes
            .iter()
            .map(|(_, c, _)| c.width() + 2.0 * px)
            .fold(0.0, f64::max);
        let [row_gap, col_gap] = metrics::POPOVER_GAP;
        let mut y = pad_y + line + metrics::POPOVER_TITLE_GAP;
        let text_x = pad_x + col + col_gap;
        let text_w = width - pad_x - text_x;
        let code_h = styles::SYNTAX_CODE.line_height + 2.0 * metrics::CODE_PADDING_Y;
        for (surface, c, m) in &codes {
            let h = m.height(text_w);
            let row = code_h.max(h);
            let w = c.width() + 2.0 * px;
            let top = y + (row - code_h) / 2.0;
            surface.set(
                Frame::new(pad_x, top, w, code_h),
                kit.look(Surface::Code, (w, code_h)),
            );
            c.place(Frame::new(
                pad_x + px,
                top + metrics::CODE_PADDING_Y,
                w - 2.0 * px,
                styles::SYNTAX_CODE.line_height,
            ));
            m.place(Frame::new(text_x, y + (row - h) / 2.0, text_w, h));
            y += row + row_gap;
        }
        let height = y - row_gap + pad_y;
        back.set(
            Frame::new(0.0, 0.0, width, height),
            Look::Flat {
                fill: Some(Rgba::opaque(theme.color(Token::Panel))),
                border: None,
                radius: 0.0,
            },
        );
        root.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(width, height)));
        (root, NSSize::new(width, height))
    }

    /// Decodes the six icons for `theme`, dropping the other theme's.
    fn ensure_icons(&self, theme: Theme) {
        let mut icons = self.icons.borrow_mut();
        if icons.as_ref().is_some_and(|(t, _)| *t == theme) {
            return;
        }
        let images = AppIcon::ALL
            .iter()
            .map(|icon| decode(icon.png(theme.is_dark())))
            .collect();
        *icons = Some((theme, images));
    }

    /// `surface` in `theme` for an element `size` points large: a shared
    /// image, or layer properties for a style without shadows.
    fn look(&self, surface: Surface, theme: Theme, size: (f64, f64)) -> Look {
        let style = surface.style(theme);
        if style.needs_image() {
            Look::Surface(
                self.cache
                    .surface(surface, theme, NSSize::new(size.0, size.1)),
            )
        } else {
            Look::Flat {
                fill: style.fill,
                border: style.border.map(|b| (b.width, b.color)),
                radius: style.corners.clamped(size.0, size.1).max(),
            }
        }
    }

    fn set_texts(&self, state: &ViewState) {
        let theme = state.theme;
        let c = |t: Token| theme.color(t);
        let (left, center) = (NSTextAlignment::Left, NSTextAlignment::Center);
        self.title.set(
            self.tab.get().title(),
            &styles::WINDOW_TITLE,
            c(Token::InkStrong),
            center,
        );
        for (title, text) in self.card_titles.iter().zip(SECTIONS) {
            title.set(text, &styles::SECTION_TITLE, c(Token::Muted), left);
        }
        let hotkey = self.hotkey_row(state);
        self.hotkey
            .set(theme, HOTKEY_LABEL, &hotkey.caption, hotkey.error);
        self.hint.set(
            HOTKEY_RECORDING_HINT,
            &styles::RECORDER_HINT,
            c(Token::Muted),
            left,
        );
        if let Some(title) = &hotkey.reset {
            self.reset_label
                .set(title, &styles::LINK_BUTTON, c(Token::GreenInk), left);
        }
        let login = login_row(APP_NAME, state.login, state.login_error.as_deref());
        self.login
            .set(theme, LOGIN_LABEL, &login.caption, login.error);
        let files = your_files_first_row(state.settings.your_files_first);
        self.files
            .set(theme, YOUR_FILES_FIRST_LABEL, &files.caption, files.error);
        self.appearance_note.set(
            APPEARANCE_NOTE,
            &styles::SETTING_NOTE,
            c(Token::Muted),
            left,
        );
        for (mode, _, label) in &self.segments {
            let on = *mode == state.settings.appearance;
            let tone = if on { Token::OnGreen } else { Token::Muted };
            label.set(mode.title(), &styles::SEGMENT, c(tone), center);
        }
        for pick in &self.picks {
            pick.name.set(
                pick.icon.title(),
                &styles::ICON_NAME,
                c(Token::InkStrong),
                center,
            );
            if let Some((_, label, text)) = &pick.tag {
                label.set(text, &styles::TAG, c(Token::GreenInk), center);
            }
        }
        self.icon_note.set(
            &icon_note(APP_NAME),
            &styles::SETTING_NOTE,
            c(Token::Muted),
            left,
        );
        let access = access_row(state.access);
        self.access.set(theme, access.label, access.caption, false);
        let tone = if access.primary {
            Token::OnGreen
        } else {
            Token::InkStrong
        };
        self.access_button_label
            .set(access.button, &styles::BUTTON, c(tone), center);
        let caps = hotkey.caps;
        let mut views = self.caps.borrow_mut();
        if views.len() != caps.len() {
            for cap in views.drain(..) {
                cap.surface.removeFromSuperview();
                cap.label.removeFromSuperview();
            }
            for _ in &caps {
                let surface = SurfaceView::new(self.mtm);
                self.recorder.addSubview(&surface);
                views.push(Cap {
                    surface,
                    label: TextView::new(self.mtm, false),
                });
            }
            for cap in views.iter() {
                self.recorder.addSubview(&cap.label);
            }
        }
        for (cap, text) in views.iter().zip(&caps) {
            cap.label
                .set(text, &styles::KEY_CAP, c(Token::InkStrong), center);
        }
    }

    /// Places every view for `state` (its text is set).
    fn layout(&self, state: &ViewState) {
        let theme = state.theme;
        let focus = Some(Rgba::opaque(theme.color(Token::GreenInk)));
        let bar = layout::tabbed_top_bar(self.lights_center());
        self.bar.set(bar);
        self.theme_cell.set(theme);
        let mut sheet = Sheet::new(WIDTH);
        let (cx, cw) = Sheet::new(WIDTH).card().content();
        let tab = self.tab.get();
        let kit = Kit {
            mtm: self.mtm,
            cache: &self.cache,
            theme,
        };
        match tab {
            SettingsTab::General => {
                // General: the hotkey's recorder and Launch at Login.
                let mut card = sheet.card();
                self.card_titles[0].place(card.title());
                let (_cx, cw) = card.content();
                self.layout_hotkey(state, &mut card, cw, focus);
                let login = login_row(APP_NAME, state.login, state.login_error.as_deref());
                let (sw, sh) = layout::SWITCH_SIZE;
                let caption = self.login.caption_height(cw, sw);
                let row = card.row(layout::text_block_height(caption), (sw, sh));
                if let Some(divider) = row.divider {
                    self.login_divider
                        .set(divider, flat(theme, Token::Line, 0.0));
                }
                self.login.place(row.text, caption, 0.0);
                self.login_switch.setFrame(ns_rect(row.control));
                self.login_switch
                    .set(login.on, login.enabled, self.switch_looks(theme));
                self.card(0, sheet.end(card), theme);

                // Search: Your files first.
                let mut card = sheet.card();
                self.card_titles[1].place(card.title());
                let files = your_files_first_row(state.settings.your_files_first);
                let caption = self.files.caption_height(cw, sw);
                let row = card.row(layout::text_block_height(caption), (sw, sh));
                self.files.place(row.text, caption, 0.0);
                self.files_switch.setFrame(ns_rect(row.control));
                self.files_switch
                    .set(files.on, files.enabled, self.switch_looks(theme));
                self.card(1, sheet.end(card), theme);

                // Full Disk Access: the dot, the state and the button.
                let mut card = sheet.card();
                self.card_titles[4].place(card.title());
                let access = access_row(state.access);
                let (bw, bh) = layout::button_size(self.access_button_label.width());
                let caption = self.access.caption_height(cw, bw);
                let row = card.row(layout::text_block_height(caption), (bw, bh));
                self.access
                    .place(row.text, caption, layout::ACCESS_LABEL_INDENT);
                let font = paint::font(&styles::SETTING_LABEL);
                let dot =
                    layout::access_dot(row.text.x, row.text.y, font.ascender(), -font.descender());
                let ring = metrics::DOT_RING;
                let (fill, rim) = if access.granted {
                    (Token::Green, Token::GreenWash)
                } else {
                    (Token::Edge, Token::Well)
                };
                let side = dot.width + 2.0 * ring;
                self.access_dot.set(
                    Frame::new(dot.x - ring, dot.y - ring, side, side),
                    Look::Flat {
                        fill: Some(Rgba::opaque(theme.color(fill))),
                        border: Some((ring, Rgba::opaque(theme.color(rim)))),
                        radius: side / 2.0,
                    },
                );
                let (rest, down) = if access.primary {
                    (Surface::PrimaryButton, Surface::PrimaryButtonDown)
                } else {
                    (Surface::Button, Surface::ButtonDown)
                };
                self.access_button.set(
                    row.control,
                    PushLooks {
                        rest: self.look(rest, theme, (bw, bh)),
                        down: self.look(down, theme, (bw, bh)),
                        focus,
                        radius: None,
                        ..PushLooks::default()
                    },
                );
                self.access_button_label
                    .place(relative(layout::button_text(row.control), row.control));
                self.card(4, sheet.end(card), theme);
            }
            SettingsTab::Appearance => {
                // Appearance: the segmented control and its note.
                let mut card = sheet.card();
                self.card_titles[2].place(card.title());
                let widths: Vec<f64> = self.segments.iter().map(|(_, _, l)| l.width()).collect();
                let (size, _) = layout::segments(0.0, 0.0, &widths);
                let top = card.block(size.height);
                let (container, buttons) = layout::segments(cx, top, &widths);
                self.segments_surface.set(
                    container,
                    self.look(
                        Surface::Segmented,
                        theme,
                        (container.width, container.height),
                    ),
                );
                self.segments_group.setFrame(ns_rect(container));
                for ((mode, button, label), frame) in self.segments.iter().zip(buttons) {
                    let local = relative(frame, container);
                    button.setFrame(ns_rect(local));
                    label.place(relative(layout::segment_text(frame), frame));
                    button.set(
                        *mode == state.settings.appearance,
                        ChoiceLooks {
                            off: Look::None,
                            hover: Look::None,
                            on: self.look(Surface::SegmentOn, theme, (frame.width, frame.height)),
                            radius: metrics::SEGMENT_RADIUS,
                            focus,
                        },
                    );
                }
                let note = self.appearance_note.height(cw);
                let top = card.note(note);
                self.appearance_note.place(Frame::new(cx, top, cw, note));
                self.card(2, sheet.end(card), theme);

                // App Icon: the picks and their note.
                let mut card = sheet.card();
                self.card_titles[3].place(card.title());
                let tagged: Vec<bool> = self.picks.iter().map(|p| p.tag.is_some()).collect();
                let (_, height) = layout::icon_grid(0.0, 0.0, cw, &tagged);
                let top = card.block(height);
                let grid = Frame::new(cx, top, cw, height);
                let (frames, _) = layout::icon_grid(cx, top, cw, &tagged);
                self.icons_group.setFrame(ns_rect(grid));
                let icons = self.icons.borrow();
                for (n, (pick, frame)) in self.picks.iter().zip(frames).enumerate() {
                    let on = pick.icon == state.settings.app_icon;
                    let local = relative(frame, grid);
                    pick.button.setFrame(ns_rect(local));
                    let inside =
                        layout::icon_pick_content(Frame::new(0.0, 0.0, frame.width, frame.height));
                    let picture = icons
                        .as_ref()
                        .and_then(|(_, images)| images.get(n)?.as_ref())
                        .map_or(Look::None, |image| Look::Picture(image.clone()));
                    pick.image.set(inside.icon, picture);
                    pick.name.place(inside.name);
                    if let Some((surface, label, _)) = &pick.tag {
                        let (tw, th) = layout::tag_size(label.width());
                        let tag = Frame::new((frame.width - tw) / 2.0, inside.tag_top, tw, th);
                        // A tag on the chosen pick sits on `panel`, else on its wash.
                        let fill = if on { Token::Panel } else { Token::GreenWash };
                        surface.set(tag, flat(theme, fill, RADIUS_SM));
                        let [py, px] = layout::TAG_PADDING;
                        label.place(Frame::new(
                            tag.x + px,
                            tag.y + py,
                            tag.width - 2.0 * px,
                            styles::TAG.line_height,
                        ));
                    }
                    let size = (frame.width, frame.height);
                    pick.button.set(
                        on,
                        ChoiceLooks {
                            off: Look::None,
                            hover: self.look(Surface::IconPickHover, theme, size),
                            on: self.look(Surface::IconPickSelected, theme, size),
                            radius: crate::theme::RADIUS_LG,
                            focus,
                        },
                    );
                }
                drop(icons);
                let note = self.icon_note.height(cw);
                let top = card.note(note);
                self.icon_note.place(Frame::new(cx, top, cw, note));
                self.card(3, sheet.end(card), theme);
            }
            SettingsTab::Exclude | SettingsTab::Network | SettingsTab::Updates => {
                let tz = crate::appkit::time_zone::SystemTimeZone::new();
                let zone = |t: i64| crate::formats::LocalOffset::offset_at(&tz, t);
                let local = self.local.borrow();
                let build = BuildInfo::CURRENT;
                let version = build.about().application_version;
                let input = PageInput {
                    settings: &state.settings,
                    live: &state.live,
                    local: &local,
                    home: state.home.as_deref(),
                    now: state.now,
                    zone: &zone,
                    step: self.step.get(),
                    app_name: APP_NAME,
                    version: &version,
                };
                match tab {
                    SettingsTab::Exclude => {
                        let zones = self.exclude.layout(&kit, &mut sheet, &input);
                        self.exclude_page.set_zones(zones);
                    }
                    SettingsTab::Network => self.network.layout(&kit, &mut sheet, &input),
                    _ => self.updates.layout(
                        &kit,
                        &mut sheet,
                        &input,
                        self.switch_looks(theme),
                        &footnote(build),
                    ),
                }
            }
        }
        let height = sheet.height();
        self.sheet_height.set(height);
        self.sheet
            .setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, height)));
        let page = NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, height));
        for view in [
            &*self.general_page,
            &*self.appearance_page,
            &**self.exclude_page,
            &*self.network_page,
            &*self.updates_page,
        ] {
            view.setFrame(page);
        }
        let pairs: [(&NSView, SettingsTab); 5] = [
            (&self.general_page, SettingsTab::General),
            (&self.appearance_page, SettingsTab::Appearance),
            (&self.exclude_page, SettingsTab::Exclude),
            (&self.network_page, SettingsTab::Network),
            (&self.updates_page, SettingsTab::Updates),
        ];
        for (view, tab) in pairs {
            view.setHidden(tab != self.tab.get());
        }
        self.layout_tabs(theme, bar);
        self.top_bar.set(
            Frame::new(0.0, 0.0, WIDTH, bar.height),
            self.look(Surface::TopBar, theme, (WIDTH, bar.height)),
        );
        let title = self.title.width();
        self.title.place(Frame::new(
            (WIDTH - title) / 2.0,
            bar.title_line_top(),
            title,
            styles::WINDOW_TITLE.line_height,
        ));
    }

    /// Places the tab bar: each tab's icon over its label, the selected
    /// one pressed in and rimmed in green.
    fn layout_tabs(&self, theme: Theme, bar: TabbedBar) {
        let focus = Some(Rgba::opaque(theme.color(Token::GreenInk)));
        let widths: Vec<f64> = self
            .tabs
            .iter()
            .map(|t| {
                t.label.set(
                    t.tab.title(),
                    &styles::TAB_LABEL,
                    theme.color(Token::Muted),
                    NSTextAlignment::Center,
                );
                t.label.width()
            })
            .collect();
        let frames = layout::tabs(WIDTH, bar.tabs_top, &widths);
        self.tab_group.setFrame(NSRect::new(
            NSPoint::new(0.0, bar.tabs_top),
            NSSize::new(WIDTH, layout::TAB_HEIGHT),
        ));
        let selected = self.tab.get();
        for ((t, frame), width) in self.tabs.iter().zip(frames).zip(widths) {
            let on = t.tab == selected;
            let local = Frame::new(frame.x, 0.0, frame.width, frame.height);
            t.button.setFrame(ns_rect(local));
            let content =
                layout::tab_content(Frame::new(0.0, 0.0, frame.width, frame.height), width);
            let tone = if on { Token::InkStrong } else { Token::Muted };
            t.label.set(
                t.tab.title(),
                &styles::TAB_LABEL,
                theme.color(tone),
                NSTextAlignment::Center,
            );
            t.label.place(content.label);
            let glyph = match t.tab {
                SettingsTab::General => Glyph::TabGeneral,
                SettingsTab::Exclude => Glyph::TabExclude,
                SettingsTab::Network => Glyph::TabNetwork,
                SettingsTab::Appearance => Glyph::TabAppearance,
                SettingsTab::Updates => Glyph::TabUpdates,
            };
            let icon_tone = if on { Token::GreenInk } else { Token::Muted };
            t.icon
                .setImage(Some(&self.cache.glyph(glyph, metrics::TAB_ICON)));
            t.icon
                .setContentTintColor(Some(&ns_color(theme.color(icon_tone))));
            t.icon.setFrame(ns_rect(content.icon));
            let size = (frame.width, frame.height);
            t.button.set(
                on,
                ChoiceLooks {
                    off: Look::None,
                    hover: Look::None,
                    on: self.look(Surface::ChipOn, theme, size),
                    radius: RADIUS_MD,
                    focus,
                },
            );
            let (label, icon, cell, title) = (
                t.label.clone(),
                t.icon.clone(),
                self.theme_cell.clone(),
                t.tab.title(),
            );
            t.button.on_hover(move |hover| {
                if on {
                    return;
                }
                let theme = cell.get();
                let tone = if hover {
                    Token::InkStrong
                } else {
                    Token::Muted
                };
                icon.setContentTintColor(Some(&ns_color(theme.color(tone))));
                label.set(
                    title,
                    &styles::TAB_LABEL,
                    theme.color(tone),
                    NSTextAlignment::Center,
                );
            });
        }
    }

    /// The summon hotkey row for `state`.
    fn hotkey_row(&self, state: &ViewState) -> HotkeyRow {
        hotkey_row(
            state.settings.hotkey,
            HotkeySpec::default(),
            state.recording,
            state.hotkey_error.as_ref(),
        )
    }

    /// Places the summon hotkey row, the first of the General `card`
    /// (content `cw` wide): its text and reset link, and the recorder with
    /// its caps or hint (the shortcut recorder board).
    fn layout_hotkey(
        &self,
        state: &ViewState,
        card: &mut layout::Card,
        cw: f64,
        focus: Option<Rgba>,
    ) {
        let theme = state.theme;
        let row_state = self.hotkey_row(state);
        let recording = row_state.recording;
        let caps = self.caps.borrow();
        let widths: Vec<f64> = caps.iter().map(|c| c.label.width()).collect();
        let show_hint = recording && caps.is_empty();
        let content = if show_hint {
            (
                layout::recorder_hint_width(self.hint.width()),
                styles::RECORDER_HINT.line_height,
            )
        } else {
            (layout::key_caps_width(&widths), metrics::KEY_HEIGHT)
        };
        let control = layout::recorder_size(content.0, recording);
        let caption = self.hotkey.caption_height(cw, control.0);
        let reset = row_state.reset.is_some();
        let row = card.row(layout::hotkey_text_height(caption, reset), control);
        self.hotkey.place(row.text, caption, 0.0);

        let bx = layout::recorder_box(row.control);
        self.recorder.setFrame(ns_rect(bx));
        let inside = relative(layout::recorder_content(bx, content, recording), bx);
        self.hint.setHidden(!show_hint);
        if show_hint {
            let pad = layout::RECORDER_HINT_PADDING_X;
            self.hint.place(Frame::new(
                inside.x + pad,
                inside.y,
                inside.width - 2.0 * pad,
                inside.height,
            ));
        }
        let (_, frames) = layout::key_caps(inside.right(), inside.y, &widths);
        for (cap, frame) in caps.iter().zip(frames) {
            cap.surface.set(
                frame,
                self.look(Surface::Key, theme, (frame.width, frame.height)),
            );
            let line = styles::KEY_CAP.line_height;
            cap.label.place(Frame::new(
                frame.x,
                frame.y + (frame.height - line) / 2.0,
                frame.width,
                line,
            ));
        }
        drop(caps);
        let size = (bx.width, bx.height);
        self.recorder.set(
            recording,
            ShortcutLooks {
                hover: self.look(Surface::RecorderHover, theme, size),
                recording: self.look(Surface::Recording, theme, size),
                radius: RADIUS_MD,
                focus,
            },
            &row_state.spoken,
        );

        self.reset.setHidden(!reset);
        if reset {
            let width = self.reset_label.width();
            let link = layout::reset_link(row.text, caption, width);
            self.reset.set(
                link,
                PushLooks {
                    rest: Look::None,
                    down: Look::None,
                    focus,
                    radius: Some(0.0),
                    ..PushLooks::default()
                },
            );
            self.reset_label
                .place(Frame::new(0.0, 0.0, width, link.height));
        }
    }

    /// Shows card `n` at `frame`.
    fn card(&self, n: usize, frame: Frame, theme: Theme) {
        self.cards[n].set(
            frame,
            self.look(Surface::Panel, theme, (frame.width, frame.height)),
        );
    }

    fn switch_looks(&self, theme: Theme) -> SwitchLooks {
        let (w, h) = layout::SWITCH_SIZE;
        let k = metrics::KNOB_SIZE;
        let image = |s: Surface, size: f64, height: f64| {
            self.cache.surface(s, theme, NSSize::new(size, height))
        };
        SwitchLooks {
            track: [
                image(Surface::SwitchOff, w, h),
                image(Surface::SwitchOn, w, h),
            ],
            knob: [image(Surface::KnobOff, k, k), image(Surface::KnobOn, k, k)],
            focus: Rgba::opaque(theme.color(Token::GreenInk)),
        }
    }

    /// Where the traffic lights' middle is, down from the window's top.
    fn lights_center(&self) -> f64 {
        let Some(close) = self
            .window
            .standardWindowButton(NSWindowButton::CloseButton)
        else {
            return BOARD_LIGHTS_CENTER;
        };
        let r = close.convertRect_toView(close.bounds(), None);
        let center = self.window.frame().size.height - (r.origin.y + r.size.height / 2.0);
        if center.is_finite() && center > 0.0 {
            center
        } else {
            BOARD_LIGHTS_CENTER
        }
    }

    /// Lays out the top bar and the scroll view in the window's content.
    fn layout_root(&self) {
        let bounds = self.root.bounds();
        let bar = self.bar.get().height;
        self.scroll.setFrame(NSRect::new(
            NSPoint::new(0.0, bar),
            NSSize::new(bounds.size.width, (bounds.size.height - bar).max(0.0)),
        ));
    }

    fn fit_window(&self, first: bool) {
        let bar = self.bar.get().height;
        let screen = self
            .window
            .screen()
            .or_else(|| NSScreen::mainScreen(self.mtm))
            .map_or(f64::MAX, |s| s.visibleFrame().size.height);
        let max = layout::window_height(bar, self.sheet_height.get(), screen);
        let frame = self.window.frame();
        let at_max = first || frame.size.height >= self.max_height.get() - 0.5;
        self.max_height.set(max);
        let min = (bar + MIN_SHEET).min(max);
        self.window.setMinSize(NSSize::new(WIDTH, min));
        self.window.setMaxSize(NSSize::new(WIDTH, max));
        let height = if at_max {
            max
        } else {
            frame.size.height.clamp(min, max)
        };
        if (height - frame.size.height).abs() > 0.5 || frame.size.width != WIDTH {
            let top = frame.origin.y + frame.size.height;
            self.window.setFrame_display(
                NSRect::new(
                    NSPoint::new(frame.origin.x, top - height),
                    NSSize::new(WIDTH, height),
                ),
                true,
            );
        }
        self.layout_root();
    }
}

/// The folders chosen in a folder picker (folders only), none if cancelled.
fn choose_folders(
    mtm: MainThreadMarker,
    message: &str,
    multiple: bool,
    start: Option<&str>,
) -> Vec<std::path::PathBuf> {
    let panel = objc2_app_kit::NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(multiple);
    panel.setPrompt(Some(&NSString::from_str(
        crate::settings_pages::PICKER_BUTTON,
    )));
    panel.setMessage(Some(&NSString::from_str(message)));
    if let Some(start) = start {
        panel.setDirectoryURL(Some(&objc2_foundation::NSURL::fileURLWithPath(
            &NSString::from_str(start),
        )));
    }
    if panel.runModal() != objc2_app_kit::NSModalResponseOK {
        return Vec::new();
    }
    panel
        .URLs()
        .iter()
        .filter_map(|u| u.path().map(|p| std::path::PathBuf::from(p.to_string())))
        .collect()
}

/// A menu item that sends `settingsPressed:` to `target` with `tag`,
/// checked when `on`.
fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    tag: isize,
    target: &AnyObject,
    on: bool,
) -> Retained<NSMenuItem> {
    // SAFETY: the action is implemented by the target, which the window
    // keeps; the key equivalent is empty.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(SettingsTarget::pressed_action()),
            &NSString::from_str(""),
        )
    };
    // SAFETY: as above.
    unsafe { item.setTarget(Some(target)) };
    item.setTag(tag);
    if on {
        item.setState(objc2_app_kit::NSControlStateValueOn);
    }
    item
}

/// Opens `menu` under `button`, as a pop-up button's menu opens.
fn pop_up(menu: &NSMenu, button: &PushControl) {
    let at = NSPoint::new(0.0, button.bounds().size.height + 6.0);
    menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(button));
}

/// `frame` in a view whose frame is `parent` (both in the same space).
fn relative(frame: Frame, parent: Frame) -> Frame {
    Frame::new(
        frame.x - parent.x,
        frame.y - parent.y,
        frame.width,
        frame.height,
    )
}

/// A flat fill of `token`, `radius` round.
fn flat(theme: Theme, token: Token, radius: f64) -> Look {
    Look::Flat {
        fill: Some(Rgba::opaque(theme.color(token))),
        border: None,
        radius,
    }
}

/// An embedded PNG as an image.
fn decode(png: &[u8]) -> Option<Retained<NSImage>> {
    NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png))
}

/// The login item's status as the Settings row shows it.
fn login_state(status: LoginItemStatus) -> LoginState {
    match status {
        LoginItemStatus::Enabled => LoginState::Enabled,
        LoginItemStatus::RequiresApproval => LoginState::NeedsApproval,
        LoginItemStatus::NotRegistered | LoginItemStatus::NotFound => LoginState::Off,
        LoginItemStatus::Unavailable => LoginState::Unavailable,
    }
}

impl WinController {
    /// Applies the saved appearance and Dock icon and starts observing the
    /// effective appearance. Called once by `start_resident`.
    pub(crate) fn start_look(&self) {
        let mtm = MainThreadMarker::from(self);
        let Some(mode) = self.with_resident(|r| r.settings.appearance) else {
            return;
        };
        apply_appearance(mtm, mode);
        super::hop::install(self);
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: the controller lives as long as the app and implements
        // `observeValueForKeyPath:ofObject:change:context:`; it is removed
        // in `stop_look` before the app terminates. The context is unused.
        unsafe {
            app.addObserver_forKeyPath_options_context(
                self,
                appearance_key(),
                NSKeyValueObservingOptions::empty(),
                std::ptr::null_mut::<c_void>(),
            );
        }
        self.with_resident(|r| r.observing_appearance = true);
        self.refresh_look();
        #[cfg(feature = "measure")]
        self.show_settings_for_measure();
    }

    /// `--settings-tab` and `--settings-demo`: shows the Settings window in
    /// the background (the app isn't activated, the window isn't made key)
    /// on the tab and in the demo state asked for, and prints its window
    /// number (the CGWindowID `screencapture -l` takes).
    #[cfg(feature = "measure")]
    fn show_settings_for_measure(&self) {
        let Some((tab, demo)) = crate::app_args::measure_settings::requested() else {
            eprintln!("settings: no measure options");
            return;
        };
        let Some(ui) = self.settings_ui_built() else {
            eprintln!("settings: no resident state");
            return;
        };
        let now = now_secs();
        let tz = crate::appkit::time_zone::SystemTimeZone::new();
        let off = i64::from(crate::formats::LocalOffset::offset_at(&tz, now));
        let mut syntax = false;
        let publish = demo.as_deref().is_some_and(|n| n.ends_with("-publish"));
        let demo = demo.map(|n| n.trim_end_matches("-publish").to_owned());
        if let Some(name) = demo {
            let base = self.settings_now().unwrap_or_default();
            match crate::settings_demo::demo(&name, &base, now, off) {
                Some(d) => {
                    DEMO_HOME.with(|h| {
                        *h.borrow_mut() =
                            Some(std::path::PathBuf::from(crate::settings_demo::DEMO_HOME));
                    });
                    crate::appkit::settings_hooks::set_live_for_demo(d.live.clone());
                    DEMO_ACCESS.with(|a| a.set(Some(d.access)));
                    {
                        let mut local = ui.0.local.borrow_mut();
                        local.out_sel = d
                            .out_sel
                            .and_then(|n| d.settings.left_out_folders.get(n).cloned());
                        local.back_sel = d
                            .back_sel
                            .and_then(|n| d.settings.added_back_folders.get(n).cloned());
                        local.net_sel = d
                            .net_sel
                            .and_then(|n| d.settings.network_folders.get(n).map(|f| f.key()));
                        local.callout = d.callout.clone();
                    }
                    ui.0.tab.set(d.tab);
                    if let Some(text) = &d.pattern_text {
                        ui.0.exclude.field.setStringValue(&NSString::from_str(text));
                    }
                    syntax = d.syntax;
                    self.with_resident(|r| r.settings = d.settings.clone());
                }
                None => eprintln!("unknown --settings-demo {name:?}"),
            }
        }
        if let Some(t) = tab.as_deref().and_then(SettingsTab::parse) {
            ui.0.tab.set(t);
        }
        if let Some(state) = self.settings_state() {
            ui.update(&state);
        }
        ui.fit_window(true);
        ui.0.window.center();
        ui.0.window.orderFront(None);
        // No field takes the focus until the user does.
        ui.0.window.makeFirstResponder(None);
        ui.0.exclude.field.set_focused(false);
        ui.0.network.time.set_focused(false);
        // A background thread publishes live state after a moment, as a
        // feature's hook does: the page must follow.
        if publish {
            let live = crate::appkit::settings_hooks::live_snapshot();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let publisher = crate::appkit::settings_hooks::LivePublisher;
                let mut map = live.network.clone();
                for v in map.values_mut() {
                    v.state = crate::settings_pages::NetworkState::Connected;
                }
                publisher.network(map);
                publisher.rules(None);
            });
        }
        eprintln!("settings-window-number {}", ui.0.window.windowNumber());
        if syntax {
            // The popover's content in a borderless window of its own: a
            // popover doesn't draw in a background app, and the screenshot
            // is of the content (the system draws the popover's arrow).
            let theme = Theme::for_dark(is_dark(MainThreadMarker::from(self)));
            let (view, size) = ui.0.syntax_view(theme);
            // SAFETY: a valid frame, style and backing, as the Settings
            // window's own.
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(MainThreadMarker::from(self)),
                    NSRect::new(NSPoint::new(40.0, 40.0), size),
                    NSWindowStyleMask::Borderless,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            // SAFETY: the window is kept for the life of the process (a
            // measurement run) and never closed.
            unsafe { window.setReleasedWhenClosed(false) };
            window.setContentView(Some(&view));
            window.orderFront(None);
            eprintln!("popover-window-number {}", window.windowNumber());
            std::mem::forget(window);
        }
    }

    /// Stops observing the effective appearance (at termination).
    pub(crate) fn stop_look(&self) {
        let observing = self
            .with_resident(|r| std::mem::take(&mut r.observing_appearance))
            .unwrap_or(false);
        if observing {
            let app = NSApplication::sharedApplication(MainThreadMarker::from(self));
            // SAFETY: the controller was added for this key path in
            // `start_look` and not removed since.
            unsafe { app.removeObserver_forKeyPath(self, appearance_key()) };
        }
    }

    /// Sets the Dock icon (with a Preview build's ribbon) for the current
    /// settings and effective appearance, and the Settings window if it
    /// shows.
    pub(crate) fn refresh_look(&self) {
        let mtm = MainThreadMarker::from(self);
        let Some(settings) = self.with_resident(|r| r.settings.clone()) else {
            return;
        };
        set_dock_tile(
            mtm,
            dock_tile(
                Channel::CURRENT,
                settings.app_icon,
                settings.appearance,
                is_dark(mtm),
            ),
        );
        self.refresh_settings();
    }

    /// Shows the current settings, login item and Full Disk Access in the
    /// Settings window, if it is on screen (a hidden one is brought up to
    /// date when shown).
    pub(crate) fn refresh_settings(&self) {
        let Some(Some(ui)) = self.with_resident(|r| r.settings_ui.clone()) else {
            return;
        };
        // A closed window is brought up to date when shown; one that is only
        // hidden (the app was hidden, the window is behind) follows the live
        // state too, so it is right when it comes back.
        if ui.0.closed.get() {
            return;
        }
        self.sync_login_status();
        if let Some(state) = self.settings_state() {
            ui.update(&state);
            ui.fit_window(false);
        }
    }

    /// Reads the login item's status again (the user may have allowed or
    /// removed it in System Settings) and updates the menu if it changed.
    fn sync_login_status(&self) {
        let fresh = login_item::status();
        let changed = self
            .with_resident(|r| {
                let changed = r.login != fresh;
                if changed {
                    r.login = fresh;
                    r.login_error = None;
                }
                changed
            })
            .unwrap_or(false);
        if changed {
            self.rebuild_menu();
        }
    }

    fn settings_state(&self) -> Option<ViewState> {
        let dark = is_dark(MainThreadMarker::from(self));
        self.with_resident(|r| ViewState {
            settings: r.settings.clone(),
            recording: r.recorder.is_recording().then(|| r.recorder.held()),
            hotkey_error: r.hotkey_error,
            login: login_state(r.login),
            login_error: r.login_error.clone(),
            access: shown_access(r.access()),
            theme: Theme::for_dark(dark),
            live: crate::appkit::settings_hooks::live_snapshot()
                .with_access(shown_access(r.access())),
            now: now_secs(),
            home: home_folder(),
        })
    }

    /// The Settings window's views, built the first time (a measurement
    /// run builds them at launch).
    #[cfg(feature = "measure")]
    fn settings_ui_built(&self) -> Option<SettingsUi> {
        let mtm = MainThreadMarker::from(self);
        let existing = self.with_resident(|r| r.settings_ui.clone())?;
        Some(match existing {
            Some(ui) => ui,
            None => {
                let ui = SettingsUi::new(mtm, self);
                self.with_resident(|r| r.settings_ui = Some(ui.clone()));
                ui
            }
        })
    }

    /// Shows the Settings window, building it the first time.
    pub(crate) fn show_settings(&self) {
        let mtm = MainThreadMarker::from(self);
        let Some(existing) = self.with_resident(|r| r.settings_ui.clone()) else {
            return;
        };
        let (ui, built) = match existing {
            Some(ui) => (ui, false),
            None => {
                let ui = SettingsUi::new(mtm, self);
                self.with_resident(|r| r.settings_ui = Some(ui.clone()));
                (ui, true)
            }
        };
        ui.0.closed.set(false);
        self.sync_login_status();
        if let Some(state) = self.settings_state() {
            ui.update(&state);
        }
        ui.fit_window(built);
        if built {
            ui.0.window.center();
        }
        activate(&NSApplication::sharedApplication(mtm));
        ui.0.window.makeKeyAndOrderFront(None);
        ui.0.window.makeFirstResponder(None);
    }

    /// The Settings window closed: release the icons it decoded.
    pub(super) fn settings_closed(&self) {
        if let Some(Some(ui)) = self.with_resident(|r| r.settings_ui.clone()) {
            ui.0.closed.set(true);
            ui.release_icons();
            ui.0.stop_timer();
        }
    }

    /// The Settings window was resized: the sheet's view follows.
    pub(super) fn settings_resized(&self) {
        if let Some(Some(ui)) = self.with_resident(|r| r.settings_ui.clone()) {
            ui.0.layout_root();
        }
    }

    /// Sends `action` to the hook of the feature that does the work (after
    /// its change was saved), on the main thread. The menu-bar menu's
    /// Rescan Network Folders sends one too.
    pub(crate) fn settings_action(&self, action: SettingsAction) {
        let Some(settings) = self.settings_now() else {
            return;
        };
        let ctx = crate::appkit::settings_hooks::Ctx {
            settings: &settings,
            live: crate::appkit::settings_hooks::LivePublisher,
        };
        crate::appkit::settings_hooks::dispatch(action, &ctx);
    }

    fn emit(&self, action: SettingsAction) {
        self.settings_action(action);
    }

    fn settings_handle(&self) -> Option<SettingsUi> {
        self.with_resident(|r| r.settings_ui.clone()).flatten()
    }

    /// Changes the settings and saves them at once.
    fn change(&self, f: impl FnOnce(&mut Settings)) {
        self.with_resident(|r| {
            f(&mut r.settings);
            r.save_settings();
        });
    }

    fn settings_now(&self) -> Option<Settings> {
        self.with_resident(|r| r.settings.clone())
    }

    /// The network folder the tab shows as selected (the first without a
    /// choice).
    fn selected_network(&self, ui: &SettingsUi) -> Option<NetworkFolder> {
        let settings = self.settings_now()?;
        let key = ui.0.local.borrow().net_sel.clone();
        key.and_then(|k| {
            settings
                .network_folders
                .iter()
                .find(|f| f.key() == k)
                .cloned()
        })
        .or_else(|| settings.network_folders.first().cloned())
    }

    /// Shows tab `tab`, sizing the window for it.
    pub(crate) fn select_tab(&self, tab: SettingsTab) {
        let Some(ui) = self.settings_handle() else {
            return;
        };
        ui.0.tab.set(tab);
        ui.0.local.borrow_mut().callout = None;
        if let Some(p) = ui.0.popover.borrow_mut().take() {
            p.close();
        }
        if let Some(state) = self.settings_state() {
            ui.update(&state);
            ui.fit_window(true);
        }
    }

    /// A button, row, tab or menu item of the 0.7 tabs was used (its
    /// [`tags`] tag says which).
    pub(super) fn settings_pressed(&self, tag: isize) {
        let Some(ui) = self.settings_handle() else {
            return;
        };
        let at = |base: isize, n: isize| (base..base + n).contains(&tag);
        match tag {
            _ if at(tags::TAB, 5) => {
                if let Some(t) = usize::try_from(tag - tags::TAB)
                    .ok()
                    .and_then(SettingsTab::from_index)
                {
                    self.select_tab(t);
                }
            }
            _ if at(tags::ROW, 300) => {
                let n = tag - tags::ROW;
                self.row_picked(&ui, n / 100, usize::try_from(n % 100).unwrap_or(0));
            }
            _ if at(tags::PLUS, 3) => self.plus_pressed(&ui, tag - tags::PLUS),
            _ if at(tags::MINUS, 3) => self.minus_pressed(&ui, tag - tags::MINUS),
            tags::PROFILE_BUTTON => self.show_profile_menu(&ui),
            tags::PATTERN_ADD | tags::PATTERN_FIELD => self.add_pattern(&ui),
            tags::HELP => self.toggle_syntax(&ui),
            tags::SCHEDULE_BUTTON => self.show_schedule_menu(&ui),
            tags::RESCAN_NOW => {
                if let Some(f) = self.selected_network(&ui) {
                    self.emit(SettingsAction::RescanNow(f.key()));
                }
            }
            tags::RESCAN_ALL => self.emit(SettingsAction::RescanAll),
            tags::CHECK_NOW => self.emit(SettingsAction::CheckForUpdatesNow),
            tags::TIME_FIELD => self.commit_time(&ui),
            _ if at(tags::PATTERN_REMOVE, 1000) => {
                let n = usize::try_from(tag - tags::PATTERN_REMOVE).unwrap_or(0);
                let mut removed = None;
                self.change(|s| {
                    if n < s.name_patterns.len() {
                        removed = Some(s.name_patterns.remove(n));
                    }
                });
                if let Some(p) = removed {
                    self.emit(SettingsAction::RemovePattern(p));
                }
                self.refresh_settings();
            }
            _ if at(tags::PROFILE_ITEM, 50) => {
                if let Some(profile) = usize::try_from(tag - tags::PROFILE_ITEM)
                    .ok()
                    .and_then(|n| crate::profiles::PROFILES.get(n))
                {
                    self.change(|s| s.name_patterns = profile.added_to(&s.name_patterns));
                    self.emit(SettingsAction::AddProfile(profile.name));
                    self.refresh_settings();
                }
            }
            _ if at(tags::SCHEDULE_ITEM, 10) => {
                let choice = usize::try_from(tag - tags::SCHEDULE_ITEM)
                    .ok()
                    .and_then(|n| ScheduleChoice::menu().get(n).copied());
                if let (Some(choice), Some(folder)) = (choice, self.selected_network(&ui)) {
                    let time = match folder.schedule {
                        Schedule::DailyAt(t) => t,
                        _ => DEFAULT_TIME,
                    };
                    self.set_schedule(&folder, choice.schedule(time));
                }
            }
            _ => {}
        }
    }

    fn set_schedule(&self, folder: &NetworkFolder, schedule: Schedule) {
        let key = folder.key();
        self.change(|s| {
            for f in &mut s.network_folders {
                if f.key() == key {
                    f.schedule = schedule;
                }
            }
        });
        self.emit(SettingsAction::SetSchedule(key, schedule));
        self.refresh_settings();
    }

    fn row_picked(&self, ui: &SettingsUi, list: isize, n: usize) {
        let Some(settings) = self.settings_now() else {
            return;
        };
        {
            let mut local = ui.0.local.borrow_mut();
            local.callout = None;
            match list {
                0 => local.out_sel = settings.left_out_folders.get(n).cloned(),
                1 => local.back_sel = settings.added_back_folders.get(n).cloned(),
                _ => local.net_sel = settings.network_folders.get(n).map(NetworkFolder::key),
            }
        }
        self.refresh_settings();
    }

    fn plus_pressed(&self, ui: &SettingsUi, list: isize) {
        let mtm = MainThreadMarker::from(self);
        match list {
            0 => {
                let folders = choose_folders(
                    mtm,
                    crate::settings_pages::LEFT_OUT_PICKER_MESSAGE,
                    true,
                    None,
                );
                self.leave_out(ui, folders);
            }
            1 => {
                let folders = choose_folders(
                    mtm,
                    crate::settings_pages::ADDED_BACK_PICKER_MESSAGE,
                    true,
                    None,
                );
                self.add_back_folders(ui, folders);
            }
            _ => self.add_network_folder(ui),
        }
    }

    fn minus_pressed(&self, ui: &SettingsUi, list: isize) {
        match list {
            0 => {
                let Some(path) = ui.0.local.borrow_mut().out_sel.take() else {
                    return;
                };
                self.change(|s| {
                    crate::folder_rules::remove_left_out(
                        &mut s.left_out_folders,
                        &mut s.added_back_folders,
                        &path,
                    );
                });
                self.emit(SettingsAction::SearchFolderAgain(path));
            }
            1 => {
                let Some(path) = ui.0.local.borrow_mut().back_sel.take() else {
                    return;
                };
                self.change(|s| s.added_back_folders.retain(|p| *p != path));
                self.emit(SettingsAction::LeaveFolderOutAgain(path));
            }
            _ => {
                let Some(folder) = self.selected_network(ui) else {
                    return;
                };
                let key = folder.key();
                self.change(|s| s.network_folders.retain(|f| f.key() != key));
                ui.0.local.borrow_mut().net_sel = None;
                self.rebuild_menu();
                self.emit(SettingsAction::RemoveNetworkFolder(key));
            }
        }
        self.refresh_settings();
    }

    fn leave_out(&self, ui: &SettingsUi, folders: Vec<std::path::PathBuf>) {
        let mut added = Vec::new();
        self.change(|s| {
            for f in &folders {
                if crate::folder_rules::add_left_out(&mut s.left_out_folders, f) {
                    added.push(f.clone());
                }
            }
        });
        if let Some(last) = added.last().cloned() {
            let mut local = ui.0.local.borrow_mut();
            local.out_sel = Some(last);
            local.callout = None;
            drop(local);
            self.emit(SettingsAction::LeaveOutFolders(added));
        }
        self.refresh_settings();
    }

    fn add_back_folders(&self, ui: &SettingsUi, folders: Vec<std::path::PathBuf>) {
        use crate::folder_rules::{AddBack, add_back};
        let mut added = Vec::new();
        let mut refusal: Option<String> = None;
        self.change(|s| {
            for f in &folders {
                match add_back(&s.left_out_folders, &mut s.added_back_folders, f) {
                    AddBack::Added => added.push(f.clone()),
                    other => {
                        refusal = refusal
                            .take()
                            .or(super::settings_tabs::refusal_text(other, f));
                    }
                }
            }
        });
        {
            let mut local = ui.0.local.borrow_mut();
            local.callout = refusal;
            if let Some(last) = added.last() {
                local.back_sel = Some(last.clone());
            }
        }
        if !added.is_empty() {
            self.emit(SettingsAction::AddBackFolders(added));
        }
        self.refresh_settings();
    }

    /// Folders were dropped on a list of the Exclude tab.
    pub(super) fn settings_dropped(&self, list: isize, folders: Vec<std::path::PathBuf>) {
        let Some(ui) = self.settings_handle() else {
            return;
        };
        if list == 0 {
            self.leave_out(&ui, folders);
        } else {
            self.add_back_folders(&ui, folders);
        }
    }

    fn add_network_folder(&self, ui: &SettingsUi) {
        let mtm = MainThreadMarker::from(self);
        let chosen = choose_folders(
            mtm,
            crate::settings_pages::NETWORK_PICKER_MESSAGE,
            false,
            Some("/Volumes"),
        );
        let Some(folder) = chosen.first() else {
            return;
        };
        let mounts = std::process::Command::new("/sbin/mount")
            .output()
            .map(|o| crate::network_folder::network_mounts(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or_default();
        let Some(share) = crate::network_folder::share_of(folder, &mounts) else {
            let alert = objc2_app_kit::NSAlert::new(mtm);
            alert.setMessageText(&NSString::from_str(crate::settings_pages::NOT_NETWORK_TEXT));
            alert.runModal();
            return;
        };
        let key = share.key();
        let mut added = false;
        self.change(|s| {
            added = crate::network_folder::add_folder(&mut s.network_folders, share.clone())
        });
        ui.0.local.borrow_mut().net_sel = Some(key);
        if added {
            self.rebuild_menu();
            self.emit(SettingsAction::AddNetworkFolder(share));
        }
        self.refresh_settings();
    }

    fn add_pattern(&self, ui: &SettingsUi) {
        let Some(settings) = self.settings_now() else {
            return;
        };
        let text = ui.0.exclude.field.text().trim().to_owned();
        if !crate::pattern_text::can_add(&text, &settings.name_patterns) {
            return;
        }
        self.change(|s| s.name_patterns.push(text.clone()));
        ui.0.exclude.field.setStringValue(&NSString::from_str(""));
        self.emit(SettingsAction::AddPattern(text));
        self.refresh_settings();
    }

    fn commit_time(&self, ui: &SettingsUi) {
        let Some(folder) = self.selected_network(ui) else {
            return;
        };
        if let Some(t) = TimeOfDay::parse(&ui.0.network.time.text()) {
            if folder.schedule != Schedule::DailyAt(t) {
                self.set_schedule(&folder, Schedule::DailyAt(t));
                return;
            }
        }
        self.refresh_settings();
    }

    /// A character was typed in a field of the 0.7 tabs (its tag says
    /// which): the line under it follows.
    pub(super) fn settings_text_changed(&self, tag: isize) {
        if tag == tags::PATTERN_FIELD {
            self.refresh_settings();
        }
    }

    /// Editing of a field of the 0.7 tabs ended.
    pub(super) fn settings_text_ended(&self, tag: isize) {
        let Some(ui) = self.settings_handle() else {
            return;
        };
        if tag == tags::PATTERN_FIELD {
            ui.0.exclude.field.set_focused(false);
        } else if tag == tags::TIME_FIELD {
            ui.0.network.time.set_focused(false);
            self.commit_time(&ui);
        }
        self.refresh_settings();
    }

    /// The automatic update checks switch was set to `on`.
    pub(super) fn auto_updates_changed(&self, on: bool) {
        self.change(|s| s.automatic_update_checks = on);
        self.emit(SettingsAction::SetAutomaticUpdateChecks(on));
        self.refresh_settings();
    }

    /// Command-`digit` was pressed: whether it chose a tab.
    pub(super) fn settings_tab_digit(&self, digit: char) -> bool {
        match SettingsTab::from_digit(digit) {
            Some(tab) => {
                self.select_tab(tab);
                true
            }
            None => false,
        }
    }

    /// Left or Right was pressed: whether it moved between tabs (a tab has
    /// the focus).
    pub(super) fn settings_tab_arrow(&self, left: bool) -> bool {
        let Some(ui) = self.settings_handle() else {
            return false;
        };
        let focused = ui.0.window.firstResponder();
        let on_tab = focused
            .as_ref()
            .and_then(|r| r.downcast_ref::<ChoiceControl>())
            .is_some_and(|b| (tags::TAB..tags::TAB + 5).contains(&b.tag()));
        if !on_tab {
            return false;
        }
        let tab = ui.0.tab.get();
        let next = if left { tab.previous() } else { tab.next() };
        self.select_tab(next);
        ui.0.window
            .makeFirstResponder(Some(&ui.0.tabs[next.index()].button));
        true
    }

    /// The spinner timer fired: the next step of the turn.
    pub(super) fn settings_spin_tick(&self) {
        let Some(ui) = self.settings_handle() else {
            return;
        };
        ui.0.step.set(ui.0.step.get().wrapping_add(1));
        if let Some(state) = self.settings_state() {
            ui.update(&state);
        }
    }

    fn show_profile_menu(&self, ui: &SettingsUi) {
        let Some(settings) = self.settings_now() else {
            return;
        };
        let mtm = MainThreadMarker::from(self);
        let menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(crate::settings_pages::PROFILE_MENU_LABEL),
        );
        menu.setAutoenablesItems(false);
        menu.setMinimumWidth(360.0);
        let target: &AnyObject = ui.0.target.as_ref();
        for (n, (name, hint, added)) in super::settings_tabs::profile_items(&settings.name_patterns)
            .into_iter()
            .enumerate()
        {
            let title = format!("{name}\u{2003}{hint}");
            menu.addItem(&menu_item(
                mtm,
                &title,
                tags::PROFILE_ITEM + isize::try_from(n).unwrap_or(0),
                target,
                added,
            ));
        }
        pop_up(&menu, ui.0.exclude.profile_button());
    }

    fn show_schedule_menu(&self, ui: &SettingsUi) {
        let Some(folder) = self.selected_network(ui) else {
            return;
        };
        let mtm = MainThreadMarker::from(self);
        let menu = NSMenu::initWithTitle(
            NSMenu::alloc(mtm),
            &NSString::from_str(crate::settings_pages::SCHEDULE_MENU_LABEL),
        );
        menu.setAutoenablesItems(false);
        menu.setMinimumWidth(248.0);
        let target: &AnyObject = ui.0.target.as_ref();
        let current = folder.schedule.choice();
        for (n, choice) in ScheduleChoice::menu().into_iter().enumerate() {
            if choice.separated() {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            menu.addItem(&menu_item(
                mtm,
                &choice.label(),
                tags::SCHEDULE_ITEM + isize::try_from(n).unwrap_or(0),
                target,
                choice == current,
            ));
        }
        pop_up(&menu, ui.0.network.schedule_button());
    }

    fn toggle_syntax(&self, ui: &SettingsUi) {
        if let Some(p) = ui.0.popover.borrow_mut().take() {
            if p.isShown() {
                p.close();
                return;
            }
        }
        let mtm = MainThreadMarker::from(self);
        let theme = Theme::for_dark(is_dark(mtm));
        let (view, size) = ui.0.syntax_view(theme);
        let controller = objc2_app_kit::NSViewController::new(mtm);
        controller.setView(&view);
        let popover = objc2_app_kit::NSPopover::new(mtm);
        popover.setBehavior(objc2_app_kit::NSPopoverBehavior::Transient);
        popover.setContentViewController(Some(&controller));
        popover.setContentSize(size);
        let button = ui.0.exclude.help_button();
        popover.showRelativeToRect_ofView_preferredEdge(
            button.bounds(),
            button,
            objc2_foundation::NSRectEdge::MinY,
        );
        *ui.0.popover.borrow_mut() = Some(popover);
    }

    /// The Launch at Login switch was set to `on`: registers or
    /// unregisters the login item, as the menu-bar menu's item does.
    pub(super) fn login_switched(&self, on: bool) {
        let is_on = self.with_resident(|r| r.login.is_on()).unwrap_or(false);
        if on == is_on {
            self.refresh_settings();
        } else {
            self.toggle_launch_at_login();
        }
    }

    /// The appearance control chose `segment`.
    pub(crate) fn appearance_changed(&self, segment: isize) {
        let Some(mode) = usize::try_from(segment)
            .ok()
            .and_then(|i| AppearanceMode::ALL.into_iter().nth(i))
        else {
            return;
        };
        self.with_resident(|r| {
            r.settings.appearance = mode;
            r.save_settings();
        });
        apply_appearance(MainThreadMarker::from(self), mode);
        self.refresh_look();
    }

    /// The "Your files first" switch was set to `on`: saves it and re-runs
    /// the search in the new order.
    pub(crate) fn your_files_first_changed(&self, on: bool) {
        self.with_resident(|r| {
            r.settings.your_files_first = on;
            r.save_settings();
        });
        self.set_your_files_first(on);
        self.refresh_settings();
    }

    /// The icon pick with `tag` (its index in [`AppIcon::ALL`]) was chosen.
    pub(crate) fn icon_chosen(&self, tag: isize) {
        let Some(icon) = usize::try_from(tag)
            .ok()
            .and_then(|i| AppIcon::ALL.into_iter().nth(i))
        else {
            return;
        };
        self.with_resident(|r| {
            r.settings.app_icon = icon;
            r.save_settings();
        });
        self.refresh_look();
    }

    /// What the summon hotkey's caps did (a click, a key, the focus
    /// leaving), or the registered shortcut pressed while they record.
    pub(crate) fn shortcut_input(&self, input: Input) {
        let Some(output) = self.with_resident(|r| r.recorder.handle(input)) else {
            return;
        };
        match output {
            Output::Nothing => return,
            Output::Beep => {
                NSBeep();
                return;
            }
            Output::Started | Output::Held(_) | Output::Cancelled => {}
            Output::Unchanged => {
                self.with_resident(|r| r.hotkey_error = None);
            }
            Output::Picked(spec) => {
                self.change_hotkey(spec);
                return;
            }
            Output::Refused(refusal) => {
                self.with_resident(|r| r.hotkey_error = Some(refusal));
            }
        }
        self.refresh_settings();
    }

    /// Registers `spec` as the summon hotkey in place of the current one,
    /// saves it and shows it on the menu-bar menu; a shortcut the rules or
    /// macOS refuse leaves the current one working and the reason in the
    /// Settings row.
    fn change_hotkey(&self, spec: HotkeySpec) {
        let changed = self.with_resident(|r| {
            let result = match r.hotkey.as_mut() {
                Some(slot) => apply(slot, spec),
                None => Err(Refusal::NotAccepted(spec)),
            };
            match result {
                Ok(applied) => {
                    r.hotkey_error = None;
                    let save = applied == Applied::Changed || r.settings.hotkey != spec;
                    if save {
                        r.settings.hotkey = spec;
                        r.save_settings();
                    }
                    save
                }
                Err(refusal) => {
                    eprintln!("{APP_NAME}: shortcut {spec} refused: {refusal}");
                    r.hotkey_error = Some(refusal);
                    false
                }
            }
        });
        if changed == Some(true) {
            self.rebuild_menu();
        }
        self.refresh_settings();
    }

    /// "Use Default": the app's default summon hotkey.
    pub(crate) fn reset_hotkey(&self) {
        self.change_hotkey(HotkeySpec::default());
    }
}

/// Sets `NSApp.appearance` for `mode`: none (follow the system), Aqua or
/// Dark Aqua.
fn apply_appearance(mtm: MainThreadMarker, mode: AppearanceMode) {
    let name = match mode {
        AppearanceMode::System => None,
        // SAFETY: the appearance name is an immutable framework constant.
        AppearanceMode::Light => Some(unsafe { NSAppearanceNameAqua }),
        // SAFETY: as above.
        AppearanceMode::Dark => Some(unsafe { NSAppearanceNameDarkAqua }),
    };
    let appearance = name.and_then(NSAppearance::appearanceNamed);
    NSApplication::sharedApplication(mtm).setAppearance(appearance.as_deref());
}

/// Whether the app's effective appearance is dark.
fn is_dark(mtm: MainThreadMarker) -> bool {
    // SAFETY: the appearance names are immutable framework constants.
    let (aqua, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    NSApplication::sharedApplication(mtm)
        .effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[aqua, dark]))
        .is_some_and(|best| best.isEqualToString(dark))
}

/// Sets the Dock icon: the bundle's own, or an embedded image, with the
/// ribbon drawn over it in a release candidate or beta.
fn set_dock_tile(mtm: MainThreadMarker, tile: DockTile) {
    let image = match tile.icon {
        DockIcon::Bundle => None,
        DockIcon::Image { icon, dark } => icon_image(icon, dark, DOCK_IMAGE),
    };
    let image = match (image, tile.ribbon) {
        (Some(image), Some(ribbon)) => with_ribbon(&image, &ribbon, DOCK_IMAGE).or(Some(image)),
        (image, _) => image,
    };
    // SAFETY: AppKit copies what it needs from the image; nothing else
    // mutates it.
    unsafe {
        NSApplication::sharedApplication(mtm).setApplicationIconImage(image.as_deref());
    }
}

/// The embedded image of `icon` (light or `dark` artwork), `size` points
/// square.
fn icon_image(icon: AppIcon, dark: bool, size: f64) -> Option<Retained<NSImage>> {
    let image = decode(icon.png(dark))?;
    image.setSize(NSSize::new(size, size));
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_states_follow_the_menu_s_check_mark() {
        for status in [
            LoginItemStatus::Enabled,
            LoginItemStatus::RequiresApproval,
            LoginItemStatus::NotRegistered,
            LoginItemStatus::NotFound,
            LoginItemStatus::Unavailable,
        ] {
            let row = login_row("Not-Everything", login_state(status), None);
            assert_eq!(row.on, status.is_on(), "{status:?}");
            assert_eq!(
                row.enabled,
                status != LoginItemStatus::Unavailable,
                "{status:?}"
            );
        }
    }

    #[test]
    fn frames_relative_to_a_parent() {
        let parent = Frame::new(32.0, 100.0, 300.0, 200.0);
        assert_eq!(
            relative(Frame::new(40.0, 130.0, 10.0, 20.0), parent),
            Frame::new(8.0, 30.0, 10.0, 20.0)
        );
    }

    #[test]
    fn the_embedded_icons_decode() {
        for icon in AppIcon::ALL {
            for dark in [false, true] {
                let image = decode(icon.png(dark)).expect("a PNG");
                assert!(image.isValid(), "{icon} dark={dark}");
            }
        }
    }
}
