//! Thin Win32 layer: app enumeration, shell icons, launching, window placement, autostart.
use std::os::windows::ffi::OsStrExt;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

/// False if another Spotlite is already running.
pub fn single_instance() -> bool {
    unsafe {
        let mutex = CreateMutexW(None, true, w!("Spotlite.SingleInstance")); // handle lives as long as the process
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        if let Ok(h) = mutex {
            let _ = CloseHandle(h); // so a retry sees the mutex vanish once the other process quits
        }
        false
    }
}

unsafe fn take_pwstr(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

/// (display name, AppsFolder parsing name) for every Start menu app, Store apps included.
pub fn apps() -> Vec<(String, String)> {
    com_init();
    let mut out = Vec::new();
    unsafe {
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else { return out };
        let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        let mut seen = std::collections::HashSet::new();
        loop {
            let mut buf = [None];
            let mut fetched = 0;
            if items.Next(&mut buf, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = buf[0].take() else { break };
            let (Ok(name), Ok(id)) = (item.GetDisplayName(SIGDN_NORMALDISPLAY), item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING)) else {
                continue;
            };
            let (name, id) = (take_pwstr(name), take_pwstr(id));
            if name.to_lowercase().contains("uninstall") || !seen.insert(name.to_lowercase()) {
                continue;
            }
            out.push((name, id));
        }
    }
    out
}

/// Read top-down BGRA directly while the captured DIB is alive.
pub fn capture_screen<T>(x: i32, y: i32, w: i32, h: i32, read: impl FnOnce(&[u8]) -> T) -> Option<T> {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let out = CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok().and_then(|dib| {
            let old = SelectObject(mem, dib.into());
            let ok = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY).is_ok();
            let _ = GdiFlush();
            let v = ok.then(|| read(std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize)));
            SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
            v
        });
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        out
    }
}

/// 32-bit top-down DIB section holding premultiplied BGRA pixels.
pub fn bitmap_from_bgra(w: i32, h: i32, bgra: &[u8]) -> Option<HBITMAP> {
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let hbm = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
        Some(hbm)
    }
}

/// Shell icon (premultiplied alpha) for a path or `shell:AppsFolder\id`, as a DIB section for AlphaBlend.
pub fn icon_bitmap(shell_path: &str, size: i32) -> Option<HBITMAP> {
    let ([w, h], px) = icon_pixels(shell_path, size)?;
    bitmap_from_bgra(w, h, &px)
}

fn icon_pixels(shell_path: &str, size: i32) -> Option<([i32; 2], Vec<u8>)> {
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(shell_path), None).ok()?;
        let hbm = f.GetImage(SIZE { cx: size, cy: size }, SIIGBF_BIGGERSIZEOK | SIIGBF_ICONONLY).ok()?;
        let mut bm = BITMAP::default();
        GetObjectW(hbm.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _));
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; (w.max(0) * h.max(0) * 4) as usize];
        let dc = GetDC(None);
        let lines = GetDIBits(dc, hbm, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bmi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(hbm.into());
        if lines == 0 || px.is_empty() {
            return None;
        }
        if px.chunks_exact(4).all(|p| p[3] == 0) {
            px.chunks_exact_mut(4).for_each(|p| p[3] = 255); // old 24-bit icons carry no alpha
        }
        Some(([w, h], px))
    }
}

/// 32x32 white magnifier for the tray, drawn in code so there is no icon file to ship.
pub fn magnifier_icon() -> HICON {
    let n = 32i32;
    let mut px = vec![0u8; (n * n * 4) as usize];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = ((fx - 13.0).powi(2) + (fy - 13.0).powi(2)).sqrt();
            let ring = (d - 9.0).abs() < 2.2;
            let handle = fx > 18.0 && fy > 18.0 && (fx - fy).abs() < 3.2 && fx < 29.0;
            if ring || handle {
                px[((y * n + x) * 4) as usize..][..4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
    }
    unsafe {
        let color = bitmap_from_bgra(n, n, &px).unwrap_or_default();
        let mask = CreateBitmap(n, n, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        CreateIconIndirect(&info).unwrap_or_default()
    }
}

/// Windows folder picker. Runs a modal loop: callers must not hold UI state borrows.
pub fn pick_folder(owner: HWND) -> Option<String> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(d.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        d.Show(Some(owner)).ok()?;
        Some(take_pwstr(d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?))
    }
}

pub fn copy_text(s: &str) {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    let w: Vec<u16> = s.encode_utf16().chain([0]).collect();
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                let _ = GlobalUnlock(h);
                let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(h.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

pub fn open(target: &str) {
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(target), None, None, SW_SHOWNORMAL);
    }
}

pub fn reveal(path: &str) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn();
}

