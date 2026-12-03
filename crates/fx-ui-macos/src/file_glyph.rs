//! The interface's line glyphs (the canvas's FileGlyph set): which
//! glyph a result row shows, and every glyph's path.
//!
//! **Choice** ([`FileKind::of`], the owner's choice): a folder
//! shows the Folder glyph; a file whose extension is `xls`, `xlsx`,
//! `numbers` or `csv` the Spreadsheet glyph; one in the search's `pic:`
//! list (`fx_query`'s type macros) the Image glyph; every other file,
//! including the rest of the `doc:` list, the Document glyph. Extensions
//! are compared without regard to ASCII case, and found as the search finds
//! them ([`extension`]). Glyphs are chosen from the name only, never from
//! the file, so nothing is read or downloaded.
//!
//! **Paths** ([`Glyph::path`]): the Components board's SVG paths on a
//! 20-unit grid ([`GRID`]) with y running down, drawn with a 1.5-unit stroke
//! ([`STROKE_WIDTH`]; 2 for the sort chevrons), round caps and round joins,
//! never filled. Arcs are written as cubic Béziers (a quarter circle per
//! curve). `crate::surface` rasterises them into template images; the view
//! tints them `muted`, or `green-ink` on the selected row.

#![forbid(unsafe_code)]

use fx_query::syntax::macros::macro_extensions;

use crate::FixedList;

/// The glyphs' coordinate grid: 20 × 20 units (an SVG `viewBox` of
/// `0 0 20 20`).
pub const GRID: f64 = 20.0;

/// The glyphs' stroke, in grid units.
pub const STROKE_WIDTH: f64 = 1.5;

/// The extensions shown as spreadsheets.
pub const SPREADSHEET_EXTENSIONS: [&str; 4] = ["xls", "xlsx", "numbers", "csv"];

/// The kind of item a result row is, as far as its glyph goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// A folder (packages such as `.app` bundles included).
    Folder,
    /// Any file that is not an image or a spreadsheet.
    Document,
    /// A file in the search's `pic:` list.
    Image,
    /// An `xls`, `xlsx`, `numbers` or `csv` file.
    Spreadsheet,
}

impl FileKind {
    /// Every kind, in the Components board's order.
    pub const ALL: FixedList<FileKind, 4> = FixedList([
        FileKind::Folder,
        FileKind::Document,
        FileKind::Image,
        FileKind::Spreadsheet,
    ]);

    /// The kind of the entry named `name`.
    pub fn of(name: &str, is_folder: bool) -> FileKind {
        if is_folder {
            return FileKind::Folder;
        }
        let ext = extension(name);
        let is = |list: &[&str]| list.iter().any(|e| e.eq_ignore_ascii_case(ext));
        if ext.is_empty() {
            FileKind::Document
        } else if is(&SPREADSHEET_EXTENSIONS) {
            FileKind::Spreadsheet
        } else if is(macro_extensions("pic").unwrap_or_default()) {
            FileKind::Image
        } else {
            FileKind::Document
        }
    }

    /// The kind's name on the Components board.
    pub const fn name(self) -> &'static str {
        match self {
            FileKind::Folder => "Folder",
            FileKind::Document => "Document",
            FileKind::Image => "Image",
            FileKind::Spreadsheet => "Spreadsheet",
        }
    }

    /// The glyph a row of this kind shows.
    pub const fn glyph(self) -> Glyph {
        match self {
            FileKind::Folder => Glyph::Folder,
            FileKind::Document => Glyph::Document,
            FileKind::Image => Glyph::Image,
            FileKind::Spreadsheet => Glyph::Spreadsheet,
        }
    }
}

/// The text after the last `.` of a name, or `""` when there is none or the
/// only `.` starts the name: the rule of the search's `ext:` filter.
pub fn extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[i + 1..],
        _ => "",
    }
}

/// A point on the glyph grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// Rightwards.
    pub x: f64,
    /// Downwards.
    pub y: f64,
}

/// One step of a glyph's path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathOp {
    /// Starts a subpath.
    MoveTo(Point),
    /// A straight line.
    LineTo(Point),
    /// A cubic Bézier: two control points, then the end.
    CubicTo(Point, Point, Point),
    /// Closes the subpath with a line back to its start.
    Close,
}

