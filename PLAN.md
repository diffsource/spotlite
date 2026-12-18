# Spotlite — Spotlight-style search for Windows

## Goal
One keystroke (`Alt+Space`), type, `Enter`. Instant, local, no web clutter, no ads.

## v2 (current): Rust + native Win32
| | C# / WPF (v1, in `csharp/`) | Rust + egui (tried) | **Rust + Win32/GDI (now)** |
|---|---|---|---|
| Private memory | 195 MB | 110 MB | **12–15 MB** |
| Working set | 315 MB | 150 MB | **32–40 MB** |
| Index build | 1.5 s | 0.6 s | **0.6–0.7 s** |
| Search per keystroke | 1–9 ms | 1.5–2.5 ms | **1.5–2.6 ms** |
| Binary | .NET 10 runtime + 0.2 MB | 8 MB | **1.9 MB, no runtime** |

egui was dropped: any GPU (OpenGL) context makes the Intel driver load its shader compiler
(`igc-default64.dll`, ~80 MB) into the process. Plain GDI needs no GPU context at all.

### Architecture
- `src/catalog.rs` — index, ranking, calculator, usage counts (unit-tested: `cargo test`).
- `src/win.rs` — Win32 helpers: Start-menu apps via `FOLDERID_AppsFolder`, shell icons, launch,
  clipboard, autostart, window styling.
- `src/ui.rs` — popup window, GDI painting with per-pixel alpha for the blur, themes, hotkey, tray menu.
- `src/input.rs` — search-field editing model (tested). `src/settings.rs` — settings.ini (tested).
- Dependencies: `windows`, `ignore`. Nothing else.

### Behaviour
- **Apps**: every Start menu app incl. Store apps (German names: Rechner, Einstellungen, Editor).
- **Files/folders**: Desktop, Documents, Downloads, Pictures, Music, Videos, OneDrive + `extra_folders`;
  parallel walk that respects `.gitignore`, skips hidden files and `exclude` names. Cap 300k entries.
- **Ranking**: prefix > initials (`vsc` = Visual Studio Code) > word start > substring.
  Loose fuzzy matches only for apps. Apps boosted; things you open often rise
  (`%LOCALAPPDATA%\Spotlite\usage.txt`).
- **Look**: material acrylic (frosted), liquid (`src/ui/glass.rs`: screen snapshot behind the bar, light blur,
  lens refraction with chromatic fringe along the edges, adaptive tint, lit rim, glass selection capsule),
  mica or solid (Windows 11 backdrops), 6 themes incl. `auto` (follows Windows light/dark live),
  accent from Windows or presets/hex, readable text on any accent, file-type labels (PDF, TXT...),
  German/English UI (auto from Windows language).
- **Search field**: own control (a Win32 EDIT can't sit on the blur): selection, Ctrl+arrows/Backspace/Delete,
  Ctrl+A/C/X/V, click to place caret, accent-colored blinking caret.
- **Index upkeep**: cached in `%LOCALAPPDATA%\Spotlite\index.txt` (loads in ~25 ms vs ~1.2 s walk), folders
  watched with `FindFirstChangeNotification`; a rebuild only runs when something changed (or hourly, for
  Store apps), on background-priority threads.
- **Empty query**: most-used items (`suggestions`).
- **Self-update** (`src/update.rs`): WinHTTP to the latest GitHub release, SHA-256 digest check, the running
  exe is renamed to `.old` and replaced; the restart waits for the old process (`--restarted`).
  `spotlite.exe --update` runs one update from a console.
- **Commands**: Lock, Sleep, Sign out, Restart, Shut down (Enter twice), Empty Recycle Bin, Spotlite Settings.
- **Extras**: calculator (`2+3*4`, Enter copies), web search (Google, DuckDuckGo, Bing, Ecosia, Startpage
  or any `https://...{q}` URL).

### Settings
Settings window (tray → "Einstellungen…", or `spotlite.exe --settings`): macOS-style sidebar
(General, Appearance, Window & Text, Index), cards with switches, segmented controls, sliders,
steppers, accent dots, a shortcut recorder and a folder picker. Every change is saved at once.
`src/ui/prefs.rs`: immediate-mode drawing, anti-aliased shapes painted into the pixel buffer, GDI text.

Storage: `%APPDATA%\Spotlite\settings.ini`, created with German comments on first run. Applied the next time
the bar opens; no restart. Tray menu has quick switches (theme, accent, material, web search) and
the window can open the file in an editor. Invalid values are ignored, deleting the file restores defaults.

| Key | Default | |
|---|---|---|
| hotkey | Alt+Space | e.g. Ctrl+Shift+K, Win+F1 (Alt+Space falls back to Ctrl+Space if taken) |
| theme | auto | dark, light, midnight, nord, rose |
| accent | system | blue, purple, pink, orange, green, teal, graphite, #RRGGBB |
| material / opacity / glass_opacity | acrylic / 70 / 40 | acrylic, liquid, mica, solid; tint % (glass_opacity for liquid) |
| corners | round | small, square |
| width / position / max_results | 680 / 20 / 8 | position = % from top |
| font / font_size / query_font_size | Segoe UI / 15 / 24 | row height follows font size |
| show_paths / calculator / web_search / language | true / true / google / auto | |
| extra_folders / exclude / include_hidden / respect_gitignore / max_depth / reindex_minutes | | index; a change triggers a rebuild |

### Build / run
```
cargo test --release
cargo build --release
target\release\spotlite.exe                 # tray app
target\release\spotlite.exe --show code     # open immediately with a query
target\release\spotlite.exe --selftest      # real index build + timings, exit 0 = pass
```
Stop the running app before `cargo build` (the exe is locked while it runs). Copy the exe somewhere
stable before ticking "Start with Windows" — it registers the exe's current path.

## Roadmap
1. Incremental index updates from `ReadDirectoryChangesW` events instead of a full rebuild on change.
2. Content search: query the Windows Search index (`SystemIndex`) for text inside documents.
3. Quick Look: `Space` opens a preview pane via shell preview handlers.
4. IME composition inline (today: floating IME window).
5. Commands: unit/currency conversion, system actions (lock, sleep), clipboard history.
