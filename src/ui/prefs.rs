//! Settings window in the style of macOS System Settings: sidebar with colored icon tiles,
//! grouped cards, switches, segmented controls, sliders, steppers. Every change is written to
//! settings.ini right away and applied through `reload(true)`.
//!
//! Immediate mode: each paint builds a display list (anti-aliased shapes painted straight into
//! the pixel buffer, GDI text on top) plus the hit regions the mouse handlers use.
//! Same reentrancy rule as ui.rs: no message-sending Win32 call while PREFS is borrowed.
use super::*;

const W: i32 = 860; // DIPs
const H: i32 = 640;
const SIDEBAR: i32 = 220;
const TITLE: i32 = 52;
const ROW: i32 = 44;
const PAD: i32 = 28;

/// (Fluent icon, German, English, tile color)
const PAGES: [(&str, &str, &str, u32); 4] = [
    ("\u{E713}", "Allgemein", "General", 0x8E8E93),
    ("\u{E790}", "Darstellung", "Appearance", 0x0A84FF),
    ("\u{E8D2}", "Fenster & Schrift", "Window & Text", 0xBF5AF2),
    ("\u{E8B7}", "Index", "Index", 0xFF9F0A),
];
const FONTS: [&str; 9] = ["Segoe UI", "Segoe UI Variable Display", "Segoe UI Variable Text", "Bahnschrift", "Calibri", "Arial", "Verdana", "Cascadia Code", "Consolas"];
const LANGUAGES: [(&str, &str, &str); 3] = [("auto", "Automatisch", "Automatic"), ("de", "Deutsch", "Deutsch"), ("en", "English", "English")];
const CORNERS: [(&str, &str, &str); 3] = [("round", "Rund", "Round"), ("small", "Klein", "Small"), ("square", "Eckig", "Square")];