/// A glyph of the interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Glyph {
    /// A folder (Components board, FileGlyph).
    Folder,
    /// A document.
    Document,
    /// An image.
    Image,
    /// A spreadsheet.
    Spreadsheet,
    /// The lens inside the search field.
    Search,
    /// The ascending sort chevron in a column header.
    SortUp,
    /// The descending sort chevron.
    SortDown,
    /// A folder without the inner line: the Settings lists' folder rows.
    FolderPlain,
    /// The General tab's gear.
    TabGeneral,
    /// The Exclude tab's struck-through circle.
    TabExclude,
    /// The Network tab's globe.
    TabNetwork,
    /// The Appearance tab's half-filled circle.
    TabAppearance,
    /// The Updates tab's two arrows.
    TabUpdates,
    /// Two stacked servers: the Network list's rows.
    Server,
    /// The + of a list's buttons.
    Plus,
    /// The − of a list's buttons.
    Minus,
    /// The × that removes a pattern.
    Close,
}

impl Glyph {
    /// Every glyph.
    pub const ALL: FixedList<Glyph, 17> = FixedList([
        Glyph::Folder,
        Glyph::Document,
        Glyph::Image,
        Glyph::Spreadsheet,
        Glyph::Search,
        Glyph::SortUp,
        Glyph::SortDown,
        Glyph::FolderPlain,
        Glyph::TabGeneral,
        Glyph::TabExclude,
        Glyph::TabNetwork,
        Glyph::TabAppearance,
        Glyph::TabUpdates,
        Glyph::Server,
        Glyph::Plus,
        Glyph::Minus,
        Glyph::Close,
    ]);

    /// The glyph's stroke in grid units: [`STROKE_WIDTH`], or 2 for the
    /// sort chevrons (`.ne-th svg { stroke-width: 2 }`) and the Settings
    /// lists' buttons (`.ne-pm svg`, `.ne-icon-btn svg`, `.ne-popup svg`).
    pub const fn stroke_width(self) -> f64 {
        match self {
            Glyph::SortUp | Glyph::SortDown | Glyph::Plus | Glyph::Minus | Glyph::Close => 2.0,
            _ => STROKE_WIDTH,
        }
    }

    /// The part of the glyph that is filled, as well as stroked: the
    /// Appearance tab's half disc (`fill: currentColor`); empty for the
    /// others.
    pub fn fill_path(self) -> Vec<PathOp> {
        let mut b = PathBuilder::default();
        if self == Glyph::TabAppearance {
            b.svg("M10 3a7 7 0 0 0 0 14z");
        }
        b.ops
    }

