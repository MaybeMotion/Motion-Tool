//! The real desktop: Explorer's desktop view through the shell
//! (`IShellWindows::FindWindowSW(SWC_DESKTOP)` → top-level browser →
//! active view → `IFolderView2`).
//!
//! Positions are the desktop list view's own coordinates (what
//! `GetItemPosition` returns and `SelectAndPositionItems` takes); the primary
//! monitor's work area is converted into them with `ScreenToClient`. The
//! thread is made per-monitor DPI aware while reading, so the numbers are
//! physical pixels in the app and the CLI alike.

use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider, CLSCTX_ALL, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
use windows::Win32::UI::Shell::{
    IFolderView2, IShellBrowser, IShellFolder, IShellWindows, ILFree, SHChangeNotify, ShellWindows, StrRetToStrW, FWF_AUTOARRANGE, FWF_NOICONS, FWF_SNAPTOGRID, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHGDNF, SHGDN_FORPARSING,
    SHGDN_NORMAL, SID_STopLevelBrowser, SVGIO_ALLVIEW, SVSI_POSITIONITEM, SWC_DESKTOP, SWFO_NEEDDISPATCH,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetSystemMetrics, SystemParametersInfoW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};

use super::{Desktop, Flags, Grid, Item, Kind, Shell, P, R};
use crate::system::{Hive, RegValue, System, WindowsSystem};
use crate::{Error, Result};

/// COM for this thread (single-threaded, as the shell likes), undone on drop.
pub struct Com(bool);

impl Com {
    pub fn init() -> Com {
        Com(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// Per-monitor DPI awareness for this thread while it lives.
struct Dpi(DPI_AWARENESS_CONTEXT);

impl Dpi {
    fn aware() -> Dpi {
        Dpi(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for Dpi {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

fn unreachable_view(e: windows::core::Error) -> Error {
    Error::Win(format!("the desktop isn't reachable right now (Explorer may be restarting): {}", e.message()))
}

/// The desktop's folder view and its list view window.
struct View {
    fv: IFolderView2,
    folder: IShellFolder,
    list: HWND,
}

fn view() -> Result<View> {
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).map_err(unreachable_view)?;
        let mut hwnd = 0i32;
        let disp = windows.FindWindowSW(&VARIANT::from(0i32), &VARIANT::default(), SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH).map_err(unreachable_view)?;
        let sp: IServiceProvider = disp.cast().map_err(unreachable_view)?;
        let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser).map_err(unreachable_view)?;
        let shell_view = browser.QueryActiveShellView().map_err(unreachable_view)?;
        let fv: IFolderView2 = shell_view.cast().map_err(unreachable_view)?;
        let folder: IShellFolder = fv.GetFolder().map_err(unreachable_view)?;
        let defview = shell_view.GetWindow().map_err(unreachable_view)?;
        let list = FindWindowExW(Some(defview), None, windows::core::w!("SysListView32"), PCWSTR::null()).unwrap_or(defview);
        Ok(View { fv, folder, list })
    }
}

/// A child id of the desktop folder, freed on drop.
struct Pidl(*mut ITEMIDLIST);

impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ILFree(Some(self.0)) };
        }
    }
}

impl View {
    fn pidls(&self) -> Result<Vec<Pidl>> {
        unsafe {
            let n = self.fv.ItemCount(SVGIO_ALLVIEW).map_err(Error::from)?;
            let mut out = Vec::with_capacity(n.max(0) as usize);
            for i in 0..n {
                if let Ok(p) = self.fv.Item(i) {
                    out.push(Pidl(p));
                }
            }
            Ok(out)
        }
    }

    fn name(&self, pidl: &Pidl, how: SHGDNF) -> Option<String> {
        unsafe {
            let mut s = STRRET::default();
            self.folder.GetDisplayNameOf(pidl.0, how, &mut s).ok()?;
            let mut w = PWSTR::null();
            StrRetToStrW(&mut s, Some(pidl.0), &mut w).ok()?;
            let out = w.to_string().ok();
            CoTaskMemFree(Some(w.0 as _));
            out
        }
    }

    fn flags_raw(&self) -> u32 {
        unsafe { self.fv.GetCurrentFolderFlags() }.unwrap_or(0)
    }

