//! Native Win32 + GDI front end. No GPU context, so it stays in single-digit MB.
//!
//! Reentrancy rule: Win32 calls that send messages back to us (SetWindowPos, ShowWindow,
//! SetForegroundWindow, TrackPopupMenu) are never made while STATE is borrowed.
mod glass;
mod prefs;

use crate::catalog::{Catalog, Kind, Usage, calc, score, search_scored};
use crate::input::Input;
use crate::settings::{self, Settings};
use crate::win;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering::SeqCst};
use std::time::{Duration, SystemTime};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const WM_TRAY: u32 = WM_APP + 1;
const WM_INDEX_READY: u32 = WM_APP + 2;
const WM_UPDATE: u32 = WM_APP + 3;
const HOTKEY_ID: i32 = 1;
const TIMER_CARET: usize = 1;

const ID_OPEN: usize = 1;
const ID_SETTINGS: usize = 2;
const ID_REBUILD: usize = 3;
const ID_AUTO: usize = 4;
const ID_QUIT: usize = 5;
const ID_THEME: usize = 100;
const ID_ACCENT: usize = 200;
const ID_ENGINE: usize = 300;
const ID_MATERIAL: usize = 400;

/// (settings key, German, English)
const THEMES: [(&str, &str, &str); 6] = [
    ("auto", "Automatisch (wie Windows)", "Automatic (like Windows)"),
    ("dark", "Dunkel", "Dark"),
    ("light", "Hell", "Light"),
    ("midnight", "Mitternacht", "Midnight"),
    ("nord", "Nord", "Nord"),
    ("rose", "Rosé", "Rosé"),
];
/// (settings key, German, English, 0xRRGGBB; 0 = Windows accent)
const ACCENTS: [(&str, &str, &str, u32); 8] = [
    ("system", "Windows-Akzent", "Windows accent", 0),
    ("blue", "Blau", "Blue", 0x0A84FF),
    ("purple", "Lila", "Purple", 0xBF5AF2),
    ("pink", "Pink", "Pink", 0xFF375F),
    ("orange", "Orange", "Orange", 0xFF9F0A),
    ("green", "Grün", "Green", 0x30D158),
    ("teal", "Türkis", "Teal", 0x40C8E0),
    ("graphite", "Graphit", "Graphite", 0x8E8E93),
];
const MATERIALS: [(&str, &str, &str); 4] = [
    ("acrylic", "Milchglas", "Frosted glass (acrylic)"),
    ("liquid", "Liquid Glass", "Liquid Glass"),
    ("mica", "Mica", "Mica"),
    ("solid", "Deckend", "Solid"),
];
/// Built-in commands: (id, German, English, Fluent glyph, Enter twice to confirm).
const COMMANDS: [(&str, &str, &str, &str, bool); 7] = [
    ("lock", "Sperren", "Lock", "\u{E72E}", false),
    ("sleep", "Energie sparen", "Sleep", "\u{E708}", false),
    ("signout", "Abmelden", "Sign out", "\u{E748}", true),
    ("restart", "Neu starten", "Restart", "\u{E777}", true),
    ("shutdown", "Herunterfahren", "Shut down", "\u{E7E8}", true),
    ("emptybin", "Papierkorb leeren", "Empty Recycle Bin", "\u{E74D}", false), // Windows asks itself
    ("settings", "Spotlite-Einstellungen", "Spotlite Settings", "\u{E713}", false),
];
const ENGINES: [(&str, &str, &str); 6] = [
    ("google", "Google", "Google"),
    ("duckduckgo", "DuckDuckGo", "DuckDuckGo"),
    ("bing", "Bing", "Bing"),
    ("ecosia", "Ecosia", "Ecosia"),
    ("startpage", "Startpage", "Startpage"),
    ("off", "Aus", "Off"),
];

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}
const fn hex(v: u32) -> COLORREF {
    rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}
fn parts(c: COLORREF) -> [u8; 3] {
    [c.0 as u8, (c.0 >> 8) as u8, (c.0 >> 16) as u8]
}
fn blend(a: COLORREF, b: COLORREF, t: f32) -> COLORREF {
    let (a, b) = (parts(a), parts(b));
    let m = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8;
    rgb(m(0), m(1), m(2))
}
/// Readable text color on top of `c`.
fn on(c: COLORREF) -> COLORREF {
    let [r, g, b] = parts(c);
    if 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 165.0 { rgb(20, 20, 22) } else { rgb(255, 255, 255) }
}

#[derive(Clone, Copy)]
struct Theme {
    bg: COLORREF,
    text: COLORREF,
    dim: COLORREF,
    sep: COLORREF,
    hint: COLORREF,
    dark: bool,
}

fn theme_for(name: &str) -> Theme {
    let name = if name == "auto" { if win::system_dark() { "dark" } else { "light" } } else { name };
    let t = |bg, text, dim, sep, hint, dark| Theme { bg, text, dim, sep, hint, dark };
    match name {
        "light" => t(rgb(246, 246, 248), rgb(24, 24, 26), rgb(108, 108, 114), rgb(222, 222, 228), rgb(150, 150, 156), false),
        "midnight" => t(rgb(16, 18, 32), rgb(236, 240, 255), rgb(132, 140, 175), rgb(44, 48, 72), rgb(92, 98, 130), true),
        "nord" => t(rgb(46, 52, 64), rgb(236, 239, 244), rgb(163, 172, 190), rgb(67, 76, 94), rgb(115, 125, 145), true),
        "rose" => t(rgb(38, 26, 33), rgb(255, 236, 242), rgb(196, 152, 170), rgb(74, 50, 62), rgb(135, 98, 115), true),
        _ => t(rgb(30, 30, 32), rgb(255, 255, 255), rgb(150, 150, 150), rgb(58, 58, 60), rgb(110, 110, 110), true),
    }
}

fn accent_for(name: &str) -> COLORREF {
    if let Some(h) = name.strip_prefix('#').filter(|h| h.len() == 6).and_then(|h| u32::from_str_radix(h, 16).ok()) {
        return hex(h);
    }
    match ACCENTS.iter().find(|a| a.0 == name) {
        Some(&(_, _, _, v)) if v != 0 => hex(v),
        _ => win::system_accent().unwrap_or(hex(0x0A84FF)),
    }
}

/// Layout in DIPs, derived from the font sizes.
struct Metrics {
    bar: i32,
    row: i32,
    list_top: i32,
    icon: i32,
}