    /// The glyph's path on the [`GRID`]. The SVG it transcribes is quoted
    /// for each glyph.
    pub fn path(self) -> Vec<PathOp> {
        let mut b = PathBuilder::default();
        match self {
            Glyph::Folder => {
                // M2.75 5.5a1 1 0 0 1 1-1h3.6l1.6 1.75h7.3a1 1 0 0 1 1 1v8
                // a1 1 0 0 1-1 1H3.75a1 1 0 0 1-1-1z  M2.75 8.25h14.5
                b.move_to(2.75, 5.5)
                    .arc_to(3.75, 4.5, 3.75, 5.5)
                    .line_to(7.35, 4.5)
                    .line_to(8.95, 6.25)
                    .line_to(16.25, 6.25)
                    .arc_to(17.25, 7.25, 16.25, 7.25)
                    .line_to(17.25, 15.25)
                    .arc_to(16.25, 16.25, 16.25, 15.25)
                    .line_to(3.75, 16.25)
                    .arc_to(2.75, 15.25, 3.75, 15.25)
                    .close();
                b.move_to(2.75, 8.25).line_to(17.25, 8.25);
            }
            Glyph::Document => {
                // M5.25 2.75h6l3.5 3.5v11h-9.5z  M11.25 2.75v3.5h3.5
                // M7.75 10.25h4.5M7.75 13.25h4.5
                b.move_to(5.25, 2.75)
                    .line_to(11.25, 2.75)
                    .line_to(14.75, 6.25)
                    .line_to(14.75, 17.25)
                    .line_to(5.25, 17.25)
                    .close();
                b.move_to(11.25, 2.75)
                    .line_to(11.25, 6.25)
                    .line_to(14.75, 6.25);
                b.move_to(7.75, 10.25).line_to(12.25, 10.25);
                b.move_to(7.75, 13.25).line_to(12.25, 13.25);
            }
            Glyph::Image => {
                // <rect x="3" y="3.75" width="14" height="12.5" rx="1.5">
                // <circle cx="7.25" cy="8" r="1.25">
                // M3.5 14.25l3.75-3.5 2.75 2.5 2.25-2 4.25 3.75
                b.rounded_rect(3.0, 3.75, 14.0, 12.5, 1.5);
                b.circle(7.25, 8.0, 1.25);
                b.move_to(3.5, 14.25)
                    .line_to(7.25, 10.75)
                    .line_to(10.0, 13.25)
                    .line_to(12.25, 11.25)
                    .line_to(16.5, 15.0);
            }
            Glyph::Spreadsheet => {
                // <rect x="3.25" y="3" width="13.5" height="14" rx="1.5">
                // M3.25 7.75h13.5M3.25 12.25h13.5M8.25 7.75v9.25
                b.rounded_rect(3.25, 3.0, 13.5, 14.0, 1.5);
                b.move_to(3.25, 7.75).line_to(16.75, 7.75);
                b.move_to(3.25, 12.25).line_to(16.75, 12.25);
                b.move_to(8.25, 7.75).line_to(8.25, 17.0);
            }
            Glyph::Search => {
                // <circle cx="8.75" cy="8.75" r="5.5">  M13 13l4 4
                b.circle(8.75, 8.75, 5.5);
                b.move_to(13.0, 13.0).line_to(17.0, 17.0);
            }
            Glyph::SortUp => {
                // M6 12l4-4 4 4
                b.move_to(6.0, 12.0).line_to(10.0, 8.0).line_to(14.0, 12.0);
            }
            Glyph::SortDown => {
                // M6 8l4 4 4-4
                b.move_to(6.0, 8.0).line_to(10.0, 12.0).line_to(14.0, 8.0);
            }
            // The Settings glyphs are the toolbar board's SVG paths, read
            // by `PathBuilder::svg`.
            Glyph::FolderPlain => {
                b.svg("M2.75 6.25c0-.83.67-1.5 1.5-1.5h3.4l1.6 1.75h6.5c.83 0 1.5.67 1.5 1.5v6.75c0 .83-.67 1.5-1.5 1.5H4.25c-.83 0-1.5-.67-1.5-1.5z");
            }
            Glyph::TabGeneral => {
                b.circle(10.0, 10.0, 2.25);
                b.circle(10.0, 10.0, 4.9);
                b.svg("M10 2.75v2.1M10 15.15v2.1M2.75 10h2.1M15.15 10h2.1M4.87 4.87l1.49 1.49M13.64 13.64l1.49 1.49M4.87 15.13l1.49-1.49M13.64 6.36l1.49-1.49");
            }
            Glyph::TabExclude => {
                b.circle(10.0, 10.0, 7.0);
                b.svg("M5.05 14.95l9.9-9.9");
            }
            Glyph::TabNetwork => {
                b.circle(10.0, 10.0, 7.0);
                b.svg("M3 10h14");
                b.svg("M10 3c1.9 2 2.85 4.35 2.85 7S11.9 15 10 17c-1.9-2-2.85-4.35-2.85-7S8.1 5 10 3z");
            }
            Glyph::TabAppearance => {
                b.circle(10.0, 10.0, 7.0);
                b.svg("M10 3a7 7 0 0 0 0 14z");
            }
            Glyph::TabUpdates => {
                b.svg("M15.25 7.5A5.75 5.75 0 0 0 4.9 6.1");
                b.svg("M4.75 12.5a5.75 5.75 0 0 0 10.35 1.4");
                b.svg("M4.4 3.4v3.1h3.1M15.6 16.6v-3.1h-3.1");
            }
            Glyph::Server => {
                b.rounded_rect(3.25, 3.75, 13.5, 5.0, 1.25);
                b.rounded_rect(3.25, 11.25, 13.5, 5.0, 1.25);
                b.svg("M6 6.25h.01M6 13.75h.01");
            }
            Glyph::Plus => {
                b.svg("M10 5v10M5 10h10");
            }
            Glyph::Minus => {
                b.svg("M5 10h10");
            }
            Glyph::Close => {
                b.svg("M6 6l8 8M14 6l-8 8");
            }
        }
        b.ops
    }
}

