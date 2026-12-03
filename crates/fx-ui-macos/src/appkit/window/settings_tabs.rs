//! The Settings window's Exclude, Network and Updates tabs: their views and
//! where each goes, after the Settings boards.
//!
//! Each tab is a page (a `DropPage` or plain container in the window's sheet)
//! holding the views of its cards; [`ExcludeUi::layout`], [`NetworkUi::layout`]
//! and [`UpdatesUi::layout`] set every view's text, look and frame for the
//! settings and the app's live state ([`PageInput`]) and return nothing:
//! the caller reads the sheet's height from [`layout::Sheet`]. What each row
//! says is [`crate::settings_pages`]; the boxes are
//! [`crate::settings_view::layout`].
//!
//! The lists are rows of [`ChoiceControl`]s (read as rows by VoiceOver),
//! pooled: a list keeps the rows it has made and hides the ones it doesn't
//! need. A list's + and − are push controls in a raised group; the
//! schedule and profile pop-ups are push controls that open an `NSMenu`
//! (macOS draws the menus, which no board can draw).
//!
//! Work in progress: the window doesn't show these views yet (see the
//! report), so nothing here is used.

#![allow(dead_code)]

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityGroupRole, NSAccessibilityListRole, NSAccessibilityRowRole,
    NSImage, NSImageScaling, NSImageView, NSTextAlignment, NSView,
};
use objc2_foundation::{NSRect, NSString};

use super::paint;
use super::settings_controls::{
    ChoiceControl, ChoiceLooks, FlippedView, Look, PushControl, PushLooks, SettingsTarget,
    SurfaceView, SwitchControl, SwitchLooks, TextView, ns_color, ns_rect, tags,
};
use super::settings_widgets::{FieldControl, Spinner, progress_fill};
use super::surfaces::SurfaceCache;
use super::views::hide_from_voiceover;
use crate::file_glyph::Glyph;
use crate::folder_rules::{is_left_out_text, not_inside_text};
use crate::network_folder::ScheduleChoice;
use crate::pattern_text::{draft_meaning, remove_label};
use crate::profiles::PROFILES;
use crate::settings::Settings;
use crate::settings_pages::*;
use crate::settings_view::layout::{self, Frame, Sheet};
use crate::surface::Surface;
use crate::theme::{RADIUS_SM, Rgb, Rgba, Theme, Token, metrics, styles};

// -------------------------------------------------------------------- kit

/// What building and laying out views needs: the main thread, the shared
/// surface images and the theme.
pub(super) struct Kit<'a> {
    pub mtm: MainThreadMarker,
    pub cache: &'a SurfaceCache,
    pub theme: Theme,
}

impl Kit<'_> {
    /// `token`'s colour in the theme.
    pub fn color(&self, token: Token) -> Rgb {
        self.theme.color(token)
    }

    /// `surface` for an element `size` points large.
    pub fn look(&self, surface: Surface, size: (f64, f64)) -> Look {
        let style = surface.style(self.theme);
        if style.needs_image() {
            Look::Surface(self.cache.surface(
                surface,
                self.theme,
                objc2_foundation::NSSize::new(size.0, size.1),
            ))
        } else {
            Look::Flat {
                fill: style.fill,
                border: style.border.map(|b| (b.width, b.color)),
                radius: style.corners.clamped(size.0, size.1).max(),
            }
        }
    }

    /// A flat fill of `token`, `radius` round.
    pub fn flat(&self, token: Token, radius: f64) -> Look {
        Look::Flat {
            fill: Some(Rgba::opaque(self.color(token))),
            border: None,
            radius,
        }
    }

    /// The focus outline's colour.
    pub fn focus(&self) -> Option<Rgba> {
        Some(Rgba::opaque(self.color(Token::GreenInk)))
    }
}

/// `frame` in a view whose frame is `parent`.
fn rel(frame: Frame, parent: Frame) -> Frame {
    Frame::new(
        frame.x - parent.x,
        frame.y - parent.y,
        frame.width,
        frame.height,
    )
}

fn text_in(mtm: MainThreadMarker, parent: &NSView, accessible: bool) -> Retained<TextView> {
    let view = TextView::new(mtm, accessible);
    parent.addSubview(&view);
    view
}

fn glyph_view(mtm: MainThreadMarker, parent: &NSView) -> Retained<NSImageView> {
    let view = NSImageView::new(mtm);
    view.setImageScaling(NSImageScaling::ScaleNone);
    hide_from_voiceover(&view);
    parent.addSubview(&view);
    view
}

fn show_glyph(view: &NSImageView, kit: &Kit, glyph: Glyph, size: f64, tint: Token, frame: Frame) {
    let image: Retained<NSImage> = kit.cache.glyph(glyph, size);
    view.setImage(Some(&image));
    view.setContentTintColor(Some(&ns_color(kit.color(tint))));
    view.setFrame(ns_rect(frame));
}

fn plain_surface(mtm: MainThreadMarker, parent: &NSView) -> Retained<SurfaceView> {
    let view = SurfaceView::new(mtm);
    parent.addSubview(&view);
    view
}

fn set_hidden(views: &[&NSView], hidden: bool) {
    for v in views {
        v.setHidden(hidden);
    }
}

// --------------------------------------------------------------- row text

/// A row's name and caption.
pub(super) struct RowText {
    pub label: Retained<TextView>,
    pub caption: Retained<TextView>,
}

impl RowText {
    pub(super) fn new(mtm: MainThreadMarker, parent: &NSView) -> RowText {
        RowText {
            label: text_in(mtm, parent, true),
            caption: text_in(mtm, parent, true),
        }
    }