fn metrics(c: &Settings) -> Metrics {
    let bar = c.query_font_size + 40;
    let row = if c.show_paths { c.font_size * 2 + 18 } else { c.font_size + 25 };
    Metrics { bar, row, list_top: bar + 7, icon: (row - 16).min(32) }
}

#[derive(Clone)]
enum Action {
    Open { target: String, usage_key: String },
    Copy(String),
    /// Command id, needs confirmation.
    Command(&'static str, bool),
}

struct Row {
    title: String,
    subtitle: String,
    kind: String,
    icon: Option<HBITMAP>,
    glyph: &'static str,
    action: Action,
    reveal: Option<String>,
}

struct Fonts {
    query: HFONT,
    title: HFONT,
    sub: HFONT,
    glyph: HFONT,
    search: HFONT,
}

impl Fonts {
    fn new(c: &Settings, dpi: u32) -> Self {
        let face = HSTRING::from(c.font.as_str());
        let icons = HSTRING::from("Segoe Fluent Icons");
        let f = |px: i32, weight: i32, face: &HSTRING| unsafe {
            CreateFontW(-sc(px, dpi), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, face)
        };
        Self {
            query: f(c.query_font_size, 300, &face),
            title: f(c.font_size, 400, &face),
            sub: f((c.font_size - 3).max(9), 400, &face),
            glyph: f(c.font_size + 5, 400, &icons),
            search: f(c.query_font_size - 4, 400, &icons),
        }
    }
    fn delete(&self) {
        for f in [self.query, self.title, self.sub, self.glyph, self.search] {
            unsafe {
                let _ = DeleteObject(f.into());
            }
        }
    }
}

struct State {
    cfg: Settings,
    cfg_mtime: Option<SystemTime>,
    de: bool,
    theme: Theme,
    accent: COLORREF,
    blur: bool,
    hotkey: Option<String>,
    catalog: Arc<Catalog>,
    usage: Usage,
    rows: Vec<Row>,
    sel: usize,
    last_query: Option<String>,
    icons: HashMap<String, Option<HBITMAP>>,
    fonts: Fonts,
    dpi: u32,
    input: Input,
    caret_on: bool,
    scroll: i32,
    high_surrogate: u16,
    /// Screen snapshot behind the bar while liquid glass is on, and the rendered glass (w, h, pixels).
    backdrop: Option<glass::Backdrop>,
    /// Row whose command waits for the confirming second Enter.
    armed: Option<usize>,
    glass_cache: Option<(i32, i32, Vec<u8>)>,
    /// Last mouse position; Windows sends WM_MOUSEMOVE when the window appears under a resting cursor.
    mouse: isize,
}

impl State {
    fn liquid(&self) -> bool {
        self.cfg.material == "liquid" && self.backdrop.is_some()
    }
    fn finish_mode(&self) -> Finish {
        if self.blur { Finish::Tint(self.cfg.opacity) } else { Finish::Opaque }
    }
    fn tr(&self, en: &'static str, de: &'static str) -> &'static str {
        if self.de { de } else { en }
    }
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    static TRAY_ICON: Cell<HICON> = Cell::new(HICON::default());
}
static MAIN: AtomicIsize = AtomicIsize::new(0); // read by the index thread to post WM_INDEX_READY

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(s.borrow_mut().as_mut().expect("state")))
}
fn main_hwnd() -> HWND {
    HWND(MAIN.load(SeqCst) as _)
}

/// Runs on the update thread after every status change.
fn update_changed() {
    unsafe {
        let _ = PostMessageW(Some(main_hwnd()), WM_UPDATE, WPARAM(0), LPARAM(0));
    }
}

pub(crate) fn check_for_update() {
    crate::update::check_async(update_changed);
}
fn sc(v: i32, dpi: u32) -> i32 {
    v * dpi as i32 / 96
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
fn key_down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}
fn language_is_german(setting: &str) -> bool {
    match setting {
        "de" => true,
        "en" => false,
        _ => win::german_ui(),
    }
}

pub fn run(show_now: Option<String>, open_settings: bool) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        win::com_init();
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let class = w!("SpotliteWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, class, w!("Spotlite"), WS_POPUP, 0, 0, 680, 64, None, None, Some(hinst), None) else {
            return;
        };
        MAIN.store(hwnd.0 as isize, SeqCst);
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        TRAY_ICON.set(win::magnifier_icon());

        let cfg = settings::load();
        let dpi = GetDpiForWindow(hwnd);
        STATE.with(|s| {
            *s.borrow_mut() = Some(State {
                cfg_mtime: settings::mtime(),
                de: language_is_german(&cfg.language),
                theme: theme_for(&cfg.theme),
                accent: accent_for(&cfg.accent),
                blur: false,
                hotkey: None,
                catalog: {
                    let c = Catalog::new();
                    c.load_cache(); // results right away; the rebuild below refreshes them
                    c
                },
                usage: Usage::load(),
                rows: Vec::new(),
                sel: 0,
                last_query: None,
                icons: HashMap::new(),
                fonts: Fonts::new(&cfg, dpi),
                dpi,
                input: Input::default(),
                caret_on: true,
                scroll: 0,
                high_surrogate: 0,
                mouse: -1,
                backdrop: None,
                glass_cache: None,
                armed: None,
                cfg,
            })
        });
        rebuild();
        apply();
        tray(NIM_ADD);
        // Automatic updates: a minute after start, then daily.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(60));
            loop {
                if settings::load().auto_update {
                    check_for_update();
                }
                std::thread::sleep(std::time::Duration::from_secs(24 * 3600));
            }
        });

        if let Some(q) = show_now {
            with(|s| s.input.insert(&q));
            show();
        }
        if open_settings {
            prefs::open();
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Pushes the current settings to the window: theme, fonts, hotkey, backdrop, tray tooltip.
fn apply() {
    let hwnd = main_hwnd();
    let (hotkey, corners, material, border, theme) = with(|s| {
        s.de = language_is_german(&s.cfg.language);
        s.theme = theme_for(&s.cfg.theme);
        if s.cfg.material == "liquid" {
            // Thin glass shows a busy wallpaper: gray text needs more contrast.
            s.theme.dim = blend(s.theme.dim, s.theme.text, 0.5);
            s.theme.hint = blend(s.theme.hint, s.theme.text, 0.3);
        }
        s.accent = accent_for(&s.cfg.accent);
        s.fonts.delete();
        s.fonts = Fonts::new(&s.cfg, s.dpi);
        clear_icons(&mut s.icons); // icon size follows the row height
        s.last_query = None;
        let border = if s.cfg.material == "liquid" { COLORREF(0xFFFF_FFFE) } else { s.theme.sep }; // DWMWA_COLOR_NONE: the glass draws its own rim
        s.glass_cache = None;
        (s.cfg.hotkey.clone(), s.cfg.corners.clone(), s.cfg.material.clone(), border, s.theme)
    });
    let label = register_hotkey(hwnd, &hotkey);
    let blur_on = win::style_window(hwnd, border, &corners, theme.dark, &material);
    with(|s| {
        s.hotkey = label;
        s.blur = blur_on;
    });
    tray(NIM_MODIFY);
    prefs::restyle();
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            refresh();
        }
    }
}