/// Centers the window horizontally on the monitor under the mouse, `top_pct` % down from the top.
pub fn place_on_cursor_monitor(h: HWND, top_pct: i32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi);
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        let wa = mi.rcWork;
        let x = wa.left + (wa.right - wa.left - (r.right - r.left)) / 2;
        let y = wa.top + (wa.bottom - wa.top) * top_pct / 100;
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

fn dwm_set<T>(h: HWND, attr: DWMWINDOWATTRIBUTE, v: T) -> bool {
    unsafe { DwmSetWindowAttribute(h, attr, &v as *const T as _, size_of::<T>() as u32).is_ok() }
}

/// Corners, border, dark/light frame and the system backdrop (acrylic | mica; anything else = none,
/// e.g. liquid glass, which ui.rs renders itself).
/// Returns true if a see-through backdrop is active.
pub fn style_window(h: HWND, border: COLORREF, corners: &str, dark: bool, material: &str) -> bool {
    let pref = match corners {
        "square" => DWMWCP_DONOTROUND,
        "small" => DWMWCP_ROUNDSMALL,
        _ => DWMWCP_ROUND,
    };
    dwm_set(h, DWMWA_WINDOW_CORNER_PREFERENCE, pref);
    dwm_set(h, DWMWA_BORDER_COLOR, border);
    dwm_set(h, DWMWA_USE_IMMERSIVE_DARK_MODE, BOOL::from(dark));
    let backdrop = match material {
        "acrylic" => DWMSBT_TRANSIENTWINDOW,
        "mica" => DWMSBT_MAINWINDOW,
        _ => DWMSBT_NONE,
    };
    let see_through = backdrop != DWMSBT_NONE;
    // The backdrop needs the frame extended over the whole client area; ui.rs then paints with per-pixel alpha.
    let m = if see_through { -1 } else { 0 };
    let margins = windows::Win32::UI::Controls::MARGINS { cxLeftWidth: m, cxRightWidth: m, cyTopHeight: m, cyBottomHeight: m };
    let extended = unsafe { DwmExtendFrameIntoClientArea(h, &margins).is_ok() };
    see_through && extended && dwm_set(h, DWMWA_SYSTEMBACKDROP_TYPE, backdrop)
}

fn reg_dword(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut size = 4u32;
    let ok = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut size)) };
    ok.is_ok().then_some(v)
}

/// Windows "app mode" is dark.
pub fn system_dark() -> bool {
    reg_dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("AppsUseLightTheme")) == Some(0)
}

/// The user's Windows accent color.
pub fn system_accent() -> Option<COLORREF> {
    // Stored as 0xAABBGGRR, the same byte order as COLORREF.
    reg_dword(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor")).map(|v| COLORREF(v & 0x00FF_FFFF))
}

pub fn german_ui() -> bool {
    unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() & 0x3FF == 0x07 }
}

pub fn paste_text() -> Option<String> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    unsafe {
        OpenClipboard(None).ok()?;
        let mut out = None;
        if let Ok(h) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if !p.is_null() {
                let len = (0..).take_while(|&i| *p.add(i) != 0).count();
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, len)));
                let _ = GlobalUnlock(g);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_SPOTLITE: PCWSTR = w!("Spotlite");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Autostart {
    Off,
    Tray,
    Search,
}

pub fn autostart() -> Autostart {
    let mut size = 0;
    unsafe {
        if !RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_SPOTLITE, RRF_RT_REG_SZ, None, None, Some(&mut size)).is_ok() {
            return Autostart::Off;
        }
        let mut command = vec![0u16; (size as usize).div_ceil(2) + 1];
        size = (command.len() * 2) as u32;
        if !RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_SPOTLITE, RRF_RT_REG_SZ, None, Some(command.as_mut_ptr().cast()), Some(&mut size)).is_ok() {
            return Autostart::Off;
        }
        autostart_mode(&command)
    }
}

fn autostart_mode(command: &[u16]) -> Autostart {
    let command = command.split(|&unit| unit == 0).next().unwrap_or_default();
    let command = String::from_utf16_lossy(command);
    if command.trim().is_empty() {
        Autostart::Off
    } else if command.trim_end().ends_with(" --show") {
        Autostart::Search
    } else {
        Autostart::Tray
    }
}