    /// Shows the name and caption (an error in `danger-ink`).
    pub(super) fn set(&self, theme: Theme, label: &str, caption: &str, error: bool) {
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
    pub(super) fn caption_height(&self, content_width: f64, control_width: f64) -> f64 {
        self.caption
            .height(layout::row_text_width(content_width, control_width))
    }

    /// Places the name at `text`'s top (indented by `indent`) and the
    /// caption under it.
    pub(super) fn place(&self, text: Frame, caption_height: f64, indent: f64) {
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

    pub(super) fn set_hidden(&self, hidden: bool) {
        set_hidden(&[&self.label, &self.caption], hidden);
    }
}

// ------------------------------------------------------------------- card

/// A card's raised surface and title.
pub(super) struct CardUi {
    panel: Retained<SurfaceView>,
    title: Retained<TextView>,
}

impl CardUi {
    pub(super) fn new(mtm: MainThreadMarker, parent: &NSView) -> CardUi {
        CardUi {
            panel: plain_surface(mtm, parent),
            title: text_in(mtm, parent, true),
        }
    }

    /// Starts the card on `sheet` with `title`; returns it and its content
    /// left edge and width.
    pub(super) fn begin(
        &self,
        kit: &Kit,
        sheet: &mut Sheet,
        title: &str,
    ) -> (layout::Card, f64, f64) {
        self.title.set(
            title,
            &styles::SECTION_TITLE,
            kit.color(Token::Muted),
            NSTextAlignment::Left,
        );
        let mut card = sheet.card();
        self.title.place(card.title());
        let (x, w) = card.content();
        (card, x, w)
    }

    /// Shows the card ended at `frame`.
    pub(super) fn end(&self, kit: &Kit, frame: Frame) {
        self.panel
            .set(frame, kit.look(Surface::Panel, (frame.width, frame.height)));
    }

    pub(super) fn set_hidden(&self, hidden: bool) {
        set_hidden(&[&self.panel, &self.title], hidden);
    }
}

// ----------------------------------------------------------------- button

/// A button (`.btn`) or pop-up button (`.btn.ne-popup`): a raised pill, its
/// label and, for a pop-up, its chevron.
pub(super) struct Button {
    surface: Retained<SurfaceView>,
    pub control: Retained<PushControl>,
    label: Retained<TextView>,
    chevron: Option<Retained<NSImageView>>,
}

impl Button {
    pub(super) fn new(
        kit: &Kit,
        parent: &NSView,
        target: &AnyObject,
        tag: isize,
        popup: bool,
    ) -> Button {
        let mtm = kit.mtm;
        let surface = plain_surface(mtm, parent);
        let control = PushControl::new(
            mtm,
            "",
            surface.clone(),
            target,
            SettingsTarget::pressed_action(),
        );
        control.setTag(tag);
        let label = TextView::new(mtm, false);
        control.addSubview(&label);
        parent.addSubview(&control);
        let chevron = popup.then(|| {
            let v = NSImageView::new(mtm);
            v.setImageScaling(NSImageScaling::ScaleNone);
            hide_from_voiceover(&v);
            control.addSubview(&v);
            v
        });
        Button {
            surface,
            control,
            label,
            chevron,
        }
    }

    /// Sets the title (the pop-up's current choice) and how VoiceOver reads
    /// the button.
    pub(super) fn set_title(&self, kit: &Kit, title: &str, spoken: &str, primary: bool) {
        let tone = if primary {
            Token::OnGreen
        } else {
            Token::InkStrong
        };
        self.label.set(
            title,
            &styles::BUTTON,
            kit.color(tone),
            NSTextAlignment::Center,
        );
        self.control
            .setAccessibilityLabel(Some(&NSString::from_str(spoken)));
    }

    /// The button's size around its title.
    pub(super) fn size(&self) -> (f64, f64) {
        let w = self.label.width();
        if self.chevron.is_some() {
            layout::popup_size(w)
        } else {
            layout::button_size(w)
        }
    }

    /// Shows the button at `frame`, usable or not.
    pub(super) fn place(&self, kit: &Kit, frame: Frame, primary: bool, enabled: bool) {
        let size = (frame.width, frame.height);
        let (rest, down) = if primary {
            (Surface::PrimaryButton, Surface::PrimaryButtonDown)
        } else {
            (Surface::Button, Surface::ButtonDown)
        };
        self.control.setEnabled(enabled);
        self.control.set(
            frame,
            PushLooks {
                rest: kit.look(rest, size),
                down: kit.look(down, size),
                focus: kit.focus(),
                radius: None,
                ..PushLooks::default()
            },
        );
        let w = self.label.width();
        match &self.chevron {
            Some(chevron) => {
                let (text, arrow) = layout::popup_parts(frame, w);
                self.label.place(rel(text, frame));
                show_glyph(
                    chevron,
                    kit,
                    Glyph::SortDown,
                    metrics::POPUP_CHEVRON,
                    Token::Muted,
                    rel(arrow, frame),
                );
            }
            None => self.label.place(rel(layout::button_text(frame), frame)),
        }
        set_hidden(&[&self.surface, &self.control], false);
    }

    pub(super) fn set_hidden(&self, hidden: bool) {
        set_hidden(&[&self.surface, &self.control], hidden);
    }
}

// ------------------------------------------------------------ plus / minus

/// A list's + and − buttons in their raised group.
pub(super) struct PlusMinusUi {
    group: Retained<SurfaceView>,
    holder: Retained<FlippedView>,
    plus: Retained<PushControl>,
    minus: Retained<PushControl>,
    plus_glyph: Retained<NSImageView>,
    minus_glyph: Retained<NSImageView>,
}

impl PlusMinusUi {
    pub(super) fn new(
        kit: &Kit,
        parent: &NSView,
        target: &AnyObject,
        list: isize,
        labels: [&str; 3],
    ) -> PlusMinusUi {
        let mtm = kit.mtm;
        let group = plain_surface(mtm, parent);
        let holder = FlippedView::new(mtm);
        holder.setAccessibilityElement(true);
        // SAFETY: the role is an immutable framework constant.
        holder.setAccessibilityRole(Some(unsafe { NSAccessibilityGroupRole }));
        holder.setAccessibilityLabel(Some(&NSString::from_str(labels[2])));
        parent.addSubview(&holder);
        let button = |tag: isize, label: &str| {
            let control = PushControl::new(
                mtm,
                label,
                SurfaceView::new(mtm),
                target,
                SettingsTarget::pressed_action(),
            );
            control.setTag(tag);
            holder.addSubview(&control);
            control
        };
        let plus = button(tags::PLUS + list, labels[0]);
        let minus = button(tags::MINUS + list, labels[1]);
        PlusMinusUi {
            group,
            plus_glyph: glyph_view(mtm, &plus),
            minus_glyph: glyph_view(mtm, &minus),
            holder,
            plus,
            minus,
        }
    }

    /// Shows the group at (`x`, `top`); returns its frame.
    pub(super) fn place(
        &self,
        kit: &Kit,
        x: f64,
        top: f64,
        plus_enabled: bool,
        minus_enabled: bool,
    ) -> Frame {
        let pm = layout::plus_minus(x, top);
        self.group.set(
            pm.group,
            kit.look(Surface::PlusMinus, (pm.group.width, pm.group.height)),
        );
        self.holder.setFrame(ns_rect(pm.group));
        for (control, glyph, frame, g, enabled) in [
            (
                &self.plus,
                &self.plus_glyph,
                pm.plus,
                Glyph::Plus,
                plus_enabled,
            ),
            (
                &self.minus,
                &self.minus_glyph,
                pm.minus,
                Glyph::Minus,
                minus_enabled,
            ),
        ] {
            let local = rel(frame, pm.group);
            control.setEnabled(enabled);
            control.set(
                local,
                PushLooks {
                    focus: kit.focus(),
                    radius: Some(metrics::PM_BUTTON_RADIUS),
                    hover: kit.flat(Token::Well, metrics::PM_BUTTON_RADIUS),
                    disabled_opacity: Some(0.4),
                    ..PushLooks::default()
                },
            );
            show_glyph(
                glyph,
                kit,
                g,
                metrics::PM_GLYPH,
                Token::InkStrong,
                rel(layout::pm_glyph(frame), frame),
            );
        }
        set_hidden(&[&self.group, &self.holder], false);
        pm.group
    }

    pub(super) fn set_hidden(&self, hidden: bool) {
        set_hidden(&[&self.group, &self.holder], hidden);
    }

    /// Makes both buttons track the pointer (their hover look).
    pub(super) fn hoverable(&self) {
        self.plus.hoverable(None);
        self.minus.hoverable(None);
    }

    pub(super) fn reset_hover(&self) {
        self.plus.reset_hover();
        self.minus.reset_hover();
    }
}

// ------------------------------------------------------------------- list

/// What a list row says at its right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Side {
    /// Nothing.
    None,
    /// Plain text ("182,340 items", "inside Archive").
    Text(String),
    /// A spinner and text ("Rescanning…").
    Spinner(String),
    /// A quiet tag ("Not connected").
    Quiet(String),
    /// A caution tag ("Not answering").
    Caution(String),
}

/// A list row's content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ListItem {
    pub name: String,
    pub path: String,
    pub side: Side,
    pub spoken: String,
}

struct RowUi {
    button: Retained<ChoiceControl>,
    glyph: Retained<NSImageView>,
    name: Retained<TextView>,
    path: Retained<TextView>,
    side: Retained<TextView>,
    tag_surface: Retained<SurfaceView>,
    tag_text: Retained<TextView>,
    spinner: Rc<Spinner>,
}

/// A list: a pressed well with selectable rows.
pub(super) struct ListUi {
    id: isize,
    glyph: Glyph,
    well: Retained<SurfaceView>,
    holder: Retained<FlippedView>,
    empty: Retained<TextView>,
    rows: RefCell<Vec<RowUi>>,
    target: Retained<SettingsTarget>,
}

