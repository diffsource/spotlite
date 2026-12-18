//! User settings: `%APPDATA%\Spotlite\settings.ini`, plain `key = value` lines.
//! Re-read whenever the bar opens and the file changed, so edits apply without a restart.
use crate::catalog::IndexOptions;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::SystemTime;

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub hotkey: String,
    pub theme: String,
    pub accent: String,
    /// acrylic | liquid | mica | solid
    pub material: String,
    pub opacity: u8,
    /// Tint opacity for `liquid`, usually much lower than `opacity`.
    pub glass_opacity: u8,
    pub glass_prismatic: bool,
    pub corners: String,
    pub width: i32,
    pub position: i32,
    pub max_results: usize,
    pub font: String,
    pub font_size: i32,
    pub query_font_size: i32,
    pub show_paths: bool,
    pub web_search: String,
    pub calculator: bool,
    pub suggestions: bool,
    pub auto_update: bool,
    pub language: String,
    pub reindex_minutes: u64,
    pub index: IndexOptions,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: "Alt+Space".into(),
            theme: "auto".into(),
            accent: "system".into(),
            material: "acrylic".into(),
            opacity: 70,
            glass_opacity: 40,
            glass_prismatic: false,
            corners: "round".into(),
            width: 680,
            position: 20,
            max_results: 8,
            font: "Segoe UI".into(),
            font_size: 15,
            query_font_size: 24,
            show_paths: true,
            web_search: "google".into(),
            calculator: true,
            suggestions: true,
            auto_update: true,
            language: "auto".into(),
            reindex_minutes: 5,
            index: IndexOptions::default(),
        }
    }
}

pub const DEFAULT_FILE: &str = r"# Spotlite Einstellungen
# Änderungen gelten beim nächsten Öffnen der Suche. Zeilen mit # sind Kommentare.
# Datei löschen = Standardwerte wiederherstellen.

# Tastenkürzel, z. B. Alt+Space, Ctrl+Space, Ctrl+Shift+K, Win+F1
hotkey = Alt+Space

# Design: auto (wie Windows), dark, light, midnight, nord, rose
theme = auto
# Akzentfarbe: system (Windows-Akzent), blue, purple, pink, orange, green, teal, graphite oder #RRGGBB
accent = system
# Material: acrylic (Milchglas), liquid (Liquid Glass: klares Glas, am Rand wie eine Linse gebrochen),
#           mica (getönt vom Hintergrundbild), solid (deckend)
material = acrylic
# Deckkraft der Designfarbe über acrylic/mica in Prozent (0 = nur Glas, 100 = deckend)
opacity = 70
# Mindest-Tönung bei liquid; vor hellem/dunklem Hintergrund wird automatisch stärker getönt
glass_opacity = 40
# Prismenglas bei liquid: stärkere Lichtbrechung, Farbsäume und Spiegelungen am Rand
glass_prismatic = false
# Ecken: round, small, square
corners = round

# Fensterbreite in Punkten
width = 680
# Abstand vom oberen Bildschirmrand in Prozent
position = 20
# Maximale Anzahl Treffer
max_results = 8
# Schriftart, Schriftgröße der Treffer und des Suchfelds
font = Segoe UI
font_size = 15
query_font_size = 24
# Ordnerpfad unter Dateien anzeigen
show_paths = true

# Websuche: google, duckduckgo, bing, ecosia, startpage, off oder eine URL mit {q}
web_search = google
# Taschenrechner im Suchfeld (2+3*4)
calculator = true
# Bei leerer Suche die meistgenutzten Einträge zeigen
suggestions = true
# Updates von GitHub (diffsource/spotlite) automatisch installieren
auto_update = true
# Sprache: auto, de, en
language = auto

# --- Index ---
# Zusätzliche Ordner, mit ; getrennt (z. B. D:\Projekte; E:\Fotos)
extra_folders =
# Ordnernamen, die übersprungen werden
exclude = node_modules; __pycache__; site-packages; venv; .venv
# Versteckte Dateien einbeziehen
include_hidden = false
# .gitignore in Projekten beachten (überspringt Build-Ausgaben)
respect_gitignore = true
# Maximale Ordnertiefe
max_depth = 12
# Index frühestens nach so vielen Minuten neu aufbauen, und nur wenn sich in den Ordnern etwas geändert hat
reindex_minutes = 5
";

pub fn path() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Spotlite").join("settings.ini")
}

pub fn mtime() -> Option<SystemTime> {
    std::fs::metadata(path()).and_then(|m| m.modified()).ok()
}

/// Reads the settings file, creating it with commented defaults on first run.
pub fn load() -> Settings {
    let p = path();
    if !p.exists() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&p, DEFAULT_FILE);
    }
    // Lossy: a file saved as ANSI by some editor still parses (only umlauts in comments suffer).
    parse(&String::from_utf8_lossy(&std::fs::read(&p).unwrap_or_default()))
}