/// Re-reads settings.ini if it changed on disk (or `force`), then applies it.
fn reload(force: bool) {
    let mtime = settings::mtime();
    if !force && with(|s| s.cfg_mtime == mtime) {
        return;
    }
    let new = settings::load();
    let reindex = with(|s| {
        let reindex = s.cfg.index != new.index;
        s.cfg = new;
        s.cfg_mtime = settings::mtime();
        reindex
    });
    apply();
    if reindex {
        rebuild();
    }
}

fn parse_hotkey(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut vk = None;
    for part in s.split('+').map(|p| p.trim().to_lowercase()) {
        match part.as_str() {
            "alt" => mods |= MOD_ALT,
            "ctrl" | "control" | "strg" => mods |= MOD_CONTROL,
            "shift" | "umschalt" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            "space" | "leertaste" => vk = Some(VK_SPACE.0 as u32),
            k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => vk = Some(k.to_ascii_uppercase().as_bytes()[0] as u32),
            k => {
                let n: u32 = k.strip_prefix('f')?.parse().ok().filter(|n| (1..=24).contains(n))?;
                vk = Some(VK_F1.0 as u32 + n - 1);
            }
        }
    }
    Some((mods, vk?))
}

/// Registers the configured hotkey; the default falls back to Ctrl+Space if Alt+Space is taken.
fn register_hotkey(hwnd: HWND, wanted: &str) -> Option<String> {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
        let mut tries = vec![wanted.to_string()];
        if wanted.eq_ignore_ascii_case("alt+space") {
            tries.push("Ctrl+Space".into());
        }
        tries.into_iter().find(|t| parse_hotkey(t).is_some_and(|(m, vk)| RegisterHotKey(Some(hwnd), HOTKEY_ID, m, vk).is_ok()))
    }
}

fn rebuild() {
    let (catalog, opts) = with(|s| (s.catalog.clone(), s.cfg.index.clone()));
    catalog.rebuild_async(opts, || unsafe {
        let _ = PostMessageW(Some(main_hwnd()), WM_INDEX_READY, WPARAM(0), LPARAM(0));
    });
    prefs::invalidate(); // shows "building"

}

fn tray(op: NOTIFY_ICON_MESSAGE) {
    let tip = with(|s| match &s.hotkey {
        Some(h) => format!("Spotlite – {h}"),
        None => format!("Spotlite – {}", s.tr("hotkey taken, see settings", "Tastenkürzel belegt, siehe Einstellungen")),
    });
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: main_hwnd(),
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: TRAY_ICON.get(),
        ..Default::default()
    };
    for (d, c) in nid.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
        *d = c;
    }
    unsafe {
        let _ = Shell_NotifyIconW(op, &nid);
    }
}