impl ListUi {
    pub(super) fn new(
        kit: &Kit,
        parent: &NSView,
        target: &Retained<SettingsTarget>,
        id: isize,
        glyph: Glyph,
        label: &str,
    ) -> ListUi {
        let mtm = kit.mtm;
        let well = plain_surface(mtm, parent);
        let holder = FlippedView::new(mtm);
        holder.setAccessibilityElement(true);
        // SAFETY: the role is an immutable framework constant.
        holder.setAccessibilityRole(Some(unsafe { NSAccessibilityListRole }));
        holder.setAccessibilityLabel(Some(&NSString::from_str(label)));
        parent.addSubview(&holder);
        let empty = TextView::new(mtm, true);
        parent.addSubview(&empty);
        ListUi {
            id,
            glyph,
            well,
            holder,
            empty,
            rows: RefCell::new(Vec::new()),
            target: target.clone(),
        }
    }

    fn make_row(&self, kit: &Kit, index: usize) -> RowUi {
        let mtm = kit.mtm;
        let t: &AnyObject = self.target.as_ref();
        let tag = tags::ROW + self.id * 100 + isize::try_from(index).unwrap_or(0);
        let button = ChoiceControl::new(mtm, "", tag, true, t, SettingsTarget::pressed_action());
        // SAFETY: the role is an immutable framework constant.
        button.set_role(unsafe { NSAccessibilityRowRole });
        self.holder.addSubview(&button);
        let name = text_in(mtm, &button, false);
        name.set_truncating(true);
        let path = text_in(mtm, &button, false);
        path.set_truncating(true);
        let side = text_in(mtm, &button, false);
        let tag_surface = plain_surface(mtm, &button);
        let tag_text = text_in(mtm, &button, false);
        let spinner = Spinner::new(mtm);
        button.addSubview(&spinner.view);
        RowUi {
            glyph: glyph_view(mtm, &button),
            button,
            name,
            path,
            side,
            tag_surface,
            tag_text,
            spinner,
        }
    }

    /// Shows the list at (`x`, `top`), `width` wide, with `items` and the
    /// row `selected`; `empty` says so when there are none. Returns its
    /// height.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update(
        &self,
        kit: &Kit,
        x: f64,
        top: f64,
        width: f64,
        items: &[ListItem],
        selected: Option<usize>,
        empty: &str,
        step: usize,
    ) -> f64 {
        let height = layout::list_height(items.len());
        let list = Frame::new(x, top, width, height);
        self.well
            .set(list, kit.look(Surface::ListWell, (width, height)));
        self.holder.setFrame(ns_rect(list));
        self.holder.setHidden(false);
        self.well.setHidden(false);
        {
            let mut rows = self.rows.borrow_mut();
            while rows.len() < items.len() {
                let row = self.make_row(kit, rows.len());
                rows.push(row);
            }
        }
        let rows = self.rows.borrow();
        let frames = layout::list_rows(x, top, width, items.len());
        for (n, row) in rows.iter().enumerate() {
            let Some(item) = items.get(n) else {
                row.button.setHidden(true);
                row.spinner.set(None, Rgb(0), Rgb(0), &[], 0);
                continue;
            };
            let frame = frames[n];
            let on = selected == Some(n);
            self.show_row(kit, row, item, frame, list, on, step);
        }
        if items.is_empty() {
            self.empty.setHidden(false);
            self.empty.set(
                empty,
                &styles::LIST_EMPTY,
                kit.color(Token::Muted),
                NSTextAlignment::Center,
            );
            let line = layout::list_empty_line(list, styles::LIST_EMPTY.line_height);
            self.empty.place(line);
        } else {
            self.empty.setHidden(true);
        }
        height
    }

    #[allow(clippy::too_many_arguments)]
    fn show_row(
        &self,
        kit: &Kit,
        row: &RowUi,
        item: &ListItem,
        frame: Frame,
        list: Frame,
        on: bool,
        step: usize,
    ) {
        let c = |t: Token| kit.color(t);
        row.button.setHidden(false);
        row.button.set_spoken(&item.spoken);
        let local = rel(frame, list);
        row.button.setFrame(ns_rect(local));
        let size = (frame.width, frame.height);
        row.button.set(
            on,
            ChoiceLooks {
                off: Look::None,
                hover: kit.look(Surface::ListRowHover, size),
                on: kit.look(Surface::ListRowSelected, size),
                radius: RADIUS_SM,
                focus: kit.focus(),
            },
        );
        row.name.set(
            &item.name,
            &styles::LIST_NAME,
            c(Token::InkStrong),
            NSTextAlignment::Left,
        );
        row.path.set(
            &item.path,
            &styles::LIST_PATH,
            c(Token::Muted),
            NSTextAlignment::Left,
        );
        // The side first: its size sets where the text column ends.
        let side_text = match &item.side {
            Side::None => None,
            Side::Text(t) | Side::Spinner(t) | Side::Quiet(t) | Side::Caution(t) => Some(t),
        };
        if let Some(text) = side_text {
            let (token, style) = match &item.side {
                Side::Quiet(_) => (Token::Muted, &styles::TAG),
                Side::Caution(_) => (Token::CautionInk, &styles::TAG),
                _ => (Token::Muted, &styles::LIST_SIDE),
            };
            let label = if matches!(item.side, Side::Quiet(_) | Side::Caution(_)) {
                &row.tag_text
            } else {
                &row.side
            };
            label.set(text, style, c(token), NSTextAlignment::Left);
        }
        let tw = side_text.map_or(0.0, |_| match &item.side {
            Side::Quiet(_) | Side::Caution(_) => row.tag_text.width(),
            _ => row.side.width(),
        });
        let side_size = match &item.side {
            Side::None => (0.0, styles::LIST_SIDE.line_height),
            Side::Text(_) => (tw, styles::LIST_SIDE.line_height),
            Side::Spinner(_) => (
                metrics::SPINNER.0 + metrics::LIST_SIDE_GAP + tw,
                styles::LIST_SIDE.line_height,
            ),
            Side::Quiet(_) | Side::Caution(_) => layout::tag_size(tw),
        };
        let parts = layout::list_row_parts(frame, side_size);
        let glyph_tint = if on { Token::GreenInk } else { Token::Muted };
        show_glyph(
            &row.glyph,
            kit,
            self.glyph,
            metrics::GLYPH_SIZE,
            glyph_tint,
            rel(parts.glyph, frame),
        );
        row.name.place(rel(parts.name, frame));
        row.path.place(rel(parts.path, frame));
        set_hidden(&[&row.side, &row.tag_surface, &row.tag_text], true);
        let mut spinner_at = None;
        match &item.side {
            Side::None => {}
            Side::Text(_) => {
                row.side.setHidden(false);
                row.side.place(rel(parts.side, frame));
            }
            Side::Spinner(_) => {
                spinner_at = Some(rel(
                    layout::spinner(parts.side.x, parts.side.y, parts.side.height),
                    frame,
                ));
                row.side.setHidden(false);
                row.side.place(rel(
                    Frame::new(
                        parts.side.x + metrics::SPINNER.0 + metrics::LIST_SIDE_GAP,
                        parts.side.y,
                        tw,
                        parts.side.height,
                    ),
                    frame,
                ));
            }
            Side::Quiet(_) | Side::Caution(_) => {
                let (fill, surface) = if matches!(item.side, Side::Quiet(_)) {
                    (Token::Well, Surface::TagQuiet)
                } else {
                    (Token::CautionWash, Surface::TagCaution)
                };
                let _ = (fill, kit);
                row.tag_surface.setHidden(false);
                row.tag_text.setHidden(false);
                let tag = rel(parts.side, frame);
                row.tag_surface
                    .set(tag, kit.look(surface, (tag.width, tag.height)));
                let [py, px] = layout::TAG_PADDING;
                row.tag_text.place(Frame::new(
                    tag.x + px,
                    tag.y + py,
                    tag.width - 2.0 * px,
                    styles::TAG.line_height,
                ));
            }
        }
        row.spinner.set(
            spinner_at,
            c(Token::Line),
            c(Token::GreenInk),
            &[1.0, 2.0],
            step,
        );
    }

    pub(super) fn set_hidden(&self, hidden: bool) {
        set_hidden(&[&self.well, &self.holder, &self.empty], hidden);
    }

    /// Forgets the rows' hover looks (the window closed).
    pub(super) fn reset_hover(&self) {
        for row in self.rows.borrow().iter() {
            row.button.reset_hover();
        }
    }

    /// Whether any row shows a spinner.
    pub(super) fn spins(&self) -> bool {
        self.rows
            .borrow()
            .iter()
            .any(|r| !r.button.isHidden() && r.spinner.is_shown())
    }

    /// Steps the shown spinners to `step`.
    pub(super) fn step(&self, kit: &Kit, step: usize) {
        for row in self.rows.borrow().iter() {
            if row.spinner.is_shown() {
                row.spinner.set(
                    Some(rel_frame_of(&row.spinner.view)),
                    kit.color(Token::Line),
                    kit.color(Token::GreenInk),
                    &[1.0, 2.0],
                    step,
                );
            }
        }
    }
}

