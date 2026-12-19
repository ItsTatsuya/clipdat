use std::path::PathBuf;

use anyhow::{anyhow, Result};

/// Finds a bundled tool: next to the exe (`bin\` or same folder), or the repo's `bin\` in dev builds.
pub fn sidecar(name: &str) -> Result<PathBuf> {
    let file = format!("{name}.exe");
    let mut candidates = Vec::new();
    if let Ok(dir) = std::env::var("CLIPDAT_BIN_DIR") {
        candidates.push(PathBuf::from(dir).join(&file));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        candidates.push(dir.join("bin").join(&file));
        candidates.push(dir.join(&file));
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin").join(&file));
    candidates
        .into_iter()
        .find(|p| p.exists())
        .ok_or_else(|| anyhow!("{file} not found (run scripts/fetch-deps.ps1)"))
}

/// A command for a sidecar that never flashes a console window.
pub fn sidecar_cmd(name: &str) -> Result<tokio::process::Command> {
    crate::perf::SPAWNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    crate::perf::perf!("spawn {name}");
    let mut c = tokio::process::Command::new(sidecar(name)?);
    // No stdin: ffmpeg would read keystrokes from it as commands.
    c.creation_flags(0x0800_0000).kill_on_drop(true).stdin(std::process::Stdio::null());
    Ok(c)
}

pub fn reveal_in_explorer(path: &str) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer")
        .raw_arg(format!("/select,\"{}\"", path.replace('/', "\\")))
        .spawn();
}