fn tray_menu(hwnd: HWND) {
    let (de, cfg) = with(|s| (s.de, s.cfg.clone()));
    let label = |d: &str, en: &str| HSTRING::from(if de { d } else { en });
    let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
    unsafe {
        let (Ok(m), Ok(themes), Ok(accents), Ok(engines), Ok(materials)) = (CreatePopupMenu(), CreatePopupMenu(), CreatePopupMenu(), CreatePopupMenu(), CreatePopupMenu()) else { return };
        for (i, x) in MATERIALS.iter().enumerate() {
            let _ = AppendMenuW(materials, MF_STRING | check(cfg.material == x.0), ID_MATERIAL + i, &label(x.1, x.2));
        }
        for (i, t) in THEMES.iter().enumerate() {
            let _ = AppendMenuW(themes, MF_STRING | check(cfg.theme == t.0), ID_THEME + i, &label(t.1, t.2));
        }
        for (i, a) in ACCENTS.iter().enumerate() {
            let _ = AppendMenuW(accents, MF_STRING | check(cfg.accent == a.0), ID_ACCENT + i, &label(a.1, a.2));
        }
        let engine = if settings::web_search_url(&cfg.web_search).is_none() { "off" } else { cfg.web_search.as_str() };
        for (i, e) in ENGINES.iter().enumerate() {
            let _ = AppendMenuW(engines, MF_STRING | check(engine.eq_ignore_ascii_case(e.0)), ID_ENGINE + i, &label(e.1, e.2));
        }
        let _ = AppendMenuW(m, MF_STRING, ID_OPEN, &label("Öffnen", "Open"));
        let _ = AppendMenuW(m, MF_STRING, ID_SETTINGS, &label("Einstellungen…", "Settings…"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_POPUP, themes.0 as usize, &label("Design", "Theme"));
        let _ = AppendMenuW(m, MF_POPUP, accents.0 as usize, &label("Akzentfarbe", "Accent color"));
        let _ = AppendMenuW(m, MF_POPUP, materials.0 as usize, &label("Material", "Material"));
        let _ = AppendMenuW(m, MF_POPUP, engines.0 as usize, &label("Websuche", "Web search"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_STRING, ID_REBUILD, &label("Index neu aufbauen", "Rebuild index"));
        let autostart = win::autostart();
        let _ = AppendMenuW(m, MF_STRING | check(autostart != win::Autostart::Off), ID_AUTO, &label("Mit Windows starten", "Start with Windows"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_STRING, ID_QUIT, &label("Beenden", "Quit"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd); // so the menu closes when clicking elsewhere
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, Some(0), hwnd, None).0 as usize;
        let _ = DestroyMenu(m); // destroys the submenus too
        let pick = |base: usize, len: usize| (base..base + len).contains(&cmd).then(|| cmd - base);
        match cmd {
            ID_OPEN => show(),
            ID_SETTINGS => prefs::open(),
            ID_REBUILD => rebuild(),
            ID_AUTO => change_autostart(hwnd, if autostart == win::Autostart::Off { win::Autostart::Tray } else { win::Autostart::Off }),
            ID_QUIT => {
                tray(NIM_DELETE);
                let _ = DestroyWindow(hwnd);
            }
            _ => {
                if let Some(i) = pick(ID_THEME, THEMES.len()) {
                    settings::set("theme", THEMES[i].0);
                } else if let Some(i) = pick(ID_ACCENT, ACCENTS.len()) {
                    settings::set("accent", ACCENTS[i].0);
                } else if let Some(i) = pick(ID_MATERIAL, MATERIALS.len()) {
                    settings::set("material", MATERIALS[i].0);
                } else if let Some(i) = pick(ID_ENGINE, ENGINES.len()) {
                    settings::set("web_search", ENGINES[i].0);
                } else {
                    return;
                }
                reload(true);
            }
        }
    }
}

fn change_autostart(hwnd: HWND, mode: win::Autostart) {
    if let Err(error) = win::set_autostart(mode) {
        let message = with(|s| s.tr("Could not change Windows startup.", "Die Autostart-Einstellung konnte nicht geändert werden."));
        let text = HSTRING::from(format!("{message}\n\n{error}"));
        unsafe {
            let _ = MessageBoxW(Some(hwnd), &text, w!("Spotlite"), MB_OK | MB_ICONERROR);
        }
    }
    prefs::invalidate();
}

fn show() {
    let hwnd = main_hwnd();
    reload(false);
    let mouse = cursor_key();
    let stale = with(|s| {
        s.input.select_all(); // keep the last query, selected, like Spotlight
        s.caret_on = true;
        s.mouse = mouse; // hover only selects after the mouse really moves
        s.catalog.needs_rebuild(Duration::from_secs(s.cfg.reindex_minutes * 60))
    });
    if stale {
        rebuild();
    }
    refresh(); // sizes the window before it is placed
    let pct = with(|s| s.cfg.position);
    win::place_on_cursor_monitor(hwnd, pct);
    win::place_on_cursor_monitor(hwnd, pct); // again: moving monitors may have changed DPI and size
    capture_backdrop(hwnd);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        SetTimer(Some(hwnd), TIMER_CARET, GetCaretBlinkTime(), None);
    }
}

/// `--selftest`: milliseconds for snapshot+blur and for rendering a 680×511 DIP bar at 200 %.
pub fn bench_glass(prismatic: bool) -> Option<(u128, u128)> {
    let blur = if prismatic { glass::PRISMATIC_BLUR_DIP } else { glass::BACKDROP_BLUR_DIP };
    let t = std::time::Instant::now();
    let bd = glass::Backdrop::capture(0, 0, 1360 + 128, 1022 + 128, sc(blur, 192))?;
    let capture = t.elapsed().as_millis();
    let t = std::time::Instant::now();
    let style = glass::Style { tint: rgb(30, 30, 32), opacity: 40, prismatic };
    let pixels = glass::render(&bd, 64, 64, 1360, 1022, 192, style);
    let render = t.elapsed().as_millis();
    assert_eq!(pixels.len(), 1360 * 1022 * 4);
    Some((capture, render))
}

/// Liquid glass: photographs what is behind the (still hidden) bar, at its tallest, plus a margin
/// the lens can pull from.
fn capture_backdrop(hwnd: HWND) {
    unsafe {
        if IsWindowVisible(hwnd).as_bool() || !with(|s| s.cfg.material == "liquid") {
            return;
        }
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        let (tallest, margin, blur) = with(|s| {
            let m = metrics(&s.cfg);
            let tallest = sc(m.list_top + (s.cfg.max_results as i32 + 2) * m.row + 8, s.dpi);
            let blur = if s.cfg.glass_prismatic { glass::PRISMATIC_BLUR_DIP } else { glass::BACKDROP_BLUR_DIP };
            (tallest, sc(32, s.dpi), sc(blur, s.dpi))
        });
        let bd = glass::Backdrop::capture(r.left - margin, r.top - margin, r.right - r.left + 2 * margin, tallest + 2 * margin, blur);
        with(|s| {
            s.backdrop = bd;
            s.glass_cache = None;
        });
    }
}

fn hide() {
    with(|s| {
        s.armed = None;
        s.backdrop = None; // ~10 MB, only needed while visible
        s.glass_cache = None;
    });
    unsafe {
        let _ = KillTimer(Some(main_hwnd()), TIMER_CARET);
        let _ = ShowWindow(main_hwnd(), SW_HIDE);
        if crate::update::installed() {
            update_changed(); // restart into the new version now that the bar is closed
        }
    }
}

/// Recomputes results if the query changed, resizes the window to fit, repaints.
fn refresh() {
    let (w, h) = with(|s| {
        let q = s.input.string();
        if s.last_query.as_deref() != Some(q.as_str()) {
            s.rows = build_rows(s, q.trim());
            s.sel = 0;
            s.armed = None;
            s.last_query = Some(q);
        }
        let m = metrics(&s.cfg);
        let n = s.rows.len() as i32;
        let h = if n == 0 { m.bar } else { m.list_top + n * m.row + 8 };
        (sc(s.cfg.width, s.dpi), sc(h, s.dpi))
    });
    unsafe {
        let _ = SetWindowPos(main_hwnd(), None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
    invalidate();
}

fn edit(f: impl FnOnce(&mut Input)) {
    with(|s| {
        f(&mut s.input);
        s.caret_on = true;
    });
    refresh();
}

fn build_rows(s: &mut State, q: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    if s.cfg.calculator {
        if let Some(v) = calc(q) {
            rows.push(Row {
                title: format!("= {v}"),
                subtitle: s.tr("Enter copies the result", "Enter kopiert das Ergebnis").into(),
                kind: s.tr("Calculator", "Rechner").into(),
                icon: None,
                glyph: "\u{E8EF}",
                action: Action::Copy(v),
                reveal: None,
            });
        }
    }
    let items = s.catalog.snapshot();
    let icon_px = sc(metrics(&s.cfg).icon, s.dpi);
    let max = s.cfg.max_results;
    enum Src {
        Item(usize),
        Cmd(usize),
    }
    let mut hits: Vec<(i32, Src)> = Vec::new();
    if q.is_empty() {
        if s.cfg.suggestions {
            // Like Siri suggestions: what you open most.
            let mut used: Vec<(u32, usize)> = items.iter().enumerate().filter_map(|(i, it)| Some((*s.usage.counts.get(&it.target)?, i))).collect();
            used.sort_by_key(|u| std::cmp::Reverse(u.0));
            hits = used.into_iter().take(max.min(5)).map(|(n, i)| (n as i32, Src::Item(i))).collect();
        }
    } else {
        hits = search_scored(&items, q, max, &s.usage.counts).into_iter().map(|(i, sc)| (sc, Src::Item(i))).collect();
        let ql = q.to_lowercase();
        for (ci, c) in COMMANDS.iter().enumerate() {
            let sc = score(&c.1.to_lowercase(), &ql).max(score(&c.2.to_lowercase(), &ql)); // both languages match
            if sc >= 500 {
                let used = s.usage.counts.get(&format!("cmd:{}", c.0)).map_or(0, |&n| (n as i32 * 60).min(600));
                hits.push((sc + 300 + used, Src::Cmd(ci)));
            }
        }
        hits.sort_by_key(|h| std::cmp::Reverse(h.0));
        hits.truncate(max);
    }
    for (_, src) in hits {
        let i = match src {
            Src::Item(i) => i,
            Src::Cmd(ci) => {
                let (id, de, en, glyph, confirm) = COMMANDS[ci];
                rows.push(Row {
                    title: if s.de { de } else { en }.into(),
                    subtitle: String::new(),
                    kind: s.tr("Command", "Befehl").into(),
                    icon: None,
                    glyph,
                    action: Action::Command(id, confirm),
                    reveal: None,
                });
                continue;
            }
        };
        let it = &items[i];
        let target = it.shell_path();
        let icon = icon(&mut s.icons, it.kind, &target, icon_px);
        let kind = match it.kind {
            Kind::App => s.tr("Application", "Programm").to_string(),
            Kind::Folder => s.tr("Folder", "Ordner").to_string(),
            Kind::File => match std::path::Path::new(&it.name).extension().map(|e| e.to_string_lossy().to_uppercase()) {
                Some(e) if e.len() <= 6 => e,
                _ => s.tr("File", "Datei").to_string(),
            },
        };
        let subtitle = if it.kind == Kind::App || !s.cfg.show_paths { String::new() } else { parent(&it.target) };
        rows.push(Row {
            title: it.name.clone(),
            subtitle,
            kind,
            icon,
            glyph: "",
            reveal: (it.kind != Kind::App).then(|| it.target.clone()),
            action: Action::Open { target, usage_key: it.target.clone() },
        });
    }
    if let (false, Some((engine, url))) = (q.is_empty(), settings::web_search_url(&s.cfg.web_search)) {
        let title = if s.de { format!("Im Web suchen nach „{q}“") } else { format!("Search the web for “{q}”") };
        rows.push(Row {
            title,
            subtitle: if s.cfg.show_paths { engine } else { String::new() },
            kind: "Web".into(),
            icon: None,
            glyph: "\u{E774}",
            action: Action::Open { target: url.replace("{q}", &url_encode(q)), usage_key: String::new() },
            reveal: None,
        });
    }
    rows
}

/// Cached per extension for ordinary files, per path for apps and executables.
fn icon(cache: &mut HashMap<String, Option<HBITMAP>>, kind: Kind, target: &str, size: i32) -> Option<HBITMAP> {
    let ext = std::path::Path::new(target).extension().map(|e| e.to_string_lossy().to_lowercase());
    let key = match (kind, ext.as_deref()) {
        (Kind::Folder, _) => "<folder>".to_string(),
        (Kind::File, Some(e)) if !matches!(e, "exe" | "lnk" | "ico" | "url" | "appref-ms") => format!(".{e}"),
        _ => target.to_string(),
    };
    if cache.len() > 500 {
        clear_icons(cache); // shortcut: crude cap instead of LRU; fine for a few hundred icons
    }
    *cache.entry(key).or_insert_with(|| win::icon_bitmap(target, size))
}

fn clear_icons(cache: &mut HashMap<String, Option<HBITMAP>>) {
    for bm in cache.drain().filter_map(|(_, b)| b) {
        unsafe {
            let _ = DeleteObject(bm.into());
        }
    }
}

fn row_at(y: i32) -> Option<usize> {
    with(|s| {
        let m = metrics(&s.cfg);
        let top = sc(m.list_top, s.dpi);
        let i = (y - top).div_euclid(sc(m.row, s.dpi));
        (y >= top && (i as usize) < s.rows.len()).then_some(i as usize)
    })
}

fn in_query_bar(y: i32) -> bool {
    with(|s| y < sc(metrics(&s.cfg).bar, s.dpi))
}

fn move_sel(delta: i32) {
    with(|s| {
        let n = s.rows.len() as i32;
        if n > 0 {
            s.sel = (s.sel as i32 + delta).rem_euclid(n) as usize;
        }
        s.armed = None;
    });
    invalidate();
}

fn invalidate() {
    unsafe {
        let _ = InvalidateRect(Some(main_hwnd()), None, false);
    }
}

fn execute(reveal: bool) {
    let Some((action, reveal_path)) = with(|s| s.rows.get(s.sel).map(|r| (r.action.clone(), r.reveal.clone()))) else { return };
    if let Action::Command(_, true) = action {
        if with(|s| s.armed.replace(s.sel) != Some(s.sel)) {
            invalidate(); // first Enter only asks for confirmation
            return;
        }
    }
    hide();
    if reveal {
        if let Some(p) = reveal_path {
            win::reveal(&p);
        }
        return;
    }
    match action {
        Action::Copy(v) => win::copy_text(&v),
        Action::Command(id, _) => {
            with(|s| s.usage.bump(&format!("cmd:{id}")));
            if id == "settings" { prefs::open() } else { win::run_command(id) }
        }
        Action::Open { target, usage_key } => {
            win::open(&target);
            if !usage_key.is_empty() {
                with(|s| s.usage.bump(&usage_key));
            }
        }
    }
}

fn on_key(vk: VIRTUAL_KEY) -> bool {
    let ctrl = key_down(VK_CONTROL) && !key_down(VK_MENU); // AltGr = Ctrl+Alt types @ € { }
    let shift = key_down(VK_SHIFT);
    match vk {
        VK_DOWN => move_sel(1),
        VK_UP => move_sel(-1),
        VK_RETURN => execute(key_down(VK_CONTROL)),
        VK_ESCAPE => {
            // Like Spotlight: first Esc clears the query, second closes.
            if with(|s| s.input.text.is_empty()) {
                hide();
            } else {
                edit(|i| {
                    i.select_all();
                    i.insert("");
                });
            }
        }
        VK_LEFT => edit(|i| i.left(ctrl, shift)),
        VK_RIGHT => edit(|i| i.right(ctrl, shift)),
        VK_HOME => edit(|i| i.move_to(0, shift)),
        VK_END => edit(|i| i.move_to(usize::MAX, shift)),
        VK_BACK => edit(|i| i.backspace(ctrl)),
        VK_DELETE => edit(|i| i.delete(ctrl)),
        VK_A if ctrl => edit(Input::select_all),
        VK_C | VK_X if ctrl => {
            let sel = with(|s| s.input.selected());
            if !sel.is_empty() {
                win::copy_text(&sel);
                if vk == VK_X {
                    edit(|i| i.insert(""));
                }
            }
        }
        VK_V if ctrl => {
            if let Some(t) = win::paste_text() {
                edit(|i| i.insert(&t));
            }
        }
        _ => return false,
    }
    true
}

fn on_char(c: u16) {
    let s = match c {
        0xD800..=0xDBFF => {
            with(|s| s.high_surrogate = c);
            return;
        }
        0xDC00..=0xDFFF => String::from_utf16_lossy(&[with(|s| std::mem::take(&mut s.high_surrogate)), c]),
        0x20.. if c != 0x7F => String::from_utf16_lossy(&[c]),
        _ => return, // control chars are handled as keys
    };
    edit(|i| i.insert(&s));
}

/// Caret index nearest to window x in the query field.
fn caret_at(x: i32) -> usize {
    let hwnd = main_hwnd();
    let (font, text, x0, scroll) = with(|s| (s.fonts.query, s.input.text.clone(), sc(56, s.dpi), s.scroll));
    let target = x - x0 + scroll;
    unsafe {
        let dc = GetDC(Some(hwnd));
        let old = SelectObject(dc, font.into());
        let best = (0..=text.len()).min_by_key(|&i| (text_width(dc, &text[..i]) - target).abs()).unwrap_or(0);
        SelectObject(dc, old);
        ReleaseDC(Some(hwnd), dc);
        best
    }
}

fn text_width(dc: HDC, chars: &[char]) -> i32 {
    let w = wide(&chars.iter().collect::<String>());
    let mut size = SIZE::default();
    unsafe {
        let _ = GetTextExtentPoint32W(dc, &w, &mut size);
    }
    size.cx
}

/// Cursor position in screen coordinates, packed for cheap comparison.
fn cursor_key() -> isize {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x as isize) << 32 | pt.y as u32 as isize
}

fn y_of(lp: LPARAM) -> i32 {
    ((lp.0 >> 16) & 0xFFFF) as i16 as i32
}
fn x_of(lp: LPARAM) -> i32 {
    (lp.0 & 0xFFFF) as i16 as i32
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_HOTKEY => {
                if IsWindowVisible(hwnd).as_bool() { hide() } else { show() }
            }
            WM_ACTIVATE if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE => hide(), // click elsewhere = dismiss
            WM_KEYDOWN => {
                if !on_key(VIRTUAL_KEY(wp.0 as u16)) {
                    return DefWindowProcW(hwnd, msg, wp, lp);
                }
            }
            WM_CHAR => on_char(wp.0 as u16),
            WM_TIMER if wp.0 == TIMER_CARET => {
                with(|s| s.caret_on = !s.caret_on);
                invalidate();
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => paint(hwnd),
            WM_MOUSEMOVE => {
                let pos = cursor_key();
                if with(|s| std::mem::replace(&mut s.mouse, pos)) == pos {
                    return LRESULT(0);
                }
                if let Some(i) = row_at(y_of(lp)) {
                    if with(|s| {
                        let changed = std::mem::replace(&mut s.sel, i) != i;
                        if changed {
                            s.armed = None;
                        }
                        changed
                    }) {
                        invalidate();
                    }
                }
            }
            WM_LBUTTONDOWN if in_query_bar(y_of(lp)) => {
                let i = caret_at(x_of(lp));
                edit(|inp| inp.move_to(i, key_down(VK_SHIFT)));
            }
            WM_LBUTTONUP => {
                if row_at(y_of(lp)).is_some() {
                    execute(false);
                }
            }
            WM_TRAY => match (lp.0 & 0xFFFF) as u32 {
                WM_LBUTTONUP => show(),
                WM_RBUTTONUP => tray_menu(hwnd),
                _ => {}
            },
            WM_UPDATE => {
                prefs::invalidate();
                // Never restart under the user's typing; hide() comes back here.
                if crate::update::installed() && !IsWindowVisible(hwnd).as_bool() {
                    crate::update::restart(prefs::is_open());
                    tray(NIM_DELETE);
                    let _ = DestroyWindow(hwnd);
                }
            }
            WM_INDEX_READY => {
                prefs::invalidate();
                if IsWindowVisible(hwnd).as_bool() {
                    with(|s| s.last_query = None);
                    refresh();
                }
            }
            // Windows switched light/dark or accent color: follow it for theme/accent = auto/system.
            WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
                let theme_change = msg == WM_DWMCOLORIZATIONCOLORCHANGED || (lp.0 != 0 && PCWSTR(lp.0 as _).to_string().is_ok_and(|s| s == "ImmersiveColorSet"));
                if theme_change {
                    apply();
                }
            }
            WM_DPICHANGED => {
                with(|s| s.dpi = (wp.0 & 0xFFFF) as u32);
                apply(); // fonts and icons at the new size
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                refresh();
            }
            WM_DESTROY => PostQuitMessage(0),
            m if m == TASKBAR_CREATED.get() => tray(NIM_ADD), // Explorer restarted
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}

fn paint(hwnd: HWND) {
    let mut wr = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut wr);
    }
    buffered(hwnd, |mem, bits, w, h| unsafe {
        let (mode, bg) = with(|s| {
            if s.liquid() {
                paint_glass(s, std::slice::from_raw_parts_mut(bits, (w * h * 4) as usize), wr.left, wr.top, w, h);
            }
            draw(s, mem, w, h);
            (s.finish_mode(), s.theme.bg)
        });
        let _ = GdiFlush();
        finish(std::slice::from_raw_parts_mut(bits, (w * h * 4) as usize), bg, mode);
    });
}

/// WM_PAINT into our own 32-bit top-down buffer (so the alpha channel can be set for the
/// backdrop), then one BitBlt. `f` gets the memory DC, the pixel pointer, width and height.
fn buffered(hwnd: HWND, f: impl FnOnce(HDC, *mut u8, i32, i32)) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let (w, h) = (rc.right.max(1), rc.bottom.max(1));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let mem = CreateCompatibleDC(Some(hdc));
            let old = SelectObject(mem, dib.into());
            f(mem, bits as *mut u8, w, h);
            let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
            let _ = DeleteDC(mem);
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

/// Glass background plus the translucent separator and selection capsule, before GDI draws text.
fn paint_glass(s: &mut State, px: &mut [u8], wx: i32, wy: i32, w: i32, h: i32) {
    if s.glass_cache.as_ref().is_none_or(|c| (c.0, c.1) != (w, h)) {
        let Some(bd) = s.backdrop.as_ref() else { return };
        let style = glass::Style {
            tint: s.theme.bg,
            opacity: s.cfg.glass_opacity,
            prismatic: s.cfg.glass_prismatic,
        };
        s.glass_cache = Some((w, h, glass::render(bd, wx, wy, w, h, s.dpi, style)));
    }
    if let Some((_, _, cached)) = &s.glass_cache {
        px.copy_from_slice(cached);
    }
    if s.rows.is_empty() {
        return;
    }
    let m = metrics(&s.cfg);
    let d = |v: i32| sc(v, s.dpi) as f32;
    let bar = d(m.bar);
    paint_shape(px, w, h, &Shape { r: [0.0, bar, w as f32, bar + d(1).max(1.0)], radius: 0.0, color: s.theme.text, alpha: 0.16, clip: None });
    let top = d(m.list_top) + s.sel as f32 * d(m.row);
    let r = [d(8), top + d(2), w as f32 - d(8), top + d(m.row) - d(2)];
    let round = (r[3] - r[1]) / 2.0;
    paint_shape(px, w, h, &Shape { r, radius: round, color: s.accent, alpha: 0.55, clip: None });
    // Glossy upper half of the capsule.
    paint_shape(px, w, h, &Shape { r: [r[0] + d(2), r[1] + d(1), r[2] - d(2), r[1] + round], radius: round, color: rgb(255, 255, 255), alpha: 0.14, clip: None });
}

#[derive(Clone, Copy)]
enum Finish {
    Opaque,
    /// Theme color at this % over the backdrop.
    Tint(u8),
}

/// GDI leaves alpha at 0. Background pixels become the translucent tint over the backdrop,
/// everything drawn on top becomes opaque. BGRA, premultiplied.
fn finish(px: &mut [u8], bg: COLORREF, mode: Finish) {
    let Finish::Tint(op) = mode else {
        px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        return;
    };
    let [r, g, b] = parts(bg);
    let a = op as u32 * 255 / 100;
    let pre = |v: u8| (v as u32 * a / 255) as u8;
    let tint = [pre(b), pre(g), pre(r), a as u8];
    for p in px.chunks_exact_mut(4) {
        if p[0] == b && p[1] == g && p[2] == r {
            p.copy_from_slice(&tint);
        } else {
            p[3] = 255;
        }
    }
}

pub(crate) struct Shape {
    pub r: [f32; 4],
    pub radius: f32,
    pub color: COLORREF,
    pub alpha: f32,
    pub clip: Option<RECT>,
}

/// Anti-aliased rounded rectangle (signed distance), blended into BGRA pixels.
fn paint_shape(px: &mut [u8], w: i32, h: i32, s: &Shape) {
    let [x0, y0, x1, y1] = s.r;
    let rad = s.radius.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let (hx, hy) = ((x1 - x0) / 2.0 - rad, (y1 - y0) / 2.0 - rad);
    let clip = s.clip.unwrap_or(RECT { left: 0, top: 0, right: w, bottom: h });
    let [r, g, b] = parts(s.color);
    let (ya, yb) = ((y0.floor() as i32).max(clip.top).max(0), (y1.ceil() as i32).min(clip.bottom).min(h));
    let (xa, xb) = ((x0.floor() as i32).max(clip.left).max(0), (x1.ceil() as i32).min(clip.right).min(w));
    for y in ya..yb {
        for x in xa..xb {
            let (qx, qy) = ((x as f32 + 0.5 - cx).abs() - hx, (y as f32 + 0.5 - cy).abs() - hy);
            let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad;
            let cov = (0.5 - dist).clamp(0.0, 1.0) * s.alpha;
            if cov <= 0.0 {
                continue;
            }
            let i = ((y * w + x) * 4) as usize;
            for (j, c) in [b, g, r].into_iter().enumerate() {
                px[i + j] = (px[i + j] as f32 + (c as f32 - px[i + j] as f32) * cov).round() as u8;
            }
        }
    }
}

unsafe fn draw(s: &mut State, dc: HDC, w: i32, h: i32) {
    unsafe {
        let m = metrics(&s.cfg);
        let dpi = s.dpi;
        let d = |v: i32| sc(v, dpi);
        let t = s.theme;
        let glass = s.liquid(); // background, separator and selection already painted by paint_glass()
        if !glass {
            fill(dc, RECT { left: 0, top: 0, right: w, bottom: h }, t.bg);
        }
        SetBkMode(dc, TRANSPARENT);
        text(dc, s.fonts.search, t.dim, "\u{E721}", RECT { left: d(14), top: 0, right: d(50), bottom: d(m.bar) }, DT_CENTER);
        draw_query(s, dc, w, d(m.bar));
        if s.rows.is_empty() {
            return;
        }
        if !glass {
            fill(dc, RECT { left: 0, top: d(m.bar), right: w, bottom: d(m.bar) + d(1).max(1) }, t.sep);
        }
        let sel_text = on(s.accent);
        for (i, row) in s.rows.iter().enumerate() {
            let top = d(m.list_top) + i as i32 * d(m.row);
            let r = RECT { left: d(8), top: top + d(2), right: w - d(8), bottom: top + d(m.row) - d(2) };
            let selected = i == s.sel;
            if selected && !glass {
                round_fill(dc, r, d(16), s.accent);
            }
            let (title_c, sub_c) = if selected { (sel_text, blend(sel_text, s.accent, 0.3)) } else { (t.text, t.dim) };
            let (ix, isz) = (r.left + d(12), d(m.icon));
            let iy = (r.top + r.bottom - isz) / 2;
            match row.icon {
                Some(bm) => blend_icon(dc, bm, ix + (d(32) - isz) / 2, iy, isz),
                None => text(dc, s.fonts.glyph, title_c, row.glyph, RECT { left: ix, top: iy, right: ix + d(32), bottom: iy + isz }, DT_CENTER),
            }
            let (tx, tr) = (r.left + d(56), r.right - d(100));
            let subtitle = if s.armed == Some(i) && selected { s.tr("Press Enter again to confirm", "Zum Bestätigen erneut Enter drücken") } else { row.subtitle.as_str() };
            if subtitle.is_empty() {
                text(dc, s.fonts.title, title_c, &row.title, RECT { left: tx, top: r.top, right: tr, bottom: r.bottom }, DT_END_ELLIPSIS);
            } else {
                let mid = (r.top + r.bottom) / 2 + d(2);
                text(dc, s.fonts.title, title_c, &row.title, RECT { left: tx, top: r.top + d(2), right: tr, bottom: mid }, DT_END_ELLIPSIS);
                text(dc, s.fonts.sub, sub_c, subtitle, RECT { left: tx, top: mid - d(1), right: tr, bottom: r.bottom - d(3) }, DT_PATH_ELLIPSIS);
            }
            text(dc, s.fonts.sub, sub_c, &row.kind, RECT { left: tr, top: r.top, right: r.right - d(12), bottom: r.bottom }, DT_RIGHT);
        }
    }
}

unsafe fn draw_query(s: &mut State, dc: HDC, w: i32, bar: i32) {
    unsafe {
        let dpi = s.dpi;
        let d = |v: i32| sc(v, dpi);
        let (x0, box_w) = (d(56), w - d(56) - d(20));
        let old = SelectObject(dc, s.fonts.query.into());
        let mut tm = TEXTMETRICW::default();
        let _ = GetTextMetricsW(dc, &mut tm);
        let (lh, ty) = (tm.tmHeight, (bar - tm.tmHeight) / 2);
        let caret_x = text_width(dc, &s.input.text[..s.input.caret.min(s.input.text.len())]);
        // Horizontal scroll keeps the caret inside the field.
        if text_width(dc, &s.input.text) <= box_w {
            s.scroll = 0;
        } else if caret_x - s.scroll > box_w {
            s.scroll = caret_x - box_w;
        } else if caret_x < s.scroll {
            s.scroll = caret_x;
        }
        let _ = IntersectClipRect(dc, x0 - d(2), 0, x0 + box_w + d(2), bar);
        if s.input.text.is_empty() {
            SetTextColor(dc, s.theme.hint);
            let _ = TextOutW(dc, x0, ty, &wide(s.tr("Spotlite Search", "Spotlite-Suche")));
        } else {
            let (lo, hi) = s.input.selection();
            if lo < hi {
                let (sx, ex) = (text_width(dc, &s.input.text[..lo]), text_width(dc, &s.input.text[..hi]));
                fill(dc, RECT { left: x0 + sx - s.scroll, top: ty, right: x0 + ex - s.scroll, bottom: ty + lh }, blend(s.accent, s.theme.bg, 0.45));
            }
            SetTextColor(dc, s.theme.text);
            let _ = TextOutW(dc, x0 - s.scroll, ty, &wide(&s.input.string()));
        }
        if s.caret_on {
            let cx = x0 + caret_x - s.scroll;
            fill(dc, RECT { left: cx, top: ty + d(3), right: cx + (d(3) / 2).max(2), bottom: ty + lh - d(3) }, s.accent);
        }
        let _ = SelectClipRgn(dc, None);
        SelectObject(dc, old);
    }
}

unsafe fn text(dc: HDC, font: HFONT, color: COLORREF, s: &str, mut r: RECT, extra: DRAW_TEXT_FORMAT) {
    unsafe {
        let old = SelectObject(dc, font.into());
        SetTextColor(dc, color);
        DrawTextW(dc, &mut wide(s), &mut r, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | extra);
        SelectObject(dc, old);
    }
}

unsafe fn fill(dc: HDC, r: RECT, c: COLORREF) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, &r, b);
        let _ = DeleteObject(b.into());
    }
}