/// A spinner view's current frame as a [`Frame`] in its parent.
fn rel_frame_of(view: &NSView) -> Frame {
    let r: NSRect = view.frame();
    Frame::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

// ---------------------------------------------------------------- exclude

/// A pattern's row in the Names list.
struct PatternRow {
    hover: Retained<SurfaceView>,
    over: Retained<PushControl>,
    text: Retained<TextView>,
    meaning: Retained<TextView>,
    remove: Retained<PushControl>,
    glyph: Retained<NSImageView>,
}

/// What the Exclude tab's lists show: a list and its bar.
struct FolderBlock {
    label: RowText,
    list: ListUi,
    bar: PlusMinusUi,
}

/// The Exclude tab.
pub(super) struct ExcludeUi {
    pub folders_card: CardUi,
    pub names_card: CardUi,
    out: FolderBlock,
    back: FolderBlock,
    rule: Retained<SurfaceView>,
    status_spinner: Rc<Spinner>,
    status: Retained<TextView>,
    callout: Retained<SurfaceView>,
    callout_text: Retained<TextView>,
    note: Retained<TextView>,
    names: RowText,
    profile: Button,
    patterns_well: Retained<SurfaceView>,
    patterns_holder: Retained<FlippedView>,
    pattern_rows: RefCell<Vec<PatternRow>>,
    no_patterns: Retained<TextView>,
    field_well: Retained<SurfaceView>,
    pub field: Retained<FieldControl>,
    add: Button,
    help: Retained<PushControl>,
    help_surface: Retained<SurfaceView>,
    help_mark: Retained<TextView>,
    draft: Retained<TextView>,
    target: Retained<SettingsTarget>,
}

impl ExcludeUi {
    pub(super) fn new(kit: &Kit, page: &NSView, target: &Retained<SettingsTarget>) -> ExcludeUi {
        let mtm = kit.mtm;
        let t: &AnyObject = target.as_ref();
        let folders_card = CardUi::new(mtm, page);
        let block = |list: isize, label: &str, plus: &str, minus: &str, bar: &str| FolderBlock {
            label: RowText::new(mtm, page),
            list: ListUi::new(kit, page, target, list, Glyph::FolderPlain, label),
            bar: PlusMinusUi::new(kit, page, t, list, [plus, minus, bar]),
        };
        let out = block(
            0,
            LEFT_OUT_LIST_LABEL,
            LEFT_OUT_PLUS_LABEL,
            LEFT_OUT_MINUS_LABEL,
            LEFT_OUT_BAR_LABEL,
        );
        let status_spinner = Spinner::new(mtm);
        page.addSubview(&status_spinner.view);
        let status = text_in(mtm, page, true);
        let rule = plain_surface(mtm, page);
        let back = block(
            1,
            ADDED_BACK_LIST_LABEL,
            ADDED_BACK_PLUS_LABEL,
            ADDED_BACK_MINUS_LABEL,
            ADDED_BACK_BAR_LABEL,
        );
        let callout = plain_surface(mtm, page);
        let callout_text = text_in(mtm, page, true);
        let note = text_in(mtm, page, true);
        let names_card = CardUi::new(mtm, page);
        let names = RowText::new(mtm, page);
        let profile = Button::new(kit, page, t, tags::PROFILE_BUTTON, true);
        let patterns_well = plain_surface(mtm, page);
        let patterns_holder = FlippedView::new(mtm);
        patterns_holder.setAccessibilityElement(true);
        // SAFETY: the role is an immutable framework constant.
        patterns_holder.setAccessibilityRole(Some(unsafe { NSAccessibilityListRole }));
        patterns_holder.setAccessibilityLabel(Some(&NSString::from_str(PATTERNS_LABEL)));
        page.addSubview(&patterns_holder);
        let no_patterns = text_in(mtm, page, true);
        let field_well = plain_surface(mtm, page);
        let field = FieldControl::new(
            mtm,
            tags::PATTERN_FIELD,
            PATTERN_FIELD_LABEL,
            field_well.clone(),
        );
        // SAFETY: the target outlives the field (the window keeps both) and
        // implements the text editing delegate methods and `settingsPressed:`.
        unsafe {
            field.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&**target)));
            field.setTarget(Some(t));
            field.setAction(Some(SettingsTarget::pressed_action()));
        }
        page.addSubview(&field);
        let add = Button::new(kit, page, t, tags::PATTERN_ADD, false);
        let help_surface = plain_surface(mtm, page);
        let help = PushControl::new(
            mtm,
            HELP_LABEL,
            help_surface.clone(),
            t,
            SettingsTarget::pressed_action(),
        );
        help.setTag(tags::HELP);
        let help_mark = TextView::new(mtm, false);
        help.addSubview(&help_mark);
        page.addSubview(&help);
        let draft = text_in(mtm, page, true);
        out.bar.hoverable();
        back.bar.hoverable();
        ExcludeUi {
            folders_card,
            names_card,
            out,
            back,
            rule,
            status_spinner,
            status,
            callout,
            callout_text,
            note,
            names,
            profile,
            patterns_well,
            patterns_holder,
            pattern_rows: RefCell::new(Vec::new()),
            no_patterns,
            field_well,
            field,
            add,
            help,
            help_surface,
            help_mark,
            draft,
            target: target.clone(),
        }
    }

    fn pattern_row(&self, kit: &Kit, index: usize) -> PatternRow {
        let mtm = kit.mtm;
        let t: &AnyObject = self.target.as_ref();
        let hover = plain_surface(mtm, &self.patterns_holder);
        let surface = SurfaceView::new(mtm);
        let over = PushControl::new(mtm, "", surface, t, SettingsTarget::pressed_action());
        over.setAccessibilityElement(false);
        self.patterns_holder.addSubview(&over);
        let text = text_in(mtm, &self.patterns_holder, true);
        text.set_truncating(true);
        let meaning = text_in(mtm, &self.patterns_holder, true);
        meaning.set_truncating(true);
        let remove = PushControl::new(
            mtm,
            "",
            SurfaceView::new(mtm),
            t,
            SettingsTarget::pressed_action(),
        );
        remove.setTag(tags::PATTERN_REMOVE + isize::try_from(index).unwrap_or(0));
        self.patterns_holder.addSubview(&remove);
        let glyph = glyph_view(mtm, &remove);
        PatternRow {
            hover,
            over,
            text,
            meaning,
            remove,
            glyph,
        }
    }

    /// Lays the tab out on `sheet`; returns the folder drop zones.
    pub(super) fn layout(
        &self,
        kit: &Kit,
        sheet: &mut Sheet,
        input: &PageInput,
    ) -> Vec<(Frame, isize)> {
        let settings = input.settings;
        let mut zones = Vec::new();
        let theme = kit.theme;

        // Folders.
        let (mut card, cx, cw) = self.folders_card.begin(kit, sheet, FOLDERS_TITLE);
        let out_rows = folder_rows(&settings.left_out_folders, input.home, None);
        let back_rows = folder_rows(
            &settings.added_back_folders,
            input.home,
            Some(&settings.left_out_folders),
        );
        let items = |rows: &[FolderRow]| -> Vec<ListItem> {
            rows.iter()
                .map(|r| ListItem {
                    name: r.name.clone(),
                    path: r.path.clone(),
                    side: if r.side.is_empty() {
                        Side::None
                    } else {
                        Side::Text(r.side.clone())
                    },
                    spoken: r.spoken.clone(),
                })
                .collect()
        };
        let out_sel = input
            .local
            .out_sel
            .as_ref()
            .and_then(|p| settings.left_out_folders.iter().position(|q| q == p));
        let back_sel = input
            .local
            .back_sel
            .as_ref()
            .and_then(|p| settings.added_back_folders.iter().position(|q| q == p));

        let block_top = card.cursor();
        self.out
            .label
            .set(theme, LEFT_OUT_LABEL, LEFT_OUT_CAPTION, false);
        let caption = self.out.label.caption.height(cw);
        let top = card.put(0.0, layout::text_block_height(caption));
        self.out.label.place(
            Frame::new(cx, top, cw, layout::text_block_height(caption)),
            caption,
            0.0,
        );
        let list_top = card.put(metrics::LIST_TOP, layout::list_height(out_rows.len()));
        self.out.list.update(
            kit,
            cx,
            list_top,
            cw,
            &items(&out_rows),
            out_sel,
            LEFT_OUT_EMPTY,
            input.step,
        );
        let bar = layout::list_bar_height(layout::list_bar_height(0.0));
        let bar_top = card.put(metrics::LIST_BAR_TOP, bar);
        let group = self
            .out
            .bar
            .place(kit, cx, bar_top, true, out_sel.is_some());
        match input.live.applying {
            Some(applying) => {
                let text = apply_text(applying);
                self.status.set(
                    &text,
                    &styles::SETTING_NOTE,
                    kit.color(Token::Muted),
                    NSTextAlignment::Left,
                );
                let line = styles::SETTING_NOTE.line_height;
                let x = group.right() + metrics::LIST_BAR_GAP;
                let y = bar_top + (bar - line) / 2.0;
                self.status_spinner.set(
                    Some(layout::spinner(x, y, line)),
                    kit.color(Token::Line),
                    kit.color(Token::GreenInk),
                    &[1.0, 2.0],
                    input.step,
                );
                let tx = x + metrics::SPINNER.0 + metrics::LIST_SIDE_GAP;
                self.status.setHidden(false);
                self.status.place(Frame::new(tx, y, cw - (tx - cx), line));
            }
            None => {
                self.status.setHidden(true);
                self.status_spinner.set(None, Rgb(0), Rgb(0), &[], 0);
            }
        }
        zones.push((Frame::new(cx, block_top, cw, card.cursor() - block_top), 0));

        let (rule, below) = layout::sub_rule(cx, card.cursor(), cw);
        self.rule.set(rule, kit.flat(Token::Line, 0.0));
        card.set_cursor(below);
        let sub_top = card.cursor();
        self.back
            .label
            .set(theme, ADDED_BACK_LABEL, ADDED_BACK_CAPTION, false);
        let caption = self.back.label.caption.height(cw);
        let top = card.put(0.0, layout::text_block_height(caption));
        self.back.label.place(
            Frame::new(cx, top, cw, layout::text_block_height(caption)),
            caption,
            0.0,
        );
        let list_top = card.put(metrics::LIST_TOP, layout::list_height(back_rows.len()));
        self.back.list.update(
            kit,
            cx,
            list_top,
            cw,
            &items(&back_rows),
            back_sel,
            ADDED_BACK_EMPTY,
            input.step,
        );
        let bar_top = card.put(metrics::LIST_BAR_TOP, bar);
        self.back.bar.place(
            kit,
            cx,
            bar_top,
            !settings.left_out_folders.is_empty(),
            back_sel.is_some(),
        );
        zones.push((Frame::new(cx, sub_top, cw, card.cursor() - sub_top), 1));

        match &input.local.callout {
            Some(text) => {
                self.callout_text.set(
                    text,
                    &styles::CALLOUT_INLINE,
                    kit.color(Token::CautionInk),
                    NSTextAlignment::Left,
                );
                let inner = cw - 2.0 * (1.0 + metrics::CALLOUT_INLINE_PADDING[1]);
                let h = self.callout_text.height(inner);
                let top = card.put(metrics::CALLOUT_INLINE_TOP, h + 22.0);
                let (frame, text) = layout::inline_callout(cx, top, cw, h);
                self.callout.set(
                    frame,
                    kit.look(Surface::Callout, (frame.width, frame.height)),
                );
                self.callout_text.place(text);
                set_hidden(&[&self.callout, &self.callout_text], false);
            }
            None => set_hidden(&[&self.callout, &self.callout_text], true),
        }
        self.note.set(
            FOLDERS_NOTE,
            &styles::SETTING_NOTE,
            kit.color(Token::Muted),
            NSTextAlignment::Left,
        );
        let h = self.note.height(cw);
        let top = card.note(h);
        self.note.place(Frame::new(cx, top, cw, h));
        self.folders_card.end(kit, sheet.end(card));

        // Names.
        let (mut card, cx, cw) = self.names_card.begin(kit, sheet, NAMES_TITLE);
        self.names.set(theme, NAMES_LABEL, NAMES_CAPTION, false);
        self.profile
            .set_title(kit, PROFILE_BUTTON, PROFILE_BUTTON, false);
        let (pw, ph) = self.profile.size();
        let caption = self.names.caption_height(cw, pw);
        let row = card.row(layout::text_block_height(caption), (pw, ph));
        self.names.place(row.text, caption, 0.0);
        self.profile.place(kit, row.control, false, true);

        let patterns = &settings.name_patterns;
        self.show_patterns(kit, &mut card, cx, cw, patterns);

        let field_text = self.field.text();
        let add_title = ADD_BUTTON;
        self.add.set_title(kit, add_title, add_title, false);
        let add_size = self.add.size();
        let top = card.put(metrics::ADD_TOP, metrics::FIELD_HEIGHT.max(add_size.1));
        let row = layout::add_row(cx, top, cw, add_size);
        let rest = kit.look(Surface::FieldSmall, (row.field.width, row.field.height));
        let focused = kit.look(
            Surface::FieldSmallFocused,
            (row.field.width, row.field.height),
        );
        self.field_well.set(row.field, rest.clone());
        self.field.set_looks(rest, focused);
        let line = layout::field_text(
            row.field,
            metrics::FIELD_PADDING_X,
            styles::FIELD_TEXT.line_height,
        );
        self.field.setFrame(ns_rect(line));
        self.field.setFont(Some(&paint::font(&styles::FIELD_TEXT)));
        self.field
            .setTextColor(Some(&ns_color(kit.color(Token::InkStrong))));
        self.field
            .setPlaceholderAttributedString(Some(&super::views::styled(
                PATTERN_PLACEHOLDER,
                &styles::FIELD_PLACEHOLDER,
                Token::Muted,
                super::views::Flow::Line(NSTextAlignment::Left),
            )));
        let can_add = crate::pattern_text::can_add(&field_text, patterns);
        self.add.place(kit, row.add, false, can_add);
        self.help_mark.set(
            HELP_MARK,
            &styles::HELP_MARK,
            kit.color(Token::InkStrong),
            NSTextAlignment::Center,
        );
        let hs = (row.help.width, row.help.height);
        self.help.set(
            row.help,
            PushLooks {
                rest: kit.look(Surface::Button, hs),
                down: kit.look(Surface::ButtonDown, hs),
                focus: kit.focus(),
                radius: None,
                ..PushLooks::default()
            },
        );
        let mark = styles::HELP_MARK.line_height;
        self.help_mark.place(Frame::new(
            0.0,
            (row.help.height - mark) / 2.0,
            row.help.width,
            mark,
        ));
        set_hidden(
            &[
                &self.field_well,
                &self.field,
                &self.help,
                &self.help_surface,
            ],
            false,
        );
        match draft_meaning(&field_text, patterns) {
            Some(text) => {
                self.draft.set(
                    &text,
                    &styles::SETTING_NOTE,
                    kit.color(Token::Muted),
                    NSTextAlignment::Left,
                );
                let h = self.draft.height(cw);
                let top = card.put(metrics::DRAFT_TOP, h);
                self.draft.place(Frame::new(cx, top, cw, h));
                self.draft.setHidden(false);
            }
            None => self.draft.setHidden(true),
        }
        self.names_card.end(kit, sheet.end(card));
        zones
    }

    fn show_patterns(
        &self,
        kit: &Kit,
        card: &mut layout::Card,
        cx: f64,
        cw: f64,
        patterns: &[String],
    ) {
        if patterns.is_empty() {
            self.no_patterns.set(
                NO_PATTERNS,
                &styles::SETTING_NOTE,
                kit.color(Token::Muted),
                NSTextAlignment::Left,
            );
            let h = self.no_patterns.height(cw);
            let top = card.note(h);
            self.no_patterns.place(Frame::new(cx, top, cw, h));
            self.no_patterns.setHidden(false);
            set_hidden(&[&self.patterns_well, &self.patterns_holder], true);
            return;
        }
        self.no_patterns.setHidden(true);
        let height = layout::patterns_height(patterns.len());
        let top = card.put(metrics::LIST_TOP, height);
        let list = Frame::new(cx, top, cw, height);
        self.patterns_well
            .set(list, kit.look(Surface::ListWell, (cw, height)));
        self.patterns_holder.setFrame(ns_rect(list));
        set_hidden(&[&self.patterns_well, &self.patterns_holder], false);
        {
            let mut rows = self.pattern_rows.borrow_mut();
            while rows.len() < patterns.len() {
                let row = self.pattern_row(kit, rows.len());
                rows.push(row);
            }
        }
        let frames = layout::pattern_rows(cx, top, cw, patterns.len());
        for (n, row) in self.pattern_rows.borrow().iter().enumerate() {
            let Some(pattern) = patterns.get(n) else {
                set_hidden(
                    &[&row.hover, &row.over, &row.text, &row.meaning, &row.remove],
                    true,
                );
                continue;
            };
            set_hidden(
                &[&row.hover, &row.over, &row.text, &row.meaning, &row.remove],
                false,
            );
            let frame = frames[n];
            let local = rel(frame, list);
            let parts = layout::pattern_parts(frame);
            row.hover.set(local, Look::None);
            row.over.setFrame(ns_rect(local));
            let hover = row.hover.clone();
            let flat = kit.flat(Token::Panel, RADIUS_SM);
            row.over.hoverable(Some(Box::new(move |on| {
                hover.set_look(if on { flat.clone() } else { Look::None });
            })));
            row.text.set(
                pattern,
                &styles::PATTERN_TEXT,
                kit.color(Token::InkStrong),
                NSTextAlignment::Left,
            );
            row.text.place(rel(parts.text, list));
            let meaning = crate::pattern_text::meaning(pattern);
            row.meaning.set(
                &meaning,
                &styles::PATTERN_MEANING,
                kit.color(Token::Muted),
                NSTextAlignment::Left,
            );
            row.meaning.place(rel(parts.meaning, list));
            row.text
                .setAccessibilityLabel(Some(&NSString::from_str(&format!("{pattern}, {meaning}"))));
            row.meaning.setAccessibilityElement(false);
            row.remove
                .setAccessibilityLabel(Some(&NSString::from_str(&remove_label(pattern))));
            let rf = rel(parts.remove, list);
            row.remove.set(
                rf,
                PushLooks {
                    focus: kit.focus(),
                    radius: Some(metrics::PATTERN_REMOVE / 2.0),
                    ..PushLooks::default()
                },
            );
            let icon = metrics::PATTERN_REMOVE_GLYPH;
            show_glyph(
                &row.glyph,
                kit,
                Glyph::Close,
                icon,
                Token::Muted,
                Frame::new(
                    (rf.width - icon) / 2.0,
                    (rf.height - icon) / 2.0,
                    icon,
                    icon,
                ),
            );
        }
    }

    /// Whether anything on the tab spins.
    pub(super) fn spins(&self, input: &PageInput) -> bool {
        input.live.applying.is_some() || self.out.list.spins() || self.back.list.spins()
    }

    pub(super) fn set_hidden(&self, hidden: bool) {
        self.folders_card.set_hidden(hidden);
        self.names_card.set_hidden(hidden);
        for b in [&self.out, &self.back] {
            b.label.set_hidden(hidden);
            b.list.set_hidden(hidden);
            b.bar.set_hidden(hidden);
        }
        let all: [&NSView; 11] = [
            &self.rule,
            &self.status,
            &self.callout,
            &self.callout_text,
            &self.note,
            &self.draft,
            &self.no_patterns,
            &self.patterns_well,
            &self.patterns_holder,
            &self.field_well,
            &self.field,
        ];
        if hidden {
            set_hidden(&all, true);
            set_hidden(&[&self.help, &self.help_surface], true);
            self.names.set_hidden(true);
            self.profile.set_hidden(true);
            self.add.set_hidden(true);
            self.status_spinner.set(None, Rgb(0), Rgb(0), &[], 0);
        } else {
            set_hidden(&[&self.rule, &self.note], false);
            self.names.set_hidden(false);
        }
    }

    /// The Add a Profile button's frame in the page, for the menu.
    pub(super) fn profile_button(&self) -> &PushControl {
        &self.profile.control
    }

    /// The ? button, which the syntax popover points at.
    pub(super) fn help_button(&self) -> &PushControl {
        &self.help
    }

    pub(super) fn reset_hover(&self) {
        self.out.list.reset_hover();
        self.back.list.reset_hover();
        self.out.bar.reset_hover();
        self.back.bar.reset_hover();
    }

    /// Steps the spinners of the lists.
    pub(super) fn step(&self, kit: &Kit, input: &PageInput) {
        self.out.list.step(kit, input.step);
        self.back.list.step(kit, input.step);
        if input.live.applying.is_some() && self.status_spinner.is_shown() {
            let f = rel_frame_of(&self.status_spinner.view);
            self.status_spinner.set(
                Some(f),
                kit.color(Token::Line),
                kit.color(Token::GreenInk),
                &[1.0, 2.0],
                input.step,
            );
        }
    }
}