pub fn open_folder(path: &std::path::Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

pub fn open_default_apps_settings() {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", &format!("ms-settings:defaultapps?registeredAppUser={}", crate::channel::NAME_URL)])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn();
}

#[cfg(windows)]
mod win {
    use std::sync::{
        atomic::{AtomicIsize, Ordering::Relaxed},
        OnceLock,
    };
    use windows::core::w;
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{GetStockObject, BLACK_BRUSH, HBRUSH},
        System::LibraryLoader::GetModuleHandleW,
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        UI::{
            Accessibility::{SetWinEventHook, HWINEVENTHOOK},
            HiDpi::GetDpiForSystem,
            Input::KeyboardAndMouse::ReleaseCapture,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, GetParent,
                GetWindowThreadProcessId, PostMessageW, RegisterClassW, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow,
                EVENT_OBJECT_LOCATIONCHANGE, GWL_STYLE, HTCAPTION, MSG, OBJID_WINDOW, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SW_SHOWNA, WINEVENT_OUTOFCONTEXT, WM_APP, WM_NCLBUTTONDOWN,
                WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_DISABLED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
            },
        },
    };

    struct Job(HANDLE);
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    fn job() -> Option<&'static Job> {
        static JOB: OnceLock<Option<Job>> = OnceLock::new();
        JOB.get_or_init(|| unsafe {
            let h = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .ok()?;
            Some(Job(h))
        })
        .as_ref()
    }

    /// Children die with us, even if the app crashes.
    pub fn bind_to_job(child: &tokio::process::Child) {
        if let (Some(job), Some(raw)) = (job(), child.raw_handle()) {
            unsafe {
                let _ = AssignProcessToJobObject(job.0, HANDLE(raw));
            }
        }
    }

    /// Posted to the video host: become a child of the window in `wparam`, and fit into it again.
    const ATTACH: u32 = WM_APP + 1;
    const FIT: u32 = WM_APP + 2;
    /// A black window that fills the app's, and in it the one mpv draws into.
    static HOST: AtomicIsize = AtomicIsize::new(0);
    static STAGE: AtomicIsize = AtomicIsize::new(0);
    /// The space around the stage: left and right, top, bottom (physical pixels).
    static INSET: std::sync::Mutex<Inset> = std::sync::Mutex::new((0, 0, 0));
    pub type Inset = (i32, i32, i32);

    /// The window mpv draws into. It exists before the app's own window does, so the video can load
    /// while the interface is still starting; `attach_video` then puts it inside that window.
    ///
    /// It has its own thread: mpv's window is a child of it, and creating one waits for the
    /// parent's thread, which must not be the busy main thread. It's disabled, so it and mpv's
    /// window never take input and every click reaches the GPUI layer above them.
    pub fn video_host() -> isize {
        let (tx, rx) = std::sync::mpsc::channel();
        let run = move || unsafe {
            let instance = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(host_proc),
                hInstance: instance,
                lpszClassName: w!("ClipdatVideo"),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                ..Default::default()
            };
            RegisterClassW(&class);
            // About the size it will have, so mpv doesn't start with a resize.
            let s = GetDpiForSystem() as f64 / 96.0;
            let (w, h) = ((1360.0 * s) as i32, (765.0 * s) as i32);
            let style = WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_DISABLED;
            let host = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("ClipdatVideo"), None, style, 0, 0, w, h, None, None, Some(instance), None);
            let style = WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_DISABLED;
            let stage = host.as_ref().ok().and_then(|p| CreateWindowExW(Default::default(), w!("ClipdatVideo"), None, style, 0, 0, w, h, Some(*p), None, Some(instance), None).ok());
            let host = host.map_or(0, |h| h.0 as isize);
            let stage = stage.map_or(0, |h| h.0 as isize);
            HOST.store(host, Relaxed);
            STAGE.store(stage, Relaxed);
            let _ = tx.send(stage);
            let mut msg = MSG::default();
            while host != 0 && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                DispatchMessageW(&msg);
            }
        };
        match std::thread::Builder::new().name("clipdat-video".into()).spawn(run) {
            Ok(_) => rx.recv().unwrap_or(0),
            Err(_) => 0,
        }
    }

    /// Shows the video host inside `window`. Posted, as `SetParent` would re-enter GPUI.
    pub fn attach_video(window: isize) {
        unsafe {
            let _ = PostMessageW(Some(HWND(HOST.load(Relaxed) as _)), ATTACH, WPARAM(window as usize), LPARAM(0));
        }
    }

    unsafe extern "system" fn host_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            ATTACH => {}
            FIT => {
                if let Ok(window) = GetParent(h) {
                    fill_window(window);
                }
                return LRESULT(0);
            }
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
        let window = HWND(wp.0 as _);
        SetWindowLongPtrW(h, GWL_STYLE, (WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_DISABLED).0 as isize);
        if SetParent(h, Some(window)).is_ok() {
            // Follows the window's size. mpv follows the host's in the same way.
            let mut process = 0;
            let thread = GetWindowThreadProcessId(window, Some(&mut process));
            SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(window_moved), process, thread, WINEVENT_OUTOFCONTEXT);
            fill_window(window);
            let _ = ShowWindow(h, SW_SHOWNA);
        }
        LRESULT(0)
    }

    unsafe extern "system" fn window_moved(_: HWINEVENTHOOK, _: u32, h: HWND, object: i32, _: i32, _: u32, _: u32) {
        if object == OBJID_WINDOW.0 {
            fill_window(h);
        }
    }

    /// Makes the video host as big as `window`, if that is the one it's in, and the stage as big as
    /// the space around it allows.
    unsafe fn fill_window(window: HWND) {
        let host = HWND(HOST.load(Relaxed) as _);
        if GetParent(host) != Ok(window) {
            return;
        }
        let mut r = RECT::default();
        // Nothing while it's minimized.
        if GetClientRect(window, &mut r).is_err() || r.right <= 0 || r.bottom <= 0 {
            return;
        }
        let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER;
        let _ = SetWindowPos(host, None, 0, 0, r.right, r.bottom, flags);
        let (x, top, bottom) = *INSET.lock().unwrap();
        let (w, h) = ((r.right - 2 * x).max(16), (r.bottom - top - bottom).max(16));
        let _ = SetWindowPos(HWND(STAGE.load(Relaxed) as _), None, x, top, w, h, flags);
    }

    /// Where the video goes inside the window, and where that goes if it moves too. Together, so
    /// the video keeps its size while the window grows around it.
    ///
    /// Must not run inside a GPUI handler, see `set_window_rect`.
    pub fn place_video(hwnd: isize, inset: Inset, window: Option<WinRect>) {
        *INSET.lock().unwrap() = inset;
        if let Some(r) = window {
            set_window_rect(hwnd, r);
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(HOST.load(Relaxed) as _)), FIT, WPARAM(0), LPARAM(0));
        }
    }

    /// Starts a native window move, as if the user grabbed the title bar.
    ///
    /// Posted, never sent: `SendMessage` would run Windows' modal move loop *inside* the GPUI
    /// mouse handler that calls this, while the app is borrowed. The loop's WM_MOVE / WM_PAINT
    /// callbacks then re-borrow it and the app aborts. Posting runs the loop after the handler returns.
    pub fn begin_window_drag(hwnd: isize) {
        unsafe {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let _ = ReleaseCapture();
            let lp = ((p.y as u16 as isize) << 16) | (p.x as u16 as isize);
            let _ = PostMessageW(Some(HWND(hwnd as _)), WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(lp));
        }
    }

    /// The window rect the last fit produced, and the client area it was aiming for.
    type Fit = ((i32, i32, i32, i32), f64);
    static LAST_FIT: std::sync::Mutex<Option<Fit>> = std::sync::Mutex::new(None);

    /// Where the window goes so its client area has the video's aspect ratio (no black bars), from
    /// where it is now. `None` if it's there already.
    /// Keeps roughly the same on-screen area and centre, stays inside the monitor's work area
    /// and never goes below `min` (physical pixels). Skips maximized windows.
    pub fn fit_to_aspect(hwnd: isize, aspect: f64, min: (i32, i32)) -> Option<(WinRect, WinRect)> {
        use windows::Win32::{
            Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST},
            UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsZoomed},
        };
        if !(aspect.is_finite() && aspect > 0.0) {
            return None;
        }
        let h = HWND(hwnd as _);
        unsafe {
            if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
                return None;
            }
            let (mut wr, mut cr) = (RECT::default(), RECT::default());
            if GetWindowRect(h, &mut wr).is_err() || GetClientRect(h, &mut cr).is_err() {
                return None;
            }
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                return None;
            }
            let work = mi.rcWork;
            // Frame thickness around the client area (zero or near-zero with GPUI's custom titlebar).
            let fx = (wr.right - wr.left) - (cr.right - cr.left);
            let fy = (wr.bottom - wr.top) - (cr.bottom - cr.top);
            let max_w = ((work.right - work.left) as f64 * 0.92) - fx as f64;
            let max_h = ((work.bottom - work.top) as f64 * 0.92) - fy as f64;

            // Same area as now, new shape. If the window is still exactly where our last fit put
            // it, reuse the area that fit aimed for: a fit clamped by the screen or the minimum
            // size must not shrink (or grow) every window after it. A manual resize resets this.
            let now = (wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);
            let area = match *LAST_FIT.lock().unwrap() {
                Some((rect, area)) if rect == now => area,
                _ => ((cr.right - cr.left) as f64 * (cr.bottom - cr.top) as f64).max(1.0),
            };
            let mut w = (area * aspect).sqrt();
            let mut hh = w / aspect;
            // Shrink to fit the screen, then grow to the minimum (the UI needs room).
            let s = (max_w / w).min(max_h / hh).min(1.0);
            w *= s;
            hh *= s;
            let g = (min.0 as f64 / w).max(min.1 as f64 / hh).max(1.0);
            w *= g;
            hh *= g;
            let (w, hh) = (w.min(max_w).round() as i32 + fx, hh.min(max_h).round() as i32 + fy);

            let cx = (wr.left + wr.right) / 2;
            let cy = (wr.top + wr.bottom) / 2;
            let x = (cx - w / 2).clamp(work.left, (work.right - w).max(work.left));
            let y = (cy - hh / 2).clamp(work.top, (work.bottom - hh).max(work.top));
            *LAST_FIT.lock().unwrap() = Some(((x, y, w, hh), area));
            ((x, y, w, hh) != now).then_some((now, (x, y, w, hh)))
        }
    }

    pub type WinRect = (i32, i32, i32, i32);

    pub fn window_rect(hwnd: isize) -> Option<WinRect> {
        let mut r = RECT::default();
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(HWND(hwnd as _), &mut r).ok()? };
        Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
    }

    /// Moves and resizes the window.
    ///
    /// Must not run inside a GPUI handler: SetWindowPos sends WM_SIZE synchronously, and GPUI
    /// would re-enter the app while it is borrowed. Call it from a spawned foreground task.
    pub fn set_window_rect(hwnd: isize, (x, y, w, h): WinRect) {
        use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsZoomed};
        let win = HWND(hwnd as _);
        unsafe {
            if !IsZoomed(win).as_bool() && !IsIconic(win).as_bool() {
                let _ = SetWindowPos(win, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    /// The window `by` physical pixels taller, as far as the screen allows, so the clip controls
    /// don't shrink the video. Returns its place now and then.
    pub fn taller(hwnd: isize, by: i32) -> Option<(WinRect, WinRect)> {
        use windows::Win32::{
            Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST},
            UI::WindowsAndMessaging::{IsIconic, IsZoomed},
        };
        let h = HWND(hwnd as _);
        unsafe {
            if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
                return None;
            }
            let before = window_rect(hwnd)?;
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                return None;
            }
            let (x, y, w, hh) = before;
            let (top, bottom) = (mi.rcWork.top, mi.rcWork.bottom);
            let tall = (hh + by).min(bottom - top).max(hh);
            let y = if y + tall > bottom { (bottom - tall).max(top.min(y)) } else { y };
            Some((before, (x, y, w, tall)))
        }
    }

    /// False if the user turned off animation effects in Windows.
    pub fn animations_enabled() -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
        let mut on = windows::core::BOOL(1);
        unsafe {
            let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        }
        on.as_bool()
    }

    pub fn keep_on_top(hwnd: isize, on: bool) {
        use windows::Win32::UI::WindowsAndMessaging::{HWND_NOTOPMOST, HWND_TOPMOST};
        let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        unsafe {
            let _ = SetWindowPos(HWND(hwnd as _), Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Blinks the taskbar button until the window is looked at.
    pub fn ask_for_attention(hwnd: isize) {
        use windows::Win32::UI::WindowsAndMessaging::{FlashWindowEx, GetForegroundWindow, FLASHWINFO, FLASHW_TIMERNOFG, FLASHW_TRAY};
        let h = HWND(hwnd as _);
        unsafe {
            if GetForegroundWindow() != h {
                let info = FLASHWINFO { cbSize: std::mem::size_of::<FLASHWINFO>() as u32, hwnd: h, dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG, uCount: 3, dwTimeout: 0 };
                let _ = FlashWindowEx(&info);
            }
        }
    }

    pub fn play_done_sound() {
        use windows::Win32::{System::Diagnostics::Debug::MessageBeep, UI::WindowsAndMessaging::MB_ICONASTERISK};
        unsafe {
            let _ = MessageBeep(MB_ICONASTERISK);
        }
    }

    /// Put files on the clipboard the way Explorer's "Copy" does (CF_HDROP),
    /// so Ctrl+V in Discord attaches them.
    pub fn copy_files_to_clipboard(paths: &[String]) -> anyhow::Result<()> {
        use windows::Win32::{
            System::{
                DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
                Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT},
                Ole::CF_HDROP,
            },
            UI::Shell::DROPFILES,
        };
        let mut wide: Vec<u16> = Vec::new();
        for p in paths {
            wide.extend(p.encode_utf16());
            wide.push(0);
        }
        wide.push(0);
        let header = std::mem::size_of::<DROPFILES>();
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, header + wide.len() * 2)?;
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                let _ = GlobalFree(Some(h));
                anyhow::bail!("out of memory");
            }
            let df = p as *mut DROPFILES;
            (*df).pFiles = header as u32;
            (*df).fWide = true.into();
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, p.add(header), wide.len() * 2);
            let _ = GlobalUnlock(h);
            let mut opened = false;
            for _ in 0..20 {
                if OpenClipboard(None).is_ok() {
                    opened = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            if !opened {
                let _ = GlobalFree(Some(h));
                anyhow::bail!("clipboard is busy");
            }
            let _ = EmptyClipboard();
            let r = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(h.0)));
            let _ = CloseClipboard();
            // The clipboard owns the memory only if it took it.
            if r.is_err() {
                let _ = GlobalFree(Some(h));
            }
            r?;
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use win::{
    animations_enabled, ask_for_attention, attach_video, begin_window_drag, bind_to_job, copy_files_to_clipboard, fit_to_aspect,
    keep_on_top, place_video, play_done_sound, set_window_rect, taller, video_host, window_rect, Inset, WinRect,
};