/// The control-point distance of a quarter-circle cubic, per unit radius.
const KAPPA: f64 = 0.552_284_749_830_793_4;

/// Builds a path, SVG style.
#[derive(Default)]
struct PathBuilder {
    ops: Vec<PathOp>,
    current: Option<Point>,
}

impl PathBuilder {
    fn move_to(&mut self, x: f64, y: f64) -> &mut Self {
        let p = Point { x, y };
        self.ops.push(PathOp::MoveTo(p));
        self.current = Some(p);
        self
    }

    fn line_to(&mut self, x: f64, y: f64) -> &mut Self {
        let p = Point { x, y };
        self.ops.push(PathOp::LineTo(p));
        self.current = Some(p);
        self
    }

    /// A quarter circle from the current point to (`x`, `y`) about the
    /// centre (`cx`, `cy`).
    fn arc_to(&mut self, x: f64, y: f64, cx: f64, cy: f64) -> &mut Self {
        let start = self.current.expect("an arc follows a point");
        let end = Point { x, y };
        // The tangent at the start points the way the end lies from the
        // centre, and at the end back the way the start lies.
        let c1 = Point {
            x: start.x + KAPPA * (end.x - cx),
            y: start.y + KAPPA * (end.y - cy),
        };
        let c2 = Point {
            x: end.x + KAPPA * (start.x - cx),
            y: end.y + KAPPA * (start.y - cy),
        };
        self.ops.push(PathOp::CubicTo(c1, c2, end));
        self.current = Some(end);
        self
    }

    fn close(&mut self) -> &mut Self {
        self.ops.push(PathOp::Close);
        self
    }

    fn cubic_to(&mut self, c1: Point, c2: Point, end: Point) -> &mut Self {
        self.ops.push(PathOp::CubicTo(c1, c2, end));
        self.current = Some(end);
        self
    }

    /// An SVG elliptical arc (`A rx ry rotation large sweep x y`, rotation
    /// 0) from the current point to (`x`, `y`), as cubic Béziers of at most
    /// a quarter turn each: the centre follows from the end points as the
    /// SVG specification's implementation notes give it.
    fn arc_svg(&mut self, rx: f64, ry: f64, large: bool, sweep: bool, x: f64, y: f64) -> &mut Self {
        let Some(from) = self.current else {
            return self.move_to(x, y);
        };
        let (mut rx, mut ry) = (rx.abs(), ry.abs());
        if rx == 0.0 || ry == 0.0 || (from.x == x && from.y == y) {
            return self.line_to(x, y);
        }
        let (dx, dy) = ((from.x - x) / 2.0, (from.y - y) / 2.0);
        let lambda = dx * dx / (rx * rx) + dy * dy / (ry * ry);
        if lambda > 1.0 {
            let k = lambda.sqrt();
            rx *= k;
            ry *= k;
        }
        let num = rx * rx * ry * ry - rx * rx * dy * dy - ry * ry * dx * dx;
        let den = rx * rx * dy * dy + ry * ry * dx * dx;
        let sign = if large == sweep { -1.0 } else { 1.0 };
        let coef = sign * (num / den).max(0.0).sqrt();
        let (cxp, cyp) = (coef * rx * dy / ry, -coef * ry * dx / rx);
        let (cx, cy) = (cxp + (from.x + x) / 2.0, cyp + (from.y + y) / 2.0);
        let theta1 = ((dy - cyp) / ry).atan2((dx - cxp) / rx);
        let theta2 = ((-dy - cyp) / ry).atan2((-dx - cxp) / rx);
        let mut delta = theta2 - theta1;
        if !sweep && delta > 0.0 {
            delta -= std::f64::consts::TAU;
        } else if sweep && delta < 0.0 {
            delta += std::f64::consts::TAU;
        }
        let pieces = (delta.abs() / std::f64::consts::FRAC_PI_2 - 1e-9)
            .ceil()
            .max(1.0) as usize;
        let step = delta / pieces as f64;
        let alpha = 4.0 / 3.0 * (step / 4.0).tan();
        let at = |t: f64| Point {
            x: cx + rx * t.cos(),
            y: cy + ry * t.sin(),
        };
        let slope = |t: f64| (-rx * t.sin(), ry * t.cos());
        for i in 0..pieces {
            let (a, b) = (theta1 + step * i as f64, theta1 + step * (i + 1) as f64);
            let p0 = at(a);
            let p3 = if i + 1 == pieces {
                Point { x, y }
            } else {
                at(b)
            };
            let (d0, d3) = (slope(a), slope(b));
            let c1 = Point {
                x: p0.x + alpha * d0.0,
                y: p0.y + alpha * d0.1,
            };
            let c2 = Point {
                x: p3.x - alpha * d3.0,
                y: p3.y - alpha * d3.1,
            };
            self.cubic_to(c1, c2, p3);
        }
        self
    }