// ---------------------------------------------------------------- network

/// The Network tab.
pub(super) struct NetworkUi {
    list_card: CardUi,
    share_card: CardUi,
    label: RowText,
    list: ListUi,
    bar: PlusMinusUi,
    rescan_all: Button,
    rescan_label: RowText,
    schedule: Button,
    time_well: Retained<SurfaceView>,
    pub time: Retained<FieldControl>,
    divider: Retained<SurfaceView>,
    status: RowText,
    track: Retained<SurfaceView>,
    fill: Retained<SurfaceView>,
    progress_text: Retained<TextView>,
    rescan_now: Button,
}

impl NetworkUi {
    pub(super) fn new(kit: &Kit, page: &NSView, target: &Retained<SettingsTarget>) -> NetworkUi {
        let mtm = kit.mtm;
        let t: &AnyObject = target.as_ref();
        let list_card = CardUi::new(mtm, page);
        let label = RowText::new(mtm, page);
        let list = ListUi::new(kit, page, target, 2, Glyph::Server, NETWORK_LIST_LABEL);
        let bar = PlusMinusUi::new(
            kit,
            page,
            t,
            2,
            [NETWORK_PLUS_LABEL, NETWORK_MINUS_LABEL, NETWORK_BAR_LABEL],
        );
        bar.hoverable();
        let rescan_all = Button::new(kit, page, t, tags::RESCAN_ALL, false);
        let share_card = CardUi::new(mtm, page);
        let rescan_label = RowText::new(mtm, page);
        let schedule = Button::new(kit, page, t, tags::SCHEDULE_BUTTON, true);
        let time_well = plain_surface(mtm, page);
        let time = FieldControl::new(mtm, tags::TIME_FIELD, TIME_FIELD_LABEL, time_well.clone());
        // SAFETY: as for the pattern field.
        unsafe {
            time.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&**target)));
            time.setTarget(Some(t));
            time.setAction(Some(SettingsTarget::pressed_action()));
        }
        page.addSubview(&time);
        let divider = plain_surface(mtm, page);
        let status = RowText::new(mtm, page);
        let track = plain_surface(mtm, page);
        let fill = plain_surface(mtm, page);
        let progress_text = text_in(mtm, page, true);
        let rescan_now = Button::new(kit, page, t, tags::RESCAN_NOW, false);
        NetworkUi {
            list_card,
            share_card,
            label,
            list,
            bar,
            rescan_all,
            rescan_label,
            schedule,
            time_well,
            time,
            divider,
            status,
            track,
            fill,
            progress_text,
            rescan_now,
        }
    }

    /// Lays the tab out on `sheet`.
    pub(super) fn layout(&self, kit: &Kit, sheet: &mut Sheet, input: &PageInput) {
        let theme = kit.theme;
        let settings = input.settings;
        let folders = &settings.network_folders;
        let selected = input
            .local
            .net_sel
            .as_ref()
            .and_then(|k| folders.iter().position(|f| &f.key() == k))
            .or_else(|| (!folders.is_empty()).then_some(0));
        let rows = network_rows(folders, input.live);
        let items: Vec<ListItem> = rows
            .iter()
            .map(|r| ListItem {
                name: r.name.clone(),
                path: r.path.clone(),
                side: match &r.side {
                    NetworkSide::Items(t) => Side::Text(t.clone()),
                    NetworkSide::Rescanning => Side::Spinner(RESCANNING.to_owned()),
                    NetworkSide::NotAnswering => Side::Caution(NOT_ANSWERING.to_owned()),
                    NetworkSide::NotConnected => Side::Quiet(NOT_CONNECTED.to_owned()),
                },
                spoken: r.spoken.clone(),
            })
            .collect();

        let (mut card, cx, cw) = self.list_card.begin(kit, sheet, NETWORK_TITLE);
        self.label.set(theme, NETWORK_LABEL, NETWORK_CAPTION, false);
        let caption = self.label.caption.height(cw);
        let top = card.put(0.0, layout::text_block_height(caption));
        self.label.place(
            Frame::new(cx, top, cw, layout::text_block_height(caption)),
            caption,
            0.0,
        );
        let list_top = card.put(metrics::LIST_TOP, layout::list_height(items.len()));
        self.list.update(
            kit,
            cx,
            list_top,
            cw,
            &items,
            selected,
            NETWORK_EMPTY,
            input.step,
        );
        self.rescan_all
            .set_title(kit, RESCAN_ALL, RESCAN_ALL, false);
        let (rw, rh) = self.rescan_all.size();
        let bar = layout::list_bar_height(rh);
        let bar_top = card.put(metrics::LIST_BAR_TOP, bar);
        let selected_folder = selected.map(|n| &folders[n]);
        let can_remove = can_remove_network(selected_folder, input.live);
        self.bar
            .place(kit, cx, bar_top + (bar - 28.0) / 2.0, true, can_remove);
        self.rescan_all.place(
            kit,
            Frame::new(cx + cw - rw, bar_top + (bar - rh) / 2.0, rw, rh),
            false,
            can_rescan_all(folders, input.live),
        );
        self.list_card.end(kit, sheet.end(card));

        let Some(folder) = selected_folder else {
            self.share_card.set_hidden(true);
            self.hide_share();
            return;
        };
        let live = input.live.of(folder);
        let status = network_status(folder, &live, input.now, &input.zone);
        let (mut card, _cx, cw) = self.share_card.begin(kit, sheet, &folder.card_title());
        self.share_card.set_hidden(false);

        // The schedule row.
        let choice = folder.schedule.choice();
        let label = choice.label();
        self.rescan_label
            .set(theme, RESCAN_LABEL, RESCAN_CAPTION, false);
        self.schedule.set_title(
            kit,
            &label,
            &format!("{SCHEDULE_MENU_LABEL}: {label}"),
            false,
        );
        let (sw, sh) = self.schedule.size();
        let daily = choice == ScheduleChoice::Daily;
        let controls_w = if daily {
            sw + metrics::ADD_GAP + metrics::TIME_WIDTH
        } else {
            sw
        };
        let caption = self.rescan_label.caption_height(cw, controls_w);
        let row = card.row(
            layout::text_block_height(caption),
            (controls_w, sh.max(metrics::FIELD_HEIGHT)),
        );
        self.rescan_label.place(row.text, caption, 0.0);
        let sy = row.control.y + (row.control.height - sh) / 2.0;
        self.schedule
            .place(kit, Frame::new(row.control.x, sy, sw, sh), false, true);
        if daily {
            let time = match folder.schedule {
                crate::network_folder::Schedule::DailyAt(t) => t.to_string(),
                _ => crate::network_folder::DEFAULT_TIME.to_string(),
            };
            self.time.show_text(&time);
            let field = Frame::new(
                row.control.x + sw + metrics::ADD_GAP,
                row.control.y + (row.control.height - metrics::FIELD_HEIGHT) / 2.0,
                metrics::TIME_WIDTH,
                metrics::FIELD_HEIGHT,
            );
            let rest = kit.look(Surface::FieldSmall, (field.width, field.height));
            let focused = kit.look(Surface::FieldSmallFocused, (field.width, field.height));
            self.time_well.set(field, rest.clone());
            self.time.set_looks(rest, focused);
            self.time.setFrame(ns_rect(layout::field_text(
                field,
                metrics::TIME_PADDING_X,
                styles::TIME_TEXT.line_height,
            )));
            self.time.setFont(Some(&paint::font(&styles::TIME_TEXT)));
            self.time
                .setTextColor(Some(&ns_color(kit.color(Token::InkStrong))));
            set_hidden(&[&self.time_well, &self.time], false);
        } else {
            set_hidden(&[&self.time_well, &self.time], true);
        }

        // The status row.
        self.status
            .set(theme, &status.label, &status.caption, false);
        self.rescan_now
            .set_title(kit, RESCAN_NOW, RESCAN_NOW, false);
        let (bw, bh) = self.rescan_now.size();
        let caption = self.status.caption_height(cw, bw);
        let mut text_h = layout::text_block_height(caption);
        if status.progress.is_some() {
            text_h += layout::PROGRESS_TOP + styles::SETTING_NOTE.line_height;
        }
        let row = card.row(text_h, (bw, bh));
        let divider_frame = row.divider;
        match divider_frame {
            Some(d) => {
                self.divider.set(d, kit.flat(Token::Line, 0.0));
                self.divider.setHidden(false);
            }
            None => self.divider.setHidden(true),
        }
        self.status.place(row.text, caption, 0.0);
        self.rescan_now
            .place(kit, row.control, false, status.can_rescan);
        match &status.progress {
            Some((share, text)) => {
                let top = row.text.y + layout::text_block_height(caption) + layout::PROGRESS_TOP;
                let (track, _, line) = layout::progress(row.text.x, top);
                self.track.set(
                    track,
                    kit.look(Surface::ProgressTrack, (track.width, track.height)),
                );
                let fill_w = (track.width * share).max(0.0);
                if fill_w >= 1.0 {
                    let fill = Frame::new(track.x, track.y, fill_w, track.height);
                    self.fill
                        .set(fill, progress_fill(fill_w, track.height, &[1.0, 2.0]));
                    self.fill.setHidden(false);
                } else {
                    self.fill.setHidden(true);
                }
                self.progress_text.set(
                    text,
                    &styles::SETTING_NOTE,
                    kit.color(Token::Muted),
                    NSTextAlignment::Left,
                );
                let tx = track.x + track.width + metrics::PROGRESS_GAP;
                self.progress_text
                    .place(Frame::new(tx, top, row.text.right() - tx, line));
                set_hidden(&[&self.track, &self.progress_text], false);
            }
            None => set_hidden(&[&self.track, &self.fill, &self.progress_text], true),
        }
        self.share_card.end(kit, sheet.end(card));
    }

    fn hide_share(&self) {
        self.rescan_label.set_hidden(true);
        self.status.set_hidden(true);
        self.schedule.set_hidden(true);
        self.rescan_now.set_hidden(true);
        set_hidden(
            &[
                &self.time_well,
                &self.time,
                &self.divider,
                &self.track,
                &self.fill,
                &self.progress_text,
            ],
            true,
        );
    }

    pub(super) fn set_hidden(&self, hidden: bool) {
        self.list_card.set_hidden(hidden);
        self.share_card.set_hidden(hidden);
        self.label.set_hidden(hidden);
        self.list.set_hidden(hidden);
        self.bar.set_hidden(hidden);
        self.rescan_all.set_hidden(hidden);
        if hidden {
            self.hide_share();
        } else {
            self.rescan_label.set_hidden(false);
            self.status.set_hidden(false);
        }
    }

    /// The schedule pop-up button.
    pub(super) fn schedule_button(&self) -> &PushControl {
        &self.schedule.control
    }

    /// Whether anything on the tab spins.
    pub(super) fn spins(&self) -> bool {
        self.list.spins()
    }

    pub(super) fn step(&self, kit: &Kit, input: &PageInput) {
        self.list.step(kit, input.step);
    }

    pub(super) fn reset_hover(&self) {
        self.list.reset_hover();
        self.bar.reset_hover();
    }
}