    fn set_flags(&self, f: Flags) -> Result<()> {
        let mask = (FWF_AUTOARRANGE.0 | FWF_SNAPTOGRID.0) as u32;
        let mut v = 0u32;
        if f.auto_arrange {
            v |= FWF_AUTOARRANGE.0 as u32;
        }
        if f.snap_to_grid {
            v |= FWF_SNAPTOGRID.0 as u32;
        }
        unsafe { self.fv.SetCurrentFolderFlags(mask, v) }.map_err(Error::from)
    }

    /// Screen → list view coordinates.
    fn to_view(&self, x: i32, y: i32) -> P {
        let mut pt = POINT { x, y };
        unsafe {
            let _ = ScreenToClient(self.list, &mut pt);
        }
        P::new(pt.x, pt.y)
    }
}

pub struct WinShell;

impl Shell for WinShell {
    fn read(&self) -> Result<Desktop> {
        let _com = Com::init();
        let _dpi = Dpi::aware();
        let v = view()?;
        let mut items = Vec::new();
        for pidl in v.pidls()? {
            let Some(parsing) = v.name(&pidl, SHGDN_FORPARSING) else { continue };
            let name = v.name(&pidl, SHGDN_NORMAL).unwrap_or_else(|| parsing.clone());
            let pos = unsafe { v.fv.GetItemPosition(pidl.0) }.map(|p| P::new(p.x, p.y)).unwrap_or_default();
            let meta = if parsing.starts_with("::") { None } else { std::fs::metadata(&parsing).ok() };
            let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
            let kind = Kind::of(&parsing, is_dir);
            let modified = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
            let size = meta.as_ref().filter(|m| m.is_file()).map(|m| m.len());
            items.push(Item { name, parsing, kind, modified, size, pos });
        }

        let mut spacing = POINT::default();
        unsafe { v.fv.GetSpacing(&mut spacing) }.map_err(Error::from)?;
        let mut wa = RECT::default();
        unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut _ as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.map_err(Error::from)?;
        let (tl, br) = (v.to_view(wa.left, wa.top), v.to_view(wa.right, wa.bottom));
        let work = R { left: tl.x, top: tl.y, right: br.x, bottom: br.y };
        let (vx, vy) = unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) };
        let (vw, vh) = unsafe { (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
        let (s0, s1) = (v.to_view(vx, vy), v.to_view(vx + vw, vy + vh));
        let screen = R { left: s0.x, top: s0.y, right: s1.x, bottom: s1.y };

        let raw = v.flags_raw();
        let flags = Flags { auto_arrange: raw & FWF_AUTOARRANGE.0 as u32 != 0, snap_to_grid: raw & FWF_SNAPTOGRID.0 as u32 != 0 };
        let positions: Vec<P> = items.iter().map(|i| i.pos).collect();
        let grid = Grid::infer(work, P::new(spacing.x, spacing.y), &positions);
        Ok(Desktop { items, grid, flags, screen })
    }

    fn place(&self, moves: &[(String, P)], flags: Option<Flags>) -> Result<()> {
        let _com = Com::init();
        let _dpi = Dpi::aware();
        let v = view()?;
        // Auto arrange off before moving (Windows would put them straight back), back on after if asked.
        if let Some(f) = flags.filter(|f| !f.auto_arrange) {
            v.set_flags(f)?;
        }
        if !moves.is_empty() {
            let want: std::collections::HashMap<String, P> = moves.iter().map(|(n, p)| (n.to_ascii_lowercase(), *p)).collect();
            let pidls = v.pidls()?;
            let mut ids: Vec<*const ITEMIDLIST> = Vec::new();
            let mut pts: Vec<POINT> = Vec::new();
            for p in &pidls {
                if let Some(to) = v.name(p, SHGDN_FORPARSING).and_then(|n| want.get(&n.to_ascii_lowercase()).copied()) {
                    ids.push(p.0);
                    pts.push(POINT { x: to.x, y: to.y });
                }
            }
            if !ids.is_empty() {
                unsafe { v.fv.SelectAndPositionItems(ids.len() as u32, ids.as_ptr(), Some(pts.as_ptr()), SVSI_POSITIONITEM.0 as u32) }.map_err(Error::from)?;
            }
        }
        if let Some(f) = flags.filter(|f| f.auto_arrange) {
            v.set_flags(f)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- the two desktop toggles (History knobs)

const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const HIDE_ICONS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel";
const RECYCLE_CLSID: &str = "{645FF040-5081-101B-9F08-00AA002F954E}";

/// "shown" / "hidden": whether desktop icons are shown at all.
pub fn icons_shown() -> Result<String> {
    let _com = Com::init();
    let live = view().ok().map(|v| v.flags_raw() & FWF_NOICONS.0 as u32 == 0);
    let shown = match live {
        Some(s) => s,
        None => !matches!(WindowsSystem.get_value(Hive::CurrentUser, ADVANCED, "HideIcons")?, Some(RegValue::Dword(1))),
    };
    Ok(if shown { "shown" } else { "hidden" }.into())
}

pub fn set_icons_shown(shown: bool) -> Result<()> {
    let _com = Com::init();
    // Remembered for the next sign-in, and changed in the open view right away.
    WindowsSystem.set_value(Hive::CurrentUser, ADVANCED, "HideIcons", &RegValue::Dword(u32::from(!shown)))?;
    let v = view()?;
    unsafe { v.fv.SetCurrentFolderFlags(FWF_NOICONS.0 as u32, if shown { 0 } else { FWF_NOICONS.0 as u32 }) }.map_err(Error::from)
}

/// "shown" / "hidden": the Recycle Bin in Windows' desktop icon settings.
pub fn recycle_bin_shown() -> Result<String> {
    let hidden = matches!(WindowsSystem.get_value(Hive::CurrentUser, HIDE_ICONS, RECYCLE_CLSID)?, Some(RegValue::Dword(1)));
    Ok(if hidden { "hidden" } else { "shown" }.into())
}

pub fn set_recycle_bin_shown(shown: bool) -> Result<()> {
    WindowsSystem.set_value(Hive::CurrentUser, HIDE_ICONS, RECYCLE_CLSID, &RegValue::Dword(u32::from(!shown)))?;
    // Tells Explorer to re-read the desktop icon settings.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

/// The current layout as a snapshot (History's "before").
pub fn current_layout() -> Result<String> {
    Ok(super::Snapshot::of(&WinShell.read()?).to_json())
}

/// Puts a layout on the real desktop (History's apply and undo).
pub fn set_layout(snapshot: &str) -> Result<()> {
    let snap = super::Snapshot::parse(snapshot)?;
    let rule = crate::settings::Settings::load().desktop.recycle_top_right;
    super::apply_snapshot(&WinShell, &snap, rule).map(|_| ())
}

/// Each item's icon (when `icons`, for the preview) and dominant colour, read
/// in parallel. Colours come from the cache while an item hasn't changed; the
/// cache is saved afterwards. `progress(done, total)` may be called from any thread.
pub fn look(items: &[Item], size: u32, icons: bool, progress: &(dyn Fn(usize, usize) + Sync)) -> (std::collections::HashMap<String, crate::shellicon::Rgba>, std::collections::HashMap<String, super::Colour>) {
    use rayon::prelude::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut cache = super::store::ColourCache::load();
    let done = AtomicUsize::new(0);
    let total = items.len();
    let got: Vec<(String, Option<crate::shellicon::Rgba>, super::Colour)> = items
        .par_iter()
        .filter_map(|it| {
            let key = super::store::colour_key(&it.parsing, it.modified);
            let cached = cache.colours.get(&key).copied();
            let img = if icons || cached.is_none() {
                let _com = Com::init();
                crate::shellicon::shell_image(&it.parsing, size)
            } else {
                None
            };
            let colour = cached.or_else(|| img.as_ref().map(|i| super::colour::dominant(&i.pixels))).unwrap_or(super::Colour::Grey { light: 0.5 });
            progress(done.fetch_add(1, Ordering::Relaxed) + 1, total);
            Some((it.parsing.clone(), img.filter(|_| icons), colour))
        })
        .collect();
    let mut images = std::collections::HashMap::new();
    let mut colours = std::collections::HashMap::new();
    for (p, img, c) in got {
        let it = items.iter().find(|i| i.parsing == p);
        cache.colours.insert(super::store::colour_key(&p, it.and_then(|i| i.modified)), c);
        if let Some(i) = img {
            images.insert(p.clone(), i);
        }
        colours.insert(p, c);
    }
    let keep: Vec<String> = items.iter().map(|i| super::store::colour_key(&i.parsing, i.modified)).collect();
    cache.save(&keep);
    (images, colours)
}