    /// Appends the SVG path data `d`: the commands `M m L l H h V v C c S
    /// s A a Z z` (the toolbar board's glyphs use no others).
    fn svg(&mut self, d: &str) -> &mut Self {
        let mut tokens = SvgTokens::new(d);
        let mut start = Point { x: 0.0, y: 0.0 };
        let mut last_control: Option<Point> = None;
        let mut cmd = ' ';
        loop {
            if let Some(next) = tokens.command() {
                cmd = next;
            } else if !tokens.more() {
                break;
            }
            let rel = cmd.is_ascii_lowercase();
            let cur = self.current.unwrap_or(Point { x: 0.0, y: 0.0 });
            let abs = |p: Point| {
                if rel {
                    Point {
                        x: cur.x + p.x,
                        y: cur.y + p.y,
                    }
                } else {
                    p
                }
            };
            let mut keep_control = None;
            match cmd.to_ascii_uppercase() {
                'M' => {
                    let p = abs(tokens.point());
                    self.move_to(p.x, p.y);
                    start = p;
                    // Further pairs are lines.
                    cmd = if rel { 'l' } else { 'L' };
                }
                'L' => {
                    let p = abs(tokens.point());
                    self.line_to(p.x, p.y);
                }
                'H' => {
                    let v = tokens.number();
                    let x = if rel { cur.x + v } else { v };
                    self.line_to(x, cur.y);
                }
                'V' => {
                    let v = tokens.number();
                    let y = if rel { cur.y + v } else { v };
                    self.line_to(cur.x, y);
                }
                'C' => {
                    let c1 = abs(tokens.point());
                    let c2 = abs(tokens.point());
                    let end = abs(tokens.point());
                    self.cubic_to(c1, c2, end);
                    keep_control = Some(c2);
                }
                'S' => {
                    let c1 = match last_control {
                        Some(c) => Point {
                            x: 2.0 * cur.x - c.x,
                            y: 2.0 * cur.y - c.y,
                        },
                        None => cur,
                    };
                    let c2 = abs(tokens.point());
                    let end = abs(tokens.point());
                    self.cubic_to(c1, c2, end);
                    keep_control = Some(c2);
                }
                'A' => {
                    let (rx, ry, _rotation) = (tokens.number(), tokens.number(), tokens.number());
                    let (large, sweep) = (tokens.number() != 0.0, tokens.number() != 0.0);
                    let end = abs(tokens.point());
                    self.arc_svg(rx, ry, large, sweep, end.x, end.y);
                }
                'Z' => {
                    self.close();
                    self.current = Some(start);
                    cmd = ' ';
                }
                _ => break,
            }
            last_control = keep_control;
        }
        self
    }

    /// An SVG `<rect>` with `rx`: clockwise from the top edge's left end.
    fn rounded_rect(&mut self, x: f64, y: f64, w: f64, h: f64, r: f64) -> &mut Self {
        let (right, bottom) = (x + w, y + h);
        self.move_to(x + r, y)
            .line_to(right - r, y)
            .arc_to(right, y + r, right - r, y + r)
            .line_to(right, bottom - r)
            .arc_to(right - r, bottom, right - r, bottom - r)
            .line_to(x + r, bottom)
            .arc_to(x, bottom - r, x + r, bottom - r)
            .line_to(x, y + r)
            .arc_to(x + r, y, x + r, y + r)
            .close()
    }

