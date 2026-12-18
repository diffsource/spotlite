# Spotlite

A Spotlight-style launcher for Windows 10/11, written in Rust on plain Win32 + GDI.
One 2 MB exe, about 13 MB of memory while idle, no runtime to install.

- **Alt+Space** opens the bar. It searches Start-menu apps (including Store apps), files and folders.
- It ranks results by prefix, initials (`vsc` finds Visual Studio Code) and how often you open things.
- Calculator, web search, and system commands: lock, sleep, restart, shut down, empty the Recycle Bin.
- Six themes, any accent color, and four materials: acrylic, Liquid Glass with lens refraction, Mica, solid.
- A settings window in macOS style. Everything is also in `%APPDATA%\Spotlite\settings.ini`.
- German and English UI.
- In Settings → General, **Start with Windows** runs Spotlite in the notification area at sign-in. Turn on **Open search at sign-in** to also display the search bar.
- Updates itself from this repository's GitHub releases, checked against GitHub's SHA-256 checksum. It checks a minute after start and then daily, and restarts into the new version once the bar is closed. Turn it off with `auto_update = false` or in Settings → General.

## Build

```
cargo build --release
target\release\spotlite.exe              # runs in the tray
target\release\spotlite.exe --settings   # opens the settings window
target\release\spotlite.exe --selftest   # index build, timings
```

Design notes and roadmap: [PLAN.md](PLAN.md).