// ---------------------------------------------------------------- updates

/// The Updates tab.
pub(super) struct UpdatesUi {
    card: CardUi,
    auto: RowText,
    pub auto_switch: Retained<SwitchControl>,
    divider: Retained<SurfaceView>,
    status: RowText,
    spinner: Rc<Spinner>,
    check: Button,
    note: Retained<TextView>,
    footnote: Retained<TextView>,
}

impl UpdatesUi {
    pub(super) fn new(kit: &Kit, page: &NSView, target: &Retained<SettingsTarget>) -> UpdatesUi {
        let mtm = kit.mtm;
        let t: &AnyObject = target.as_ref();
        let card = CardUi::new(mtm, page);
        let auto = RowText::new(mtm, page);
        let auto_switch =
            SwitchControl::new(mtm, AUTO_LABEL, t, SettingsTarget::auto_updates_action());
        page.addSubview(&auto_switch);
        let divider = plain_surface(mtm, page);
        let status = RowText::new(mtm, page);
        let spinner = Spinner::new(mtm);
        page.addSubview(&spinner.view);
        let check = Button::new(kit, page, t, tags::CHECK_NOW, false);
        UpdatesUi {
            card,
            auto,
            auto_switch,
            divider,
            status,
            spinner,
            check,
            note: text_in(mtm, page, true),
            footnote: text_in(mtm, page, true),
        }
    }