const F_BODY: usize = 0;
const F_SMALL: usize = 1;
const F_HEAD: usize = 2;
const F_ICON: usize = 3;
const F_GLYPH: usize = 4;
const F_CAPTION: usize = 5;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Page(usize),
    Close,
    Minimize,
    Toggle(&'static str),
    Autostart(win::Autostart),
    Set(&'static str, &'static str),
    Popup(&'static str),
    Slider { key: &'static str, min: i32, max: i32, x0: i32, x1: i32 },
    Step { key: &'static str, delta: i32, min: i32, max: i32 },
    Field(&'static str),
    Hotkey,
    AddFolder,
    RemoveFolder(usize),
    Rebuild,
    OpenFile,
    Update,
}

struct Prefs {
    dpi: u32,
    page: usize,
    scroll: i32,
    content_h: i32,
    hits: Vec<(RECT, Hit)>,
    hover: Option<Hit>,
    /// Slider being dragged and its live value; written to the file on release.
    drag: Option<(Hit, i32)>,
    field: Option<(&'static str, Input)>,
    recording: bool,
    backdrop: bool,
    fonts: [HFONT; 6],
}

thread_local! {
    static PREFS: RefCell<Option<Prefs>> = const { RefCell::new(None) };
    static HWND_: Cell<HWND> = Cell::new(HWND::default());
}

pub fn is_open() -> bool {
    hwnd().is_some()
}

fn hwnd() -> Option<HWND> {
    let h = HWND_.get();
    (!h.is_invalid()).then_some(h)
}
fn with_prefs<R>(f: impl FnOnce(&mut Prefs) -> R) -> Option<R> {
    PREFS.with(|p| p.borrow_mut().as_mut().map(f))
}

fn make_fonts(dpi: u32) -> [HFONT; 6] {
    let f = |px: i32, weight: i32, face: &str| unsafe {
        CreateFontW(-sc(px, dpi), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, &HSTRING::from(face))
    };
    [f(14, 400, "Segoe UI"), f(12, 400, "Segoe UI"), f(15, 600, "Segoe UI"), f(13, 400, "Segoe Fluent Icons"), f(8, 400, "Segoe Fluent Icons"), f(10, 400, "Segoe Fluent Icons")]
}
fn delete_fonts(fonts: &[HFONT; 6]) {
    for f in fonts {
        unsafe {
            let _ = DeleteObject((*f).into());
        }
    }
}

/// Opens the window, or brings it to the front.
pub fn open() {
    unsafe {
        if let Some(h) = hwnd() {
            let _ = ShowWindow(h, SW_RESTORE);
            let _ = SetForegroundWindow(h);
            return;
        }
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let class = w!("SpotlitePrefs");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: TRAY_ICON.get(),
            ..Default::default()
        };
        RegisterClassW(&wc); // fails harmlessly when already registered
        let title = HSTRING::from(with(|s| s.tr("Spotlite Settings", "Spotlite Einstellungen")));
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let Ok(h) = CreateWindowExW(WS_EX_APPWINDOW, class, &title, style, 0, 0, 100, 100, None, None, Some(hinst), None) else { return };
        HWND_.set(h);
        let dpi = GetDpiForWindow(h);
        PREFS.with(|p| {
            *p.borrow_mut() = Some(Prefs {
                dpi,
                page: 0,
                scroll: 0,
                content_h: 0,
                hits: Vec::new(),
                hover: None,
                drag: None,
                field: None,
                recording: false,
                backdrop: false,
                fonts: make_fonts(dpi),
            })
        });
        restyle();
        let _ = SetWindowPos(h, None, 0, 0, sc(W, dpi), sc(H, dpi), SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED);
        win::place_on_cursor_monitor(h, 12);
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetForegroundWindow(h);
    }
}

/// Follows theme / material changes (called from `apply()`).
pub fn restyle() {
    let Some(h) = hwnd() else { return };
    let (sep, dark, solid) = with(|s| (s.theme.sep, s.theme.dark, s.cfg.material == "solid"));
    let backdrop = win::style_window(h, sep, "round", dark, if solid { "solid" } else { "mica" });
    with_prefs(|p| p.backdrop = backdrop);
    invalidate();
}

pub fn invalidate() {
    if let Some(h) = hwnd() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

// ---------- values ----------

fn num_of(c: &Settings, key: &str) -> i32 {
    match key {
        "opacity" => c.opacity as i32,
        "glass_opacity" => c.glass_opacity as i32,
        "width" => c.width,
        "position" => c.position,
        "max_results" => c.max_results as i32,
        "font_size" => c.font_size,
        "query_font_size" => c.query_font_size,
        "max_depth" => c.index.max_depth as i32,
        "reindex_minutes" => c.reindex_minutes as i32,
        _ => 0,
    }
}

fn flag_of(c: &Settings, key: &str) -> bool {
    match key {
        "glass_prismatic" => c.glass_prismatic,
        "show_paths" => c.show_paths,
        "calculator" => c.calculator,
        "suggestions" => c.suggestions,
        "auto_update" => c.auto_update,
        "include_hidden" => c.index.include_hidden,
        "respect_gitignore" => c.index.respect_gitignore,
        _ => false,
    }
}

fn text_of(c: &Settings, key: &str) -> String {
    match key {
        "exclude" => c.index.exclude.join("; "),
        _ => String::new(),
    }
}

/// (value, label) choices for popup buttons; the current value is always included.
fn popup_options(c: &Settings, key: &str, de: bool) -> Vec<(String, String)> {
    let pick = |d: &str, e: &str| if de { d.to_string() } else { e.to_string() };
    match key {
        "theme" => THEMES.iter().map(|t| (t.0.to_string(), pick(t.1, t.2))).collect(),
        "web_search" => {
            let mut v: Vec<_> = ENGINES.iter().map(|e| (e.0.to_string(), pick(e.1, e.2))).collect();
            if !ENGINES.iter().any(|e| e.0.eq_ignore_ascii_case(&c.web_search)) {
                v.insert(0, (c.web_search.clone(), pick("Eigene URL", "Custom URL")));
            }
            v
        }
        "font" => {
            let mut v: Vec<_> = FONTS.iter().map(|f| (f.to_string(), f.to_string())).collect();
            if !FONTS.contains(&c.font.as_str()) {
                v.insert(0, (c.font.clone(), c.font.clone()));
            }
            v
        }
        _ => Vec::new(),
    }
}

fn popup_current(c: &Settings, key: &str) -> String {
    match key {
        "theme" => c.theme.clone(),
        "web_search" => c.web_search.clone(),
        "font" => c.font.clone(),
        _ => String::new(),
    }
}

/// Names a key press the way `parse_hotkey` reads it, or None if it can't be a hotkey.
fn hotkey_name(vk: VIRTUAL_KEY, ctrl: bool, alt: bool, shift: bool, win: bool) -> Option<String> {
    let fkey = (VK_F1.0..=VK_F24.0).contains(&vk.0);
    let key = match vk.0 {
        0x20 => "Space".to_string(),
        0x30..=0x39 | 0x41..=0x5A => (vk.0 as u8 as char).to_string(),
        _ if fkey => format!("F{}", vk.0 - VK_F1.0 + 1),
        _ => return None,
    };
    let mods: Vec<&str> = [(ctrl, "Ctrl"), (alt, "Alt"), (shift, "Shift"), (win, "Win")].iter().filter(|m| m.0).map(|m| m.1).collect();
    if mods.is_empty() && !fkey {
        return None; // a bare letter would swallow normal typing everywhere
    }
    Some(mods.into_iter().chain([key.as_str()]).collect::<Vec<_>>().join("+"))
}

// ---------- drawing ----------

#[derive(Clone, Copy)]
struct Pal {
    sidebar: COLORREF,
    content: COLORREF,
    card: COLORREF,
    control: COLORREF,
    raised: COLORREF,
    sep: COLORREF,
    text: COLORREF,
    dim: COLORREF,
    accent: COLORREF,
}

fn palette(t: &Theme, accent: COLORREF) -> Pal {
    let card = if t.dark { blend(t.bg, t.text, 0.07) } else { rgb(255, 255, 255) };
    Pal {
        sidebar: t.bg, // the one color finish() turns translucent
        content: if t.dark { blend(t.bg, rgb(0, 0, 0), 0.25) } else { blend(t.bg, t.text, 0.03) },
        card,
        control: blend(card, t.text, if t.dark { 0.12 } else { 0.07 }),
        raised: if t.dark { blend(card, t.text, 0.3) } else { rgb(255, 255, 255) },
        sep: blend(card, t.text, 0.12),
        text: t.text,
        dim: t.dim,
        accent,
    }
}

struct Txt {
    font: usize,
    color: COLORREF,
    s: String,
    r: RECT,
    flags: DRAW_TEXT_FORMAT,
    clip: Option<RECT>,
}

enum Ctl {
    Toggle(&'static str, bool),
    Autostart(bool, win::Autostart),
    Segmented(&'static str, Vec<(&'static str, String)>, String),
    Popup(&'static str, String),
    Slider { key: &'static str, min: i32, max: i32, value: i32, unit: &'static str },
    Stepper { key: &'static str, min: i32, max: i32, step: i32, value: i32, unit: &'static str },
    Accents(String),
    Hotkey(String, bool),
    Field(&'static str, String),
    Button(String, Hit),
    Remove(usize),
    None,
}

/// One paint: display list + hit regions, built top to bottom.
struct Ui<'a> {
    dc: HDC,
    dpi: u32,
    fonts: &'a [HFONT; 6],
    pal: Pal,
    shapes: Vec<Shape>,
    texts: Vec<Txt>,
    hits: Vec<(RECT, Hit)>,
    clip: Option<RECT>,
    x0: i32,
    x1: i32,
    y: i32,
    drag: Option<(Hit, i32)>,
    field: Option<&'a (&'static str, Input)>,
    recording: bool,
    hover: Option<Hit>,
    de: bool,
}

impl Ui<'_> {
    fn d(&self, v: i32) -> i32 {
        sc(v, self.dpi)
    }
    fn tr(&self, en: &str, de: &str) -> String {
        if self.de { de } else { en }.to_string()
    }
    fn rect(&mut self, r: RECT, radius: i32, color: COLORREF) {
        self.shape([r.left as f32, r.top as f32, r.right as f32, r.bottom as f32], radius as f32, color, 1.0);
    }
    fn shape(&mut self, r: [f32; 4], radius: f32, color: COLORREF, alpha: f32) {
        self.shapes.push(Shape { r, radius, color, alpha, clip: self.clip });
    }
    fn circle(&mut self, cx: f32, cy: f32, dia: f32, color: COLORREF, alpha: f32) {
        self.shape([cx - dia / 2.0, cy - dia / 2.0, cx + dia / 2.0, cy + dia / 2.0], dia / 2.0, color, alpha);
    }
    fn text(&mut self, font: usize, color: COLORREF, s: impl Into<String>, r: RECT, flags: DRAW_TEXT_FORMAT) {
        self.texts.push(Txt { font, color, s: s.into(), r, flags, clip: self.clip });
    }
    fn hit(&mut self, r: RECT, h: Hit) {
        let r = match self.clip {
            Some(c) => RECT { left: r.left.max(c.left), top: r.top.max(c.top), right: r.right.min(c.right), bottom: r.bottom.min(c.bottom) },
            None => r,
        };
        if r.left < r.right && r.top < r.bottom {
            self.hits.push((r, h));
        }
    }
    fn measure(&self, font: usize, s: &str) -> i32 {
        let mut size = SIZE::default();
        unsafe {
            let old = SelectObject(self.dc, self.fonts[font].into());
            let _ = GetTextExtentPoint32W(self.dc, &wide(s), &mut size);
            SelectObject(self.dc, old);
        }
        size.cx
    }

    fn header(&mut self, s: &str) {
        let (x0, x1, y, d22) = (self.x0, self.x1, self.y, self.d(22));
        self.text(F_SMALL, self.pal.dim, s, RECT { left: x0 + self.d(4), top: y, right: x1, bottom: y + d22 }, DT_VCENTER);
        self.y += d22 + self.d(2);
    }

    fn card(&mut self, rows: Vec<(String, Ctl)>) {
        let (x0, x1, top, row) = (self.x0, self.x1, self.y, self.d(ROW));
        let n = rows.len() as i32;
        self.rect(RECT { left: x0, top, right: x1, bottom: top + n * row }, self.d(10), self.pal.card);
        for (i, (label, ctl)) in rows.into_iter().enumerate() {
            let rt = top + i as i32 * row;
            let r = RECT { left: x0, top: rt, right: x1, bottom: rt + row };
            if i as i32 + 1 < n {
                let line = RECT { left: x0 + self.d(16), top: r.bottom - 1, right: x1, bottom: r.bottom };
                self.rect(line, 0, self.pal.sep);
            }
            let left = self.control(&ctl, r);
            let color = if matches!(ctl, Ctl::None) && label.starts_with('+') { self.pal.accent } else { self.pal.text };
            let lr = RECT { left: x0 + self.d(16), top: rt, right: left - self.d(12), bottom: rt + row };
            self.text(F_BODY, color, label, lr, DT_VCENTER | DT_END_ELLIPSIS);
        }
        self.y = top + n * row;
    }

    /// Space below a card, with an optional footnote.
    fn end(&mut self, note: Option<String>) {
        self.y += self.d(6);
        if let Some(n) = note {
            let r = RECT { left: self.x0 + self.d(4), top: self.y, right: self.x1, bottom: self.y + self.d(32) };
            self.text(F_SMALL, self.pal.dim, n, r, DT_WORDBREAK);
            self.y += self.d(34);
        }
        self.y += self.d(16);
    }

    /// Draws a right-aligned control in row `r`; returns its left edge.
    fn control(&mut self, ctl: &Ctl, r: RECT) -> i32 {
        let right = r.right - self.d(16);
        let cy = (r.top + r.bottom) as f32 / 2.0;
        let dpi = self.dpi;
        let d = |v: i32| sc(v, dpi);
        let p = self.pal;
        let box_at = |left: i32, width: i32, height: i32| RECT { left, top: (cy - height as f32 / 2.0) as i32, right: left + width, bottom: (cy + height as f32 / 2.0) as i32 };
        match ctl {
            Ctl::None => right,
            Ctl::Toggle(_, on) | Ctl::Autostart(on, _) => {
                let b = box_at(right - d(40), d(40), d(24));
                self.rect(b, b.bottom - b.top, if *on { p.accent } else { blend(p.card, p.text, 0.22) });
                let kx = if *on { b.right - d(12) } else { b.left + d(12) } as f32;
                self.circle(kx, cy + 1.0, d(20) as f32, rgb(0, 0, 0), 0.18); // knob shadow
                self.circle(kx, cy, d(20) as f32, rgb(255, 255, 255), 1.0);
                let h = match ctl {
                    Ctl::Toggle(k, _) => Hit::Toggle(k),
                    Ctl::Autostart(_, mode) => Hit::Autostart(*mode),
                    _ => unreachable!(),
                };
                self.hit(b, h);
                b.left
            }
            Ctl::Segmented(key, options, current) => {
                let widths: Vec<i32> = options.iter().map(|o| self.measure(F_BODY, &o.1) + d(26)).collect();
                let total: i32 = widths.iter().sum::<i32>() + d(4);
                let b = box_at(right - total, total, d(28));
                self.rect(b, d(8), p.control);
                let mut x = b.left + d(2);
                for ((value, label), w) in options.iter().zip(widths) {
                    let seg = RECT { left: x, top: b.top + d(2), right: x + w, bottom: b.bottom - d(2) };
                    if value == current {
                        self.shape([seg.left as f32, seg.top as f32 + 1.0, seg.right as f32, seg.bottom as f32 + 1.0], d(6) as f32, rgb(0, 0, 0), 0.12);
                        self.rect(seg, d(6), p.raised);
                    }
                    self.text(F_BODY, p.text, label.clone(), seg, DT_CENTER | DT_VCENTER);
                    self.hit(seg, Hit::Set(key, value));
                    x += w;
                }
                b.left
            }
            Ctl::Popup(key, label) => {
                let w = self.measure(F_BODY, label) + d(42);
                let b = box_at(right - w, w, d(28));
                self.rect(b, d(8), p.control);
                self.text(F_BODY, p.text, label.clone(), RECT { left: b.left + d(12), right: b.right - d(24), ..b }, DT_VCENTER | DT_END_ELLIPSIS);
                self.text(F_GLYPH, p.dim, "\u{E70D}", RECT { left: b.right - d(24), right: b.right - d(8), ..b }, DT_CENTER | DT_VCENTER);
                self.hit(b, Hit::Popup(key));
                b.left
            }
            Ctl::Slider { key, min, max, value, unit } => {
                let (tw, vw) = (d(200), d(52));
                let (x0, x1) = (right - vw - d(10) - tw, right - vw - d(10));
                let h = Hit::Slider { key, min: *min, max: *max, x0, x1 };
                let v = match self.drag {
                    Some((Hit::Slider { key: k, .. }, v)) if k == *key => v,
                    _ => *value,
                };
                let t = (v - min) as f32 / (max - min).max(1) as f32;
                let kx = x0 as f32 + t * (x1 - x0) as f32;
                self.shape([x0 as f32, cy - d(2) as f32, x1 as f32, cy + d(2) as f32], d(2) as f32, blend(p.card, p.text, 0.18), 1.0);
                self.shape([x0 as f32, cy - d(2) as f32, kx, cy + d(2) as f32], d(2) as f32, p.accent, 1.0);
                self.circle(kx, cy + 1.0, d(22) as f32, rgb(0, 0, 0), 0.22);
                self.circle(kx, cy, d(20) as f32, rgb(255, 255, 255), 1.0);
                self.text(F_BODY, p.dim, format!("{v} {unit}"), RECT { left: right - vw, top: r.top, right, bottom: r.bottom }, DT_RIGHT | DT_VCENTER);
                self.hit(RECT { left: x0 - d(12), top: r.top, right: x1 + d(12), bottom: r.bottom }, h);
                x0 - d(12)
            }
            Ctl::Stepper { key, min, max, step, value, unit } => {
                let label = if unit.is_empty() { value.to_string() } else { format!("{value} {unit}") };
                let vw = self.measure(F_BODY, &label).max(d(24)) + d(16);
                let bw = d(28);
                let plus = box_at(right - bw, bw, bw);
                let val = RECT { left: plus.left - vw, right: plus.left, ..plus };
                let minus = RECT { left: val.left - bw, right: val.left, ..plus };
                for (b, glyph, delta) in [(minus, "\u{E738}", -step), (plus, "\u{E710}", *step)] {
                    let enabled = if delta < 0 { value > min } else { value < max };
                    self.rect(b, bw, p.control);
                    self.text(F_GLYPH, if enabled { p.text } else { p.dim }, glyph, b, DT_CENTER | DT_VCENTER);
                    if enabled {
                        self.hit(b, Hit::Step { key, delta, min: *min, max: *max });
                    }
                }
                self.text(F_BODY, p.text, label, val, DT_CENTER | DT_VCENTER);
                minus.left
            }
            Ctl::Accents(current) => {
                let (dia, gap) = (d(20), d(10));
                let mut x = right - ACCENTS.len() as i32 * (dia + gap) + gap;
                let left = x;
                for a in ACCENTS.iter() {
                    let cx = (x + dia / 2) as f32;
                    let c = accent_for(a.0);
                    if *current == a.0 {
                        self.circle(cx, cy, (dia + d(8)) as f32, c, 1.0);
                        self.circle(cx, cy, (dia + d(4)) as f32, p.card, 1.0);
                    }
                    self.circle(cx, cy, dia as f32, c, 1.0);
                    if a.0 == "system" {
                        self.circle(cx, cy, d(6) as f32, on(c), 1.0); // marks "follow Windows"
                    }
                    self.hit(RECT { left: x - gap / 2, top: r.top, right: x + dia + gap / 2, bottom: r.bottom }, Hit::Set("accent", a.0));
                    x += dia + gap;
                }
                left
            }
            Ctl::Hotkey(label, ok) => {
                let shown = if self.recording { self.tr("Press keys…", "Tasten drücken…") } else { label.replace('+', " + ") };
                let w = (self.measure(F_BODY, &shown) + d(28)).max(d(130));
                let b = box_at(right - w, w, d(30));
                if self.recording {
                    self.rect(RECT { left: b.left - d(3), top: b.top - d(3), right: b.right + d(3), bottom: b.bottom + d(3) }, d(10), blend(p.accent, p.card, 0.5));
                }
                self.rect(b, d(8), p.control);
                let color = if self.recording { p.accent } else if *ok { p.text } else { rgb(255, 69, 58) };
                self.text(F_BODY, color, shown, b, DT_CENTER | DT_VCENTER);
                self.hit(b, Hit::Hotkey);
                b.left
            }
            Ctl::Field(key, value) => {
                let b = box_at(right - d(280), d(280), d(30));
                let editing = self.field.filter(|f| f.0 == *key);
                let ring = if editing.is_some() { p.accent } else { p.sep };
                let grow = if editing.is_some() { d(2) } else { 1 };
                self.rect(RECT { left: b.left - grow, top: b.top - grow, right: b.right + grow, bottom: b.bottom + grow }, d(8) + grow, ring);
                self.rect(b, d(8), if self.pal.card == rgb(255, 255, 255) { p.card } else { blend(p.card, p.text, 0.05) });
                let inner = RECT { left: b.left + d(10), right: b.right - d(10), ..b };
                match editing {
                    Some((_, input)) => {
                        let s = input.string();
                        let caret_x = self.measure(F_BODY, &input.text[..input.caret].iter().collect::<String>());
                        let shift = (caret_x - (inner.right - inner.left)).max(0);
                        let (lo, hi) = input.selection();
                        if lo < hi {
                            let sx = self.measure(F_BODY, &input.text[..lo].iter().collect::<String>());
                            let ex = self.measure(F_BODY, &input.text[..hi].iter().collect::<String>());
                            let sel = RECT { left: (inner.left + sx - shift).max(inner.left), top: b.top + d(6), right: (inner.left + ex - shift).min(inner.right), bottom: b.bottom - d(6) };
                            self.rect(sel, 0, blend(p.accent, p.card, 0.6));
                        }
                        let old = self.clip.replace(inner);
                        self.text(F_BODY, p.text, s, RECT { left: inner.left - shift, right: inner.right + d(2000), ..inner }, DT_VCENTER);
                        self.clip = old;
                        let cx = inner.left + caret_x - shift;
                        self.rect(RECT { left: cx, top: b.top + d(7), right: cx + d(2).max(2) / 2 + 1, bottom: b.bottom - d(7) }, 0, p.accent);
                    }
                    None => self.text(F_BODY, p.text, value.clone(), inner, DT_VCENTER | DT_END_ELLIPSIS),
                }
                self.hit(b, Hit::Field(key));
                b.left
            }
            Ctl::Button(label, h) => {
                let w = self.measure(F_BODY, label) + d(32);
                let b = box_at(right - w, w, d(28));
                self.shape([b.left as f32, b.top as f32 + 1.0, b.right as f32, b.bottom as f32 + 1.0], d(8) as f32, rgb(0, 0, 0), 0.1);
                self.rect(b, d(8), p.raised);
                self.text(F_BODY, p.text, label.clone(), b, DT_CENTER | DT_VCENTER);
                self.hit(b, *h);
                b.left
            }
            Ctl::Remove(i) => {
                let dia = d(20);
                let b = box_at(right - dia, dia, dia);
                self.circle((b.left + dia / 2) as f32, cy, dia as f32, rgb(255, 69, 58), 1.0);
                self.text(F_GLYPH, rgb(255, 255, 255), "\u{E738}", b, DT_CENTER | DT_VCENTER);
                self.hit(b, Hit::RemoveFolder(*i));
                b.left
            }
        }
    }
}

struct MainInfo {
    cfg: Settings,
    theme: Theme,
    accent: COLORREF,
    de: bool,
    hotkey_ok: bool,
    items: usize,
    building: bool,
}

fn build(u: &mut Ui, m: &MainInfo, page: usize, w: i32, h: i32, scroll: i32) -> i32 {
    let dpi = u.dpi;
    let d = |v: i32| sc(v, dpi);
    let p = u.pal;
    let c = &m.cfg;
    let tr = |en: &str, de: &str| if m.de { de.to_string() } else { en.to_string() };
    // Window: translucent sidebar, solid content.
    u.rect(RECT { left: 0, top: 0, right: w, bottom: h }, 0, p.content);
    u.rect(RECT { left: 0, top: 0, right: d(SIDEBAR), bottom: h }, 0, p.sidebar);
    u.rect(RECT { left: d(SIDEBAR), top: 0, right: d(SIDEBAR) + 1, bottom: h }, 0, blend(p.sidebar, p.text, 0.12));

    // Windows 11 caption buttons: minimize, maximize (disabled, fixed size), close.
    let (bw, bh) = (d(46), d(32));
    for (i, glyph, hit) in [(2, "\u{E921}", Some(Hit::Minimize)), (1, "\u{E922}", None), (0, "\u{E8BB}", Some(Hit::Close))] {
        let r = RECT { left: w - (i + 1) * bw, top: 0, right: w - i * bw, bottom: bh };
        let hovered = hit.is_some() && u.hover == hit;
        let close = hit == Some(Hit::Close);
        if hovered {
            u.rect(r, 0, if close { rgb(196, 43, 28) } else { blend(p.content, p.text, 0.08) });
        }
        let color = match (hit, hovered && close) {
            (None, _) => blend(p.content, p.text, 0.35),
            (_, true) => rgb(255, 255, 255),
            _ => p.text,
        };
        u.text(F_CAPTION, color, glyph, r, DT_CENTER | DT_VCENTER);
        if let Some(hit) = hit {
            u.hit(r, hit);
        }
    }

    // Sidebar
    for (i, (glyph, de, en, color)) in PAGES.iter().enumerate() {
        let top = d(TITLE + 4) + i as i32 * d(34);
        let r = RECT { left: d(10), top, right: d(SIDEBAR - 10), bottom: top + d(30) };
        let selected = i == page;
        if selected {
            u.rect(r, d(7), p.accent);
        } else if u.hover == Some(Hit::Page(i)) {
            u.rect(r, d(7), blend(p.sidebar, p.text, 0.08));
        }
        let tile = RECT { left: r.left + d(6), top: top + d(4), right: r.left + d(28), bottom: top + d(26) };
        u.rect(tile, d(6), hex(*color));
        u.text(F_ICON, rgb(255, 255, 255), *glyph, tile, DT_CENTER | DT_VCENTER);
        let label = if m.de { *de } else { *en };
        u.text(F_BODY, if selected { on(p.accent) } else { p.text }, label, RECT { left: r.left + d(38), ..r }, DT_VCENTER | DT_END_ELLIPSIS);
        u.hit(r, Hit::Page(i));
    }

    // Toolbar title over the content.
    let title = if m.de { PAGES[page].1 } else { PAGES[page].2 };
    u.text(F_HEAD, p.text, title, RECT { left: d(SIDEBAR + PAD), top: 0, right: w - d(PAD), bottom: d(TITLE) }, DT_VCENTER);

    u.clip = Some(RECT { left: d(SIDEBAR) + 1, top: d(TITLE), right: w, bottom: h });
    u.x0 = d(SIDEBAR + PAD);
    u.x1 = w - d(PAD);
    u.y = d(TITLE + 4) - scroll;
    let start = u.y;
    let seg = |opts: &[(&'static str, &'static str, &'static str)]| opts.iter().map(|o| (o.0, tr(o.2, o.1))).collect::<Vec<_>>();
    let popup_label = |key: &str| {
        let cur = popup_current(c, key);
        popup_options(c, key, m.de).into_iter().find(|o| o.0.eq_ignore_ascii_case(&cur)).map(|o| o.1).unwrap_or(cur)
    };
    match page {
        0 => {
            u.card(vec![
                (tr("Keyboard shortcut", "Tastenkürzel"), Ctl::Hotkey(c.hotkey.clone(), m.hotkey_ok)),
                (tr("Language", "Sprache"), Ctl::Segmented("language", seg(&LANGUAGES), c.language.clone())),
            ]);
            let note = if m.hotkey_ok {
                tr("Click the shortcut and press the new combination. Esc cancels.", "Klicke auf das Tastenkürzel und drücke die neue Kombination. Esc bricht ab.")
            } else {
                tr("This shortcut is taken by another program. Choose another one.", "Dieses Tastenkürzel ist von einem anderen Programm belegt. Wähle ein anderes.")
            };
            u.end(Some(note));
            use win::Autostart::{Off, Search, Tray};
            let startup = win::autostart();
            let enabled = startup != Off;
            let mut rows = vec![
                (tr("Start with Windows", "Mit Windows starten"), Ctl::Autostart(enabled, if enabled { Off } else { Tray })),
            ];
            if enabled {
                let open = startup == Search;
                rows.push((tr("Open search at sign-in", "Suchleiste bei Anmeldung öffnen"), Ctl::Autostart(open, if open { Tray } else { Search })));
            }
            u.card(rows);
            u.end(None);
            u.card(vec![
                (tr("Web search", "Websuche"), Ctl::Popup("web_search", popup_label("web_search"))),
                (tr("Calculator", "Taschenrechner"), Ctl::Toggle("calculator", c.calculator)),
                (tr("Suggestions when empty", "Vorschläge bei leerer Suche"), Ctl::Toggle("suggestions", c.suggestions)),
            ]);
            u.end(Some(tr("Type a formula like 12*(3+4). Commands: Lock, Sleep, Restart, Shut down, Empty Recycle Bin.", "Rechnen: 12*(3+4). Befehle: Sperren, Energie sparen, Neu starten, Herunterfahren, Papierkorb leeren.")));
            u.card(vec![(tr("Settings file", "Einstellungsdatei"), Ctl::Button(tr("Open in editor", "Im Editor öffnen"), Hit::OpenFile))]);
            u.end(None);
            use crate::update::{CURRENT, Status};
            let (label, note) = match crate::update::status() {
                Status::Idle => (format!("Spotlite {CURRENT}"), None),
                Status::Checking => (tr("Checking for updates…", "Suche nach Updates…"), None),
                Status::UpToDate => (format!("Spotlite {CURRENT} – {}", tr("up to date", "aktuell")), None),
                Status::Downloading(v) => (format!("{} {v}…", tr("Downloading", "Lade")), None),
                Status::Installed(v) => (format!("{v} {}", tr("installed, restarting…", "installiert, startet neu…")), None),
                Status::Failed(e) => (tr("Update failed", "Update fehlgeschlagen"), Some(e)),
            };
            u.card(vec![
                (tr("Install updates automatically", "Updates automatisch installieren"), Ctl::Toggle("auto_update", c.auto_update)),
                (label, Ctl::Button(tr("Check now", "Jetzt suchen"), Hit::Update)),
            ]);
            u.end(Some(note.unwrap_or_else(|| tr("Updates come from the GitHub releases of diffsource/spotlite and are checked against GitHub's SHA-256 checksum.", "Updates kommen aus den GitHub-Releases von diffsource/spotlite und werden mit der SHA-256-Prüfsumme von GitHub geprüft."))));
        }
        1 => {
            let liquid = c.material == "liquid";
            let mut rows = vec![
                (tr("Theme", "Design"), Ctl::Popup("theme", popup_label("theme"))),
                (tr("Accent color", "Akzentfarbe"), Ctl::Accents(c.accent.clone())),
                (tr("Material", "Material"), Ctl::Segmented("material", seg(&MATERIALS), c.material.clone())),
            ];
            if c.material != "solid" {
                let (key, value) = if liquid { ("glass_opacity", c.glass_opacity) } else { ("opacity", c.opacity) };
                rows.push((tr("Tint", "Tönung"), Ctl::Slider { key, min: 0, max: 100, value: value as i32, unit: "%" }));
            }
            if liquid {
                rows.push((tr("Prismatic glass", "Prismenglas"), Ctl::Toggle("glass_prismatic", c.glass_prismatic)));
            }
            rows.push((tr("Corners", "Ecken"), Ctl::Segmented("corners", seg(&CORNERS), c.corners.clone())));
            u.card(rows);
            let note = match c.material.as_str() {
                "liquid" if c.glass_prismatic => tr("Prismatic glass splits light into color fringes and reflects the backdrop along the edges.", "Prismenglas spaltet das Licht in Farbsäume auf und spiegelt den Hintergrund entlang der Kanten."),
                "liquid" => tr("Liquid Glass: the background is bent like through a lens at the edges, with a lit rim. Less tint = clearer.", "Liquid Glass: Der Hintergrund wird am Rand wie durch eine Linse gebrochen, mit Glanzkante. Weniger Tönung = klarer."),
                "mica" => tr("Mica takes its tint from your wallpaper.", "Mica übernimmt die Tönung vom Hintergrundbild."),
                "solid" => tr("No transparency; fastest on old graphics cards.", "Ohne Transparenz; am schnellsten auf alten Grafikkarten."),
                _ => tr("Frosted glass blurs whatever is behind the window.", "Milchglas zeichnet alles hinter dem Fenster weich."),
            };
            u.end(Some(note));
        }
        2 => {
            u.card(vec![
                (tr("Width", "Breite"), Ctl::Slider { key: "width", min: 480, max: 1200, value: c.width, unit: "px" }),
                (tr("Distance from top", "Abstand von oben"), Ctl::Slider { key: "position", min: 0, max: 60, value: c.position, unit: "%" }),
                (tr("Results", "Treffer"), Ctl::Stepper { key: "max_results", min: 1, max: 20, step: 1, value: c.max_results as i32, unit: "" }),
                (tr("Show folder paths", "Ordnerpfade anzeigen"), Ctl::Toggle("show_paths", c.show_paths)),
            ]);
            u.end(None);
            u.card(vec![
                (tr("Font", "Schriftart"), Ctl::Popup("font", c.font.clone())),
                (tr("Text size", "Schriftgröße"), Ctl::Stepper { key: "font_size", min: 9, max: 30, step: 1, value: c.font_size, unit: "pt" }),
                (tr("Search field size", "Suchfeld-Schriftgröße"), Ctl::Stepper { key: "query_font_size", min: 12, max: 48, step: 2, value: c.query_font_size, unit: "pt" }),
            ]);
            u.end(None);
        }
        _ => {
            u.header(&tr("Additional folders", "Zusätzliche Ordner"));
            let mut rows: Vec<(String, Ctl)> = c.index.extra_folders.iter().enumerate().map(|(i, f)| (f.display().to_string(), Ctl::Remove(i))).collect();
            rows.push((tr("+  Add folder…", "+  Ordner hinzufügen…"), Ctl::None));
            let add_top = u.y + (rows.len() as i32 - 1) * d(ROW);
            u.card(rows);
            u.hit(RECT { left: u.x0, top: add_top, right: u.x1, bottom: add_top + d(ROW) }, Hit::AddFolder);
            u.end(Some(tr("Desktop, Documents, Downloads, Pictures, Music, Videos and OneDrive are always included.", "Desktop, Dokumente, Downloads, Bilder, Musik, Videos und OneDrive sind immer dabei.")));
            u.card(vec![
                (tr("Skip folders named", "Ordner überspringen"), Ctl::Field("exclude", text_of(c, "exclude"))),
                (tr("Hidden files", "Versteckte Dateien"), Ctl::Toggle("include_hidden", c.index.include_hidden)),
                (tr("Respect .gitignore", ".gitignore beachten"), Ctl::Toggle("respect_gitignore", c.index.respect_gitignore)),
                (tr("Folder depth", "Ordnertiefe"), Ctl::Stepper { key: "max_depth", min: 1, max: 64, step: 1, value: c.index.max_depth as i32, unit: "" }),
                (tr("Rescan at most every", "Neu einlesen höchstens alle"), Ctl::Stepper { key: "reindex_minutes", min: 1, max: 1440, step: 5, value: c.reindex_minutes as i32, unit: "min" }),
            ]);
            u.end(Some(tr("Names separated by ; – e.g. node_modules; target. Rescans only run when something in the folders changed.", "Namen mit ; getrennt – z. B. node_modules; target. Neu eingelesen wird nur, wenn sich in den Ordnern etwas geändert hat.")));
            let status = if m.building { tr("Building index…", "Index wird aufgebaut…") } else { format!("{} {}", fmt_count(m.items, m.de), tr("items indexed", "Einträge im Index")) };
            u.card(vec![(status, Ctl::Button(tr("Rebuild now", "Jetzt neu aufbauen"), Hit::Rebuild))]);
            u.end(None);
        }
    }
    u.y - start
}

fn fmt_count(n: usize, de: bool) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(if de { '.' } else { ',' });
        }
        out.push(ch);
    }
    out
}

fn paint(h: HWND) {
    let m = with(|s| MainInfo {
        cfg: s.cfg.clone(),
        theme: s.theme,
        accent: s.accent,
        de: s.de,
        hotkey_ok: s.hotkey.is_some(),
        items: s.catalog.snapshot().len(),
        building: s.catalog.is_building(),
    });
    buffered(h, |mem, bits, w, hh| unsafe {
        let pal = palette(&m.theme, m.accent);
        let Some((shapes, texts, fonts, backdrop)) = with_prefs(|p| {
            let mut u = Ui {
                dc: mem,
                dpi: p.dpi,
                fonts: &p.fonts,
                pal,
                shapes: Vec::new(),
                texts: Vec::new(),
                hits: Vec::new(),
                clip: None,
                x0: 0,
                x1: 0,
                y: 0,
                drag: p.drag,
                field: p.field.as_ref(),
                recording: p.recording,
                hover: p.hover,
                de: m.de,
            };
            let content_h = build(&mut u, &m, p.page, w, hh, p.scroll);
            let (shapes, texts, hits) = (u.shapes, u.texts, u.hits);
            p.hits = hits;
            p.content_h = content_h;
            (shapes, texts, p.fonts, p.backdrop)
        }) else {
            return;
        };
        let px = std::slice::from_raw_parts_mut(bits, (w * hh * 4) as usize);
        for s in &shapes {
            paint_shape(px, w, hh, s);
        }
        SetBkMode(mem, TRANSPARENT);
        for t in texts {
            if let Some(c) = t.clip {
                let _ = IntersectClipRect(mem, c.left, c.top, c.right, c.bottom);
            }
            let old = SelectObject(mem, fonts[t.font].into());
            SetTextColor(mem, t.color);
            let mut r = t.r;
            let single = if t.flags.contains(DT_WORDBREAK) { DRAW_TEXT_FORMAT(0) } else { DT_SINGLELINE };
            DrawTextW(mem, &mut wide(&t.s), &mut r, single | DT_NOPREFIX | t.flags);
            SelectObject(mem, old);
            if t.clip.is_some() {
                let _ = SelectClipRgn(mem, None);
            }
        }
        let _ = GdiFlush();
        let px = std::slice::from_raw_parts_mut(bits, (w * hh * 4) as usize);
        finish(px, pal.sidebar, if backdrop { Finish::Tint(55) } else { Finish::Opaque });
    });
}

// ---------- input ----------

fn hit_at(x: i32, y: i32) -> Option<Hit> {
    with_prefs(|p| p.hits.iter().rev().find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map(|h| h.1)).flatten()
}

/// Writes one setting and applies it everywhere (search bar, tray, this window).
fn save(key: &str, value: &str) {
    settings::set(key, value);
    reload(true);
}

fn commit_field() {
    if let Some((key, input)) = with_prefs(|p| p.field.take()).flatten() {
        save(key, &input.string());
    }
}

fn stop_recording() {
    if with_prefs(|p| std::mem::take(&mut p.recording)) == Some(true) {
        reload(true); // re-registers the hotkey that was released while recording
    }
}

fn slider_value(h: Hit, x: i32) -> i32 {
    match h {
        Hit::Slider { min, max, x0, x1, .. } => {
            let t = ((x - x0) as f32 / (x1 - x0).max(1) as f32).clamp(0.0, 1.0);
            min + (t * (max - min) as f32).round() as i32
        }
        _ => 0,
    }
}

fn on_click(hwnd: HWND, x: i32, y: i32) {
    let hit = hit_at(x, y);
    if !matches!(hit, Some(Hit::Field(_))) {
        commit_field();
    }
    if hit != Some(Hit::Hotkey) {
        stop_recording();
    }
    let Some(hit) = hit else {
        invalidate();
        return;
    };
    let cfg = with(|s| s.cfg.clone());
    match hit {
        Hit::Page(i) => {
            with_prefs(|p| {
                p.page = i;
                p.scroll = 0;
            });
        }
        Hit::Close => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        Hit::Minimize => unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        },
        Hit::Toggle(key) => save(key, if flag_of(&cfg, key) { "false" } else { "true" }),
        Hit::Autostart(mode) => change_autostart(hwnd, mode),
        Hit::Set(key, value) => save(key, value),
        Hit::Popup(key) => popup(hwnd, key, x, y),
        Hit::Slider { .. } => {
            with_prefs(|p| p.drag = Some((hit, slider_value(hit, x))));
            unsafe {
                SetCapture(hwnd);
            }
        }
        Hit::Step { key, delta, min, max } => save(key, &(num_of(&cfg, key) + delta).clamp(min, max).to_string()),
        Hit::Field(key) => {
            if with_prefs(|p| p.field.as_ref().is_none_or(|f| f.0 != key)) == Some(true) {
                let mut input = Input::default();
                input.insert(&text_of(&cfg, key));
                input.select_all();
                with_prefs(|p| p.field = Some((key, input)));
            }
        }
        Hit::Hotkey => {
            let start = with_prefs(|p| {
                p.recording = !p.recording;
                p.recording
            });
            if start == Some(true) {
                unsafe {
                    let _ = UnregisterHotKey(Some(main_hwnd()), HOTKEY_ID); // so the current combo reaches us too
                }
            } else {
                reload(true);
            }
        }
        Hit::AddFolder => {
            if let Some(f) = win::pick_folder(hwnd) {
                let mut all: Vec<String> = cfg.index.extra_folders.iter().map(|p| p.display().to_string()).collect();
                if !all.iter().any(|a| a.eq_ignore_ascii_case(&f)) {
                    all.push(f);
                    save("extra_folders", &all.join("; "));
                }
            }
        }
        Hit::RemoveFolder(i) => {
            let all: Vec<String> = cfg.index.extra_folders.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, p)| p.display().to_string()).collect();
            save("extra_folders", &all.join("; "));
        }
        Hit::Rebuild => rebuild(),
        Hit::OpenFile => win::open(&settings::path().to_string_lossy()),
        Hit::Update => check_for_update(),
    }
    invalidate();
}