    /// An SVG `<circle>`: clockwise from its rightmost point.
    fn circle(&mut self, cx: f64, cy: f64, r: f64) -> &mut Self {
        self.move_to(cx + r, cy)
            .arc_to(cx, cy + r, cx, cy)
            .arc_to(cx - r, cy, cx, cy)
            .arc_to(cx, cy - r, cx, cy)
            .arc_to(cx + r, cy, cx, cy)
            .close()
    }
}

/// The numbers and commands of SVG path data.
struct SvgTokens<'a> {
    text: &'a [u8],
    at: usize,
}

impl<'a> SvgTokens<'a> {
    fn new(d: &'a str) -> SvgTokens<'a> {
        SvgTokens {
            text: d.as_bytes(),
            at: 0,
        }
    }

    fn skip(&mut self) {
        while self.at < self.text.len() && matches!(self.text[self.at], b' ' | b',' | b'\n' | b'\t')
        {
            self.at += 1;
        }
    }

    /// The next command letter, if the data is at one.
    fn command(&mut self) -> Option<char> {
        self.skip();
        let c = char::from(*self.text.get(self.at)?);
        c.is_ascii_alphabetic().then(|| {
            self.at += 1;
            c
        })
    }

    /// Whether a number follows (an implicit repeat of the command).
    fn more(&mut self) -> bool {
        self.skip();
        self.text
            .get(self.at)
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.'))
    }

    /// The next number: a sign, digits and at most one point; a second
    /// point starts the next number (".67.5").
    fn number(&mut self) -> f64 {
        self.skip();
        let start = self.at;
        if matches!(self.text.get(self.at), Some(b'-' | b'+')) {
            self.at += 1;
        }
        let mut seen_point = false;
        while let Some(&c) = self.text.get(self.at) {
            if c.is_ascii_digit() {
                self.at += 1;
            } else if c == b'.' && !seen_point {
                seen_point = true;
                self.at += 1;
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.text[start..self.at])
            .ok()
            .and_then(|t| t.parse().ok())
            .unwrap_or(0.0)
    }

    fn point(&mut self) -> Point {
        let x = self.number();
        let y = self.number();
        Point { x, y }
    }
}

/// The path as polylines, one per subpath (a closed subpath ends at its
/// start), with curves split until each piece is within about `tolerance`
/// grid units of the curve.
pub fn flatten(ops: &[PathOp], tolerance: f64) -> Vec<Vec<Point>> {
    let mut lines: Vec<Vec<Point>> = Vec::new();
    for op in ops {
        match *op {
            PathOp::MoveTo(p) => lines.push(vec![p]),
            PathOp::LineTo(p) => {
                if let Some(line) = lines.last_mut() {
                    line.push(p);
                }
            }
            PathOp::CubicTo(c1, c2, end) => {
                let Some(line) = lines.last_mut() else {
                    continue;
                };
                let start = *line.last().expect("a subpath has a start");
                // The control polygon's length bounds the curve's; split it
                // so each chord's sagitta stays under the tolerance.
                let hull = dist(start, c1) + dist(c1, c2) + dist(c2, end);
                let steps =
                    ((hull / (8.0 * tolerance.max(1e-6)).sqrt()).ceil() as usize).clamp(1, 256);
                for i in 1..=steps {
                    let t = i as f64 / steps as f64;
                    line.push(cubic_at(start, c1, c2, end, t));
                }
            }
            PathOp::Close => {
                if let Some(line) = lines.last_mut() {
                    let first = line[0];
                    line.push(first);
                }
            }
        }
    }
    lines
}

fn dist(a: Point, b: Point) -> f64 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

fn cubic_at(p0: Point, p1: Point, p2: Point, p3: Point, t: f64) -> Point {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    Point {
        x: a * p0.x + b * p1.x + c * p2.x + d * p3.x,
        y: a * p0.y + b * p1.y + c * p2.y + d * p3.y,
    }
}