unsafe fn round_fill(dc: HDC, r: RECT, radius: i32, c: COLORREF) {
    unsafe {
        let b = CreateSolidBrush(c);
        let ob = SelectObject(dc, b.into());
        let op = SelectObject(dc, GetStockObject(NULL_PEN));
        let _ = RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, radius, radius);
        SelectObject(dc, op);
        SelectObject(dc, ob);
        let _ = DeleteObject(b.into());
    }
}

unsafe fn blend_icon(dc: HDC, bm: HBITMAP, x: i32, y: i32, size: i32) {
    unsafe {
        let mut info = BITMAP::default();
        GetObjectW(bm.into(), size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as _));
        let src = CreateCompatibleDC(Some(dc));
        let old = SelectObject(src, bm.into());
        let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let _ = AlphaBlend(dc, x, y, size, size, src, 0, 0, info.bmWidth, info.bmHeight, bf);
        SelectObject(src, old);
        let _ = DeleteDC(src);
    }
}

fn parent(path: &str) -> String {
    std::path::Path::new(path).parent().map(|p| p.display().to_string()).unwrap_or_default()
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Alt+Space"), Some((MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32)));
        assert_eq!(parse_hotkey("strg + umschalt + k"), Some((MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, 'K' as u32)));
        assert_eq!(parse_hotkey("Win+F12"), Some((MOD_WIN | MOD_NOREPEAT, VK_F12.0 as u32)));
        assert_eq!(parse_hotkey("Alt"), None, "needs a key");
        assert_eq!(parse_hotkey("Alt+F25"), None);
        assert_eq!(parse_hotkey("Ctrl+Bogus"), None);
    }

    #[test]
    fn colors() {
        assert_eq!(accent_for("#FF0000"), rgb(255, 0, 0));
        assert_eq!(accent_for("pink"), hex(0xFF375F));
        assert_eq!(on(rgb(255, 214, 10)), rgb(20, 20, 22), "dark text on yellow");
        assert_eq!(on(hex(0x0A84FF)), rgb(255, 255, 255));
    }

    #[test]
    fn alpha_pass() {
        let bg = rgb(30, 30, 32);
        let mut px = [32, 30, 30, 0, 255, 255, 255, 0];
        finish(&mut px, bg, Finish::Tint(50));
        assert_eq!(px[3], 127, "background becomes translucent tint");
        assert_eq!(px[0], (32u32 * 127 / 255) as u8, "premultiplied");
        assert_eq!(px[7], 255, "text stays opaque");
    }
}