    /// Lays the tab out on `sheet`; `looks` draws the switch.
    pub(super) fn layout(
        &self,
        kit: &Kit,
        sheet: &mut Sheet,
        input: &PageInput,
        looks: SwitchLooks,
        footnote: &str,
    ) {
        let theme = kit.theme;
        let auto = input.settings.automatic_update_checks;
        let (mut card, cx, cw) = self.card.begin(kit, sheet, UPDATES_TITLE);
        let (sw, sh) = layout::SWITCH_SIZE;
        self.auto.set(theme, AUTO_LABEL, AUTO_CAPTION, false);
        let caption = self.auto.caption_height(cw, sw);
        let row = card.row(layout::text_block_height(caption), (sw, sh));
        self.auto.place(row.text, caption, 0.0);
        self.auto_switch.setFrame(ns_rect(row.control));
        self.auto_switch.set(auto, true, looks);

        let row_state = updates_row(
            input.app_name,
            input.version,
            auto,
            &input.live.updates,
            input.now,
            &input.zone,
        );
        self.status
            .set(theme, &row_state.title, &row_state.caption, false);
        self.check.set_title(kit, CHECK_NOW, CHECK_NOW, false);
        let (bw, bh) = self.check.size();
        let caption = self.status.caption_height(cw, bw);
        let row = card.row(layout::text_block_height(caption), (bw, bh));
        if let Some(d) = row.divider {
            self.divider.set(d, kit.flat(Token::Line, 0.0));
        }
        let indent = if row_state.checking {
            metrics::SPINNER.0 + layout::SPINNER_TEXT_GAP
        } else {
            0.0
        };
        self.status.place(row.text, caption, indent);
        self.spinner.set(
            row_state.checking.then(|| {
                layout::spinner(row.text.x, row.text.y, styles::SETTING_LABEL.line_height)
            }),
            kit.color(Token::Line),
            kit.color(Token::GreenInk),
            &[1.0, 2.0],
            input.step,
        );
        self.check
            .place(kit, row.control, false, row_state.can_check);
        self.note.set(
            UPDATES_NOTE,
            &styles::SETTING_NOTE,
            kit.color(Token::Muted),
            NSTextAlignment::Left,
        );
        let h = self.note.height(cw);
        let top = card.note(h);
        self.note.place(Frame::new(cx, top, cw, h));
        self.card.end(kit, sheet.end(card));
        self.footnote.set(
            footnote,
            &styles::FOOTNOTE,
            kit.color(Token::Muted),
            NSTextAlignment::Center,
        );
        self.footnote.place(sheet.footnote());
    }