fn autostart_command(exe: &std::path::Path, mode: Autostart) -> Vec<u16> {
    let mut command = std::ffi::OsString::from("\"");
    command.push(exe);
    command.push("\"");
    if mode == Autostart::Search {
        command.push(" --show");
    }
    command.encode_wide().chain([0]).collect()
}

pub fn set_autostart(mode: Autostart) -> std::io::Result<()> {
    let status = if mode == Autostart::Off {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_SPOTLITE) }
    } else {
        let exe = std::env::current_exe()?;
        let command = autostart_command(&exe, mode);
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_SPOTLITE, REG_SZ.0, Some(command.as_ptr().cast()), (command.len() * 2) as u32) }
    };
    if status.is_ok() || (mode == Autostart::Off && status == ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(status.0 as i32))
    }
}

#[cfg(test)]
#[test]
fn autostart_commands_keep_legacy_tray_mode_and_support_search() {
    let exe = std::path::Path::new(r"C:\Programme\Spotlite für Windows\Spotlite.exe");
    let tray = autostart_command(exe, Autostart::Tray);
    let search = autostart_command(exe, Autostart::Search);
    assert_eq!(autostart_mode(&tray), Autostart::Tray);
    assert_eq!(autostart_mode(&search), Autostart::Search);
    assert_eq!(autostart_mode(&[0]), Autostart::Off);
    assert_eq!(String::from_utf16_lossy(&search[..search.len() - 1]), format!("\"{}\" --show", exe.display()));
}

/// Lowers CPU and I/O priority of the calling thread (once per thread), for the indexer.
pub fn background_thread() {
    thread_local!(static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if !DONE.replace(true) {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
        }
    }
}

/// Stops its watcher thread when dropped.
pub struct Watcher(HANDLE);
unsafe impl Send for Watcher {}
impl Drop for Watcher {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(self.0); // the thread closes the handle
        }
    }
}

/// Calls `on_change` whenever a file or folder is created, deleted or renamed below one of `dirs`.
/// One thread, no polling: it sleeps in WaitForMultipleObjects.
pub fn watch_dirs(dirs: &[std::path::PathBuf], on_change: impl Fn() + Send + 'static) -> Option<Watcher> {
    unsafe {
        let stop = CreateEventW(None, true, false, None).ok()?;
        let mut handles = vec![stop.0 as isize];
        for d in dirs.iter().take(63) {
            if let Ok(h) = FindFirstChangeNotificationW(&HSTRING::from(d.as_os_str()), true, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME) {
                handles.push(h.0 as isize);
            }
        }
        std::thread::spawn(move || {
            let mut hs: Vec<HANDLE> = handles.iter().map(|&h| HANDLE(h as _)).collect();
            loop {
                let i = WaitForMultipleObjects(&hs, false, INFINITE).0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
                if i == 0 {
                    break;
                }
                if i < hs.len() {
                    on_change();
                    if FindNextChangeNotification(hs[i]).is_ok() {
                        continue;
                    }
                }
                // Folder deleted or wait failed: keep waiting for the stop event only.
                for h in hs.drain(1..) {
                    let _ = FindCloseChangeNotification(h);
                }
            }
            for h in hs.drain(1..) {
                let _ = FindCloseChangeNotification(h);
            }
            let _ = CloseHandle(hs[0]);
        });
        Some(Watcher(stop))
    }
}

/// Built-in commands. Callers confirm the destructive ones first.
pub fn run_command(id: &str) {
    use std::os::windows::process::CommandExt;
    let shutdown = |arg: &str| {
        let _ = std::process::Command::new("shutdown").args([arg, "/t", "0"]).creation_flags(0x0800_0000).spawn(); // CREATE_NO_WINDOW
    };
    unsafe {
        match id {
            "lock" => {
                let _ = windows::Win32::System::Shutdown::LockWorkStation();
            }
            "sleep" => {
                let _ = windows::Win32::System::Power::SetSuspendState(0, 0, 0);
            }
            "signout" => {
                use windows::Win32::System::Shutdown::*;
                let _ = ExitWindowsEx(EWX_LOGOFF, SHTDN_REASON_FLAG_PLANNED);
            }
            "restart" => shutdown("/r"),
            "shutdown" => shutdown("/s"),
            "emptybin" => {
                let _ = SHEmptyRecycleBinW(None, None, 0); // Windows shows its own confirmation
            }
            _ => {}
        }
    }
}