fn popup(hwnd: HWND, key: &'static str, x: i32, y: i32) {
    let (cfg, de) = with(|s| (s.cfg.clone(), s.de));
    let options = popup_options(&cfg, key, de);
    let current = popup_current(&cfg, key);
    let anchor = with_prefs(|p| p.hits.iter().find(|h| h.1 == Hit::Popup(key)).map(|h| h.0)).flatten();
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        for (i, (value, label)) in options.iter().enumerate() {
            let flags = if value.eq_ignore_ascii_case(&current) { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(m, flags, i + 1, &HSTRING::from(label.as_str()));
        }
        let mut pt = anchor.map(|r| POINT { x: r.left, y: r.bottom + 2 }).unwrap_or(POINT { x, y });
        let _ = ClientToScreen(hwnd, &mut pt);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_LEFTALIGN, pt.x, pt.y, Some(0), hwnd, None).0 as usize;
        let _ = DestroyMenu(m);
        if let Some((value, _)) = cmd.checked_sub(1).and_then(|i| options.get(i)) {
            save(key, value);
        }
    }
}

/// Returns true if the key was used.
fn on_key(vk: VIRTUAL_KEY) -> bool {
    let (ctrl, alt, shift) = (key_down(VK_CONTROL), key_down(VK_MENU), key_down(VK_SHIFT));
    let win_key = key_down(VK_LWIN) || key_down(VK_RWIN);
    if with_prefs(|p| p.recording) == Some(true) {
        if vk == VK_ESCAPE {
            stop_recording();
        } else if let Some(name) = hotkey_name(vk, ctrl, alt, shift, win_key) {
            with_prefs(|p| p.recording = false);
            save("hotkey", &name);
        } else {
            return true; // modifier alone: keep waiting
        }
        invalidate();
        return true;
    }
    let editing = with_prefs(|p| p.field.is_some()) == Some(true);
    if !editing {
        if vk == VK_ESCAPE || (ctrl && vk == VK_W) {
            unsafe {
                let _ = DestroyWindow(hwnd().unwrap_or_default());
            }
            return true;
        }
        return false;
    }
    let ctrl = ctrl && !alt; // AltGr
    let edit = |f: &dyn Fn(&mut Input)| {
        with_prefs(|p| p.field.as_mut().map(|(_, i)| f(i)));
    };
    match vk {
        VK_RETURN => commit_field(),
        VK_ESCAPE => {
            with_prefs(|p| p.field = None);
        }
        VK_LEFT => edit(&|i| i.left(ctrl, shift)),
        VK_RIGHT => edit(&|i| i.right(ctrl, shift)),
        VK_HOME => edit(&|i| i.move_to(0, shift)),
        VK_END => edit(&|i| i.move_to(usize::MAX, shift)),
        VK_BACK => edit(&|i| i.backspace(ctrl)),
        VK_DELETE => edit(&|i| i.delete(ctrl)),
        VK_A if ctrl => edit(&|i| i.select_all()),
        VK_C | VK_X if ctrl => {
            let sel = with_prefs(|p| p.field.as_ref().map(|f| f.1.selected())).flatten().unwrap_or_default();
            if !sel.is_empty() {
                win::copy_text(&sel);
                if vk == VK_X {
                    edit(&|i| i.insert(""));
                }
            }
        }
        VK_V if ctrl => {
            if let Some(t) = win::paste_text() {
                edit(&|i| i.insert(&t));
            }
        }
        _ => return false,
    }
    invalidate();
    true
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            // No system title bar: the client area covers the whole window, DWM keeps shadow and corners.
            WM_NCCALCSIZE if wp.0 != 0 => return LRESULT(0),
            WM_NCHITTEST => {
                let mut pt = POINT { x: x_of(lp), y: y_of(lp) };
                let _ = ScreenToClient(hwnd, &mut pt);
                let dpi = with_prefs(|p| p.dpi).unwrap_or(96);
                if pt.y < sc(TITLE, dpi) && !matches!(hit_at(pt.x, pt.y), Some(Hit::Close | Hit::Minimize)) {
                    return LRESULT(HTCAPTION as isize);
                }
                return LRESULT(HTCLIENT as isize);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => paint(hwnd),
            WM_LBUTTONDOWN => on_click(hwnd, x_of(lp), y_of(lp)),
            WM_MOUSEMOVE => {
                let (x, y) = (x_of(lp), y_of(lp));
                if let Some(Some((h, _))) = with_prefs(|p| p.drag) {
                    with_prefs(|p| p.drag = Some((h, slider_value(h, x))));
                    invalidate();
                } else {
                    let hit = hit_at(x, y);
                    if with_prefs(|p| std::mem::replace(&mut p.hover, hit) != hit) == Some(true) {
                        let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                        let _ = TrackMouseEvent(&mut tme);
                        invalidate();
                    }
                }
            }
            windows::Win32::UI::Controls::WM_MOUSELEAVE => {
                with_prefs(|p| p.hover = None);
                invalidate();
            }
            WM_LBUTTONUP => {
                if let Some(Some((h, v))) = with_prefs(|p| p.drag.take()) {
                    let _ = ReleaseCapture();
                    if let Hit::Slider { key, .. } = h {
                        save(key, &v.to_string());
                    }
                    invalidate();
                }
            }
            WM_MOUSEWHEEL => {
                let delta = (wp.0 >> 16) as u16 as i16 as i32;
                with_prefs(|p| {
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let visible = rc.bottom - sc(TITLE + 4, p.dpi);
                    p.scroll = (p.scroll - delta * sc(48, p.dpi) / 120).clamp(0, (p.content_h - visible).max(0));
                });
                invalidate();
            }
            WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
                let cursor = if matches!(hit_at(pt.x, pt.y), Some(Hit::Field(_))) { IDC_IBEAM } else { IDC_ARROW };
                SetCursor(LoadCursorW(None, cursor).ok());
                return LRESULT(1);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if !on_key(VIRTUAL_KEY(wp.0 as u16)) {
                    return DefWindowProcW(hwnd, msg, wp, lp);
                }
            }
            WM_SYSCHAR if with_prefs(|p| p.recording) == Some(true) => {} // no beep / system menu for Alt+Space
            WM_CHAR => {
                let c = wp.0 as u16;
                if (0x20..0xD800).contains(&c) && c != 0x7F || c >= 0xE000 {
                    with_prefs(|p| p.field.as_mut().map(|(_, i)| i.insert(&String::from_utf16_lossy(&[c]))));
                    invalidate();
                }
            }
            WM_ACTIVATE if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                commit_field();
                stop_recording();
                invalidate();
            }
            WM_DPICHANGED => {
                let dpi = (wp.0 & 0xFFFF) as u32;
                with_prefs(|p| {
                    delete_fonts(&p.fonts);
                    p.fonts = make_fonts(dpi);
                    p.dpi = dpi;
                });
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WM_DESTROY => {
                let recording = PREFS.with(|p| p.borrow_mut().take()).map(|p| {
                    delete_fonts(&p.fonts);
                    p.recording
                });
                HWND_.set(HWND::default());
                if recording == Some(true) {
                    reload(true);
                }
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_hotkeys_parse() {
        let name = hotkey_name(VK_SPACE, false, true, false, false).unwrap();
        assert_eq!(name, "Alt+Space");
        assert!(parse_hotkey(&name).is_some());
        let name = hotkey_name(VK_K, true, false, true, false).unwrap();
        assert_eq!(name, "Ctrl+Shift+K");
        assert!(parse_hotkey(&name).is_some());
        assert_eq!(hotkey_name(VK_F5, false, false, false, false).as_deref(), Some("F5"));
        assert_eq!(hotkey_name(VK_F, false, false, false, false), None, "bare letter");
        assert_eq!(hotkey_name(VK_SHIFT, true, false, false, false), None, "modifier only");
    }

    #[test]
    fn shape_antialiasing() {
        let (w, h) = (10, 10);
        let mut px = vec![0u8; (w * h * 4) as usize];
        let s = Shape { r: [2.0, 2.0, 8.0, 8.0], radius: 3.0, color: rgb(255, 255, 255), alpha: 1.0, clip: None };
        paint_shape(&mut px, w, h, &s);
        let at = |x: i32, y: i32| px[((y * w + x) * 4) as usize];
        assert_eq!(at(5, 5), 255, "inside full");
        assert_eq!(at(0, 0), 0, "outside untouched");
        assert!(at(2, 3) > 0 && at(2, 3) < 255, "corner pixel partially covered");
    }

    #[test]
    fn thousands() {
        assert_eq!(fmt_count(19666, true), "19.666");
        assert_eq!(fmt_count(1234567, false), "1,234,567");
        assert_eq!(fmt_count(12, true), "12");
    }
}