    pub(super) fn set_hidden(&self, hidden: bool) {
        self.card.set_hidden(hidden);
        self.auto.set_hidden(hidden);
        self.status.set_hidden(hidden);
        self.check.set_hidden(hidden);
        set_hidden(
            &[&self.auto_switch, &self.divider, &self.note, &self.footnote],
            hidden,
        );
        if hidden {
            self.spinner.set(None, Rgb(0), Rgb(0), &[], 0);
        }
    }

    pub(super) fn spins(&self) -> bool {
        self.spinner.is_shown()
    }

    pub(super) fn step(&self, kit: &Kit, step: usize) {
        if self.spinner.is_shown() {
            self.spinner.set(
                Some(rel_frame_of(&self.spinner.view)),
                kit.color(Token::Line),
                kit.color(Token::GreenInk),
                &[1.0, 2.0],
                step,
            );
        }
    }
}

// ------------------------------------------------------------------ input

/// What the tabs' layout reads besides the settings.
pub(super) struct PageInput<'a> {
    pub settings: &'a Settings,
    pub live: &'a SettingsLive,
    pub local: &'a Local,
    pub home: Option<&'a Path>,
    pub now: i64,
    pub zone: &'a dyn Fn(i64) -> i32,
    pub step: usize,
    pub app_name: &'a str,
    pub version: &'a str,
}

/// The window's own state: what is selected and what it says in a callout.
#[derive(Default)]
pub(super) struct Local {
    pub out_sel: Option<std::path::PathBuf>,
    pub back_sel: Option<std::path::PathBuf>,
    pub net_sel: Option<crate::network_folder::NetworkKey>,
    /// The line under the second list ("isn't inside a left-out folder").
    pub callout: Option<String>,
}

/// The text of the callout for an added-back folder that was refused.
pub(super) fn refusal_text(outcome: crate::folder_rules::AddBack, folder: &Path) -> Option<String> {
    use crate::folder_rules::AddBack;
    match outcome {
        AddBack::NotInsideLeftOut => Some(not_inside_text(folder)),
        AddBack::IsLeftOut => Some(is_left_out_text(folder)),
        AddBack::Added | AddBack::AlreadyThere => None,
    }
}

/// The profile menu's items: name, the patterns hint and whether all are
/// in the list.
pub(super) fn profile_items(patterns: &[String]) -> Vec<(&'static str, String, bool)> {
    PROFILES
        .iter()
        .map(|p| (p.name, p.hint(), p.is_added(patterns)))
        .collect()
}