/// Unknown keys and invalid values are ignored (the default stays), so a typo never breaks the app.
pub fn parse(text: &str) -> Settings {
    let mut s = Settings::default();
    let (mut material_set, mut legacy_blur) = (false, true);
    for line in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim().to_lowercase(), v.trim());
        match k.as_str() {
            "hotkey" if !v.is_empty() => s.hotkey = v.into(),
            "theme" if !v.is_empty() => s.theme = v.to_lowercase(),
            "accent" if !v.is_empty() => s.accent = v.to_lowercase(),
            "corners" if !v.is_empty() => s.corners = v.to_lowercase(),
            "font" if !v.is_empty() => s.font = v.into(),
            "web_search" => s.web_search = v.into(),
            "language" if !v.is_empty() => s.language = v.to_lowercase(),
            "material" if !v.is_empty() => {
                s.material = v.to_lowercase();
                material_set = true;
            }
            "blur" => flag(v, &mut legacy_blur), // pre-`material` files
            "glass_opacity" => num(v, 0, 100, &mut s.glass_opacity),
            "glass_prismatic" => flag(v, &mut s.glass_prismatic),
            "show_paths" => flag(v, &mut s.show_paths),
            "calculator" => flag(v, &mut s.calculator),
            "suggestions" => flag(v, &mut s.suggestions),
            "auto_update" => flag(v, &mut s.auto_update),
            "include_hidden" => flag(v, &mut s.index.include_hidden),
            "respect_gitignore" => flag(v, &mut s.index.respect_gitignore),
            "opacity" => num(v, 0, 100, &mut s.opacity),
            "width" => num(v, 400, 2000, &mut s.width),
            "position" => num(v, 0, 80, &mut s.position),
            "max_results" => num(v, 1, 20, &mut s.max_results),
            "font_size" => num(v, 9, 30, &mut s.font_size),
            "query_font_size" => num(v, 12, 48, &mut s.query_font_size),
            "max_depth" => num(v, 1, 64, &mut s.index.max_depth),
            "reindex_minutes" => num(v, 1, 1440, &mut s.reindex_minutes),
            "extra_folders" => s.index.extra_folders = list(v).map(PathBuf::from).collect(),
            "exclude" => s.index.exclude = list(v).collect(),
            _ => {}
        }
    }
    if !material_set && !legacy_blur {
        s.material = "solid".into();
    }
    s
}

fn flag(v: &str, out: &mut bool) {
    match v.to_lowercase().as_str() {
        "true" | "yes" | "ja" | "on" | "1" => *out = true,
        "false" | "no" | "nein" | "off" | "0" => *out = false,
        _ => {}
    }
}

fn num<T: FromStr + PartialOrd>(v: &str, lo: T, hi: T, out: &mut T) {
    if let Ok(n) = v.parse::<T>() {
        if n >= lo && n <= hi {
            *out = n;
        }
    }
}

fn list(v: &str) -> impl Iterator<Item = String> + '_ {
    v.split(';').map(str::trim).filter(|x| !x.is_empty()).map(String::from)
}

/// Changes one key in the file, keeping every comment and the order of lines.
pub fn set(key: &str, value: &str) {
    let p = path();
    let text = std::fs::read_to_string(&p).unwrap_or_else(|_| DEFAULT_FILE.to_string());
    let _ = std::fs::write(&p, set_in_text(&text, key, value));
}

fn set_in_text(text: &str, key: &str, value: &str) -> String {
    let mut found = false;
    let mut out: Vec<String> = text
        .lines()
        .map(|l| {
            let t = l.trim_start();
            let hit = !found && !t.starts_with('#') && t.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key));
            if hit {
                found = true;
                format!("{key} = {value}")
            } else {
                l.to_string()
            }
        })
        .collect();
    if !found {
        out.push(format!("{key} = {value}"));
    }
    out.join("\n") + "\n"
}

/// Named engines or any URL containing {q}. None = web search off.
pub fn web_search_url(setting: &str) -> Option<(String, String)> {
    let s = setting.trim();
    let (name, url) = match s.to_lowercase().as_str() {
        "" | "off" | "aus" | "false" => return None,
        "google" => ("Google", "https://www.google.com/search?q={q}"),
        "duckduckgo" | "ddg" => ("DuckDuckGo", "https://duckduckgo.com/?q={q}"),
        "bing" => ("Bing", "https://www.bing.com/search?q={q}"),
        "ecosia" => ("Ecosia", "https://www.ecosia.org/search?q={q}"),
        "startpage" => ("Startpage", "https://www.startpage.com/do/search?q={q}"),
        _ if s.contains("{q}") && (s.starts_with("https://") || s.starts_with("http://")) => {
            let host = s.split('/').nth(2).unwrap_or(s);
            return Some((host.to_string(), s.to_string()));
        }
        _ => return None,
    };
    Some((name.into(), url.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_matches_defaults() {
        assert_eq!(parse(DEFAULT_FILE), Settings::default());
    }

    #[test]
    fn parses_and_ignores_garbage() {
        let s = parse("theme = Nord\nwidth = 99999\nblur = nein\nmax_results=12\nexclude = a; b ;\nbogus line\nfoo = bar\n# width = 500");
        assert_eq!(s.theme, "nord");
        assert_eq!(s.width, 680, "out-of-range keeps default");
        assert_eq!(s.material, "solid", "old `blur = false` still means opaque");
        assert!(!s.glass_prismatic, "older settings keep standard glass");
        assert_eq!(parse("blur = false\nmaterial = liquid").material, "liquid", "material wins");
        assert_eq!(s.max_results, 12);
        assert_eq!(s.index.exclude, ["a", "b"]);
    }

    #[test]
    fn set_keeps_comments() {
        let t = set_in_text("# theme = x\ntheme = dark\nwidth = 680\n", "theme", "rose");
        assert_eq!(t, "# theme = x\ntheme = rose\nwidth = 680\n");
        assert!(set_in_text("width = 1\n", "blur", "false").ends_with("blur = false\n"));
        let enabled = set_in_text("material = liquid\n", "glass_prismatic", "true");
        assert!(parse(&enabled).glass_prismatic);
        assert!(!parse(&set_in_text(&enabled, "glass_prismatic", "false")).glass_prismatic);
    }

    #[test]
    fn web_search() {
        assert_eq!(web_search_url("Google").unwrap().0, "Google");
        assert!(web_search_url("off").is_none());
        assert!(web_search_url("javascript:{q}").is_none(), "only http(s) URLs");
        assert_eq!(web_search_url("https://search.brave.com/search?q={q}").unwrap().0, "search.brave.com");
    }
}
