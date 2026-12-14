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
        .args(["/C", "start", "", "ms-settings:defaultapps?registeredAppUser=Clipdat"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn();
}

#[cfg(windows)]
mod win {
    use std::sync::OnceLock;
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE, HWND, LPARAM, POINT, WPARAM},
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        UI::{
            Input::KeyboardAndMouse::{EnableWindow, ReleaseCapture},
            WindowsAndMessaging::{
                EnumChildWindows, GetClassNameW, GetCursorPos, PostMessageW, SetWindowPos, HTCAPTION, HWND_BOTTOM, SWP_NOACTIVATE,
                SWP_NOMOVE, SWP_NOSIZE, WM_NCLBUTTONDOWN,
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

    unsafe extern "system" fn find_mpv(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let mut buf = [0u16; 64];
        let n = GetClassNameW(h, &mut buf) as usize;
        if String::from_utf16_lossy(&buf[..n]) == "mpv" {
            *(lp.0 as *mut isize) = h.0 as isize;
            return false.into();
        }
        true.into()
    }

    /// Keeps mpv's video window at the bottom and stops it taking mouse input,
    /// so every click lands on the GPUI layer above it.
    pub fn tame_mpv_window(parent: isize) -> bool {
        let mut found: isize = 0;
        unsafe {
            let _ = EnumChildWindows(Some(HWND(parent as _)), Some(find_mpv), LPARAM(&mut found as *mut isize as isize));
            if found == 0 {
                return false;
            }
            let h = HWND(found as _);
            let _ = SetWindowPos(h, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = EnableWindow(h, false);
        }
        true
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

    /// Reshapes the window so its client area has the video's aspect ratio (no black bars).
    /// Keeps roughly the same on-screen area and centre, stays inside the monitor's work area
    /// and never goes below `min` (physical pixels). Skips maximized windows.
    ///
    /// Must not run inside a GPUI handler: SetWindowPos sends WM_SIZE synchronously, and GPUI
    /// would re-enter the app while it is borrowed. Call it from a spawned foreground task.
    pub fn fit_window_to_aspect(hwnd: isize, aspect: f64, min: (i32, i32)) {
        use windows::Win32::{
            Foundation::RECT,
            Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST},
            UI::WindowsAndMessaging::{GetClientRect, GetWindowRect, IsIconic, IsZoomed, SWP_NOZORDER},
        };
        if !(aspect.is_finite() && aspect > 0.0) {
            return;
        }
        let h = HWND(hwnd as _);
        unsafe {
            if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
                return;
            }
            let (mut wr, mut cr) = (RECT::default(), RECT::default());
            if GetWindowRect(h, &mut wr).is_err() || GetClientRect(h, &mut cr).is_err() {
                return;
            }
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                return;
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
            if (x, y, w, hh) == now {
                return;
            }
            let _ = SetWindowPos(h, None, x, y, w, hh, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    pub type WinRect = (i32, i32, i32, i32);

    fn window_rect(h: HWND) -> Option<WinRect> {
        let mut r = windows::Win32::Foundation::RECT::default();
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(h, &mut r).ok()? };
        Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
    }

    /// Makes the window `by` physical pixels taller, as far as the screen allows, so the clip
    /// controls don't shrink the video. Returns the window's place before and after.
    ///
    /// Like `fit_window_to_aspect`, not to be called from inside a GPUI handler.
    pub fn grow_window(hwnd: isize, by: i32) -> Option<(WinRect, WinRect)> {
        use windows::Win32::{
            Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST},
            UI::WindowsAndMessaging::{IsIconic, IsZoomed, SWP_NOZORDER},
        };
        let h = HWND(hwnd as _);
        unsafe {
            if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
                return None;
            }
            let before = window_rect(h)?;
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                return None;
            }
            let (x, y, w, hh) = before;
            let (top, bottom) = (mi.rcWork.top, mi.rcWork.bottom);
            let tall = (hh + by).min(bottom - top).max(hh);
            let y = if y + tall > bottom { (bottom - tall).max(top.min(y)) } else { y };
            SetWindowPos(h, None, x, y, w, tall, SWP_NOZORDER | SWP_NOACTIVATE).ok()?;
            Some((before, window_rect(h)?))
        }
    }

    /// Undoes `grow_window`, unless the window was resized since.
    pub fn ungrow_window(hwnd: isize, (before, after): (WinRect, WinRect)) {
        use windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER;
        let h = HWND(hwnd as _);
        let Some(now) = window_rect(h) else { return };
        if (now.2, now.3) != (after.2, after.3) {
            return;
        }
        // Moved along with the window if that was dragged.
        let (x, y) = (before.0 + now.0 - after.0, before.1 + now.1 - after.1);
        unsafe {
            let _ = SetWindowPos(h, None, x, y, before.2, before.3, SWP_NOZORDER | SWP_NOACTIVATE);
        }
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
    ask_for_attention, begin_window_drag, bind_to_job, copy_files_to_clipboard, fit_window_to_aspect, grow_window, keep_on_top, play_done_sound, tame_mpv_window,
    ungrow_window, WinRect,
};

pub const VIDEO_EXT: &[&str] = &[
    "mp4", "mkv", "mov", "webm", "avi", "m4v", "ts", "m2ts", "flv", "wmv", "mpg", "mpeg", "3gp", "ogv",
];

/// Registers Clipdat as a video player for the current user (HKCU, no admin needed),
/// so it shows up in Windows Settings → Default apps.
pub fn register_file_types() -> Result<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let classes = hkcu.open_subkey_with_flags("Software\\Classes", winreg::enums::KEY_ALL_ACCESS)?;
    let (prog, _) = classes.create_subkey("Clipdat.Video")?;
    prog.set_value("", &"Video (Clipdat)")?;
    prog.create_subkey("DefaultIcon")?.0.set_value("", &format!("\"{exe}\",0"))?;
    prog.create_subkey("shell\\open\\command")?.0.set_value("", &format!("\"{exe}\" \"%1\""))?;
    let (caps, _) = hkcu.create_subkey("Software\\Clipdat\\Capabilities")?;
    caps.set_value("ApplicationName", &"Clipdat")?;
    caps.set_value("ApplicationDescription", &"Video player and clipper")?;
    let (assoc, _) = caps.create_subkey("FileAssociations")?;
    for ext in VIDEO_EXT {
        assoc.set_value(format!(".{ext}"), &"Clipdat.Video")?;
        let (owp, _) = classes.create_subkey(format!(".{ext}\\OpenWithProgids"))?;
        owp.set_value("Clipdat.Video", &"")?;
    }
    let (app, _) = classes.create_subkey("Applications\\clipdat.exe")?;
    app.create_subkey("shell\\open\\command")?.0.set_value("", &format!("\"{exe}\" \"%1\""))?;
    let (types, _) = app.create_subkey("SupportedTypes")?;
    for ext in VIDEO_EXT {
        types.set_value(format!(".{ext}"), &"")?;
    }
    hkcu.create_subkey("Software\\RegisteredApplications")?.0.set_value("Clipdat", &"Software\\Clipdat\\Capabilities")?;
    Ok(())
}