pub const VIDEO_EXT: &[&str] = &[
    "mp4", "mkv", "mov", "webm", "avi", "m4v", "ts", "m2ts", "flv", "wmv", "mpg", "mpeg", "3gp", "ogv",
];

/// Registers Clipdat as a video player for the current user (HKCU, no admin needed),
/// so it shows up in Windows Settings → Default apps.
pub fn register_file_types() -> Result<()> {
    use crate::channel::{EXE, NAME, PROG_ID};
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let classes = hkcu.open_subkey_with_flags("Software\\Classes", winreg::enums::KEY_ALL_ACCESS)?;
    let (prog, _) = classes.create_subkey(PROG_ID)?;
    prog.set_value("", &format!("Video ({NAME})"))?;
    prog.create_subkey("DefaultIcon")?.0.set_value("", &format!("\"{exe}\",0"))?;
    prog.create_subkey("shell\\open\\command")?.0.set_value("", &format!("\"{exe}\" \"%1\""))?;
    let (caps, _) = hkcu.create_subkey(format!("Software\\{NAME}\\Capabilities"))?;
    caps.set_value("ApplicationName", &NAME)?;
    caps.set_value("ApplicationDescription", &"Video player and clipper")?;
    let (assoc, _) = caps.create_subkey("FileAssociations")?;
    for ext in VIDEO_EXT {
        assoc.set_value(format!(".{ext}"), &PROG_ID)?;
        let (owp, _) = classes.create_subkey(format!(".{ext}\\OpenWithProgids"))?;
        owp.set_value(PROG_ID, &"")?;
    }
    let (app, _) = classes.create_subkey(format!("Applications\\{EXE}"))?;
    app.create_subkey("shell\\open\\command")?.0.set_value("", &format!("\"{exe}\" \"%1\""))?;
    let (types, _) = app.create_subkey("SupportedTypes")?;
    for ext in VIDEO_EXT {
        types.set_value(format!(".{ext}"), &"")?;
    }
    hkcu.create_subkey("Software\\RegisteredApplications")?.0.set_value(NAME, &format!("Software\\{NAME}\\Capabilities"))?;
    Ok(())
}
