//! Icons as RGBA pixels: a program's own icon (for the Uninstaller and
//! Startup lists), and whatever Explorer shows for any shell item (for the
//! Desktop page: shortcuts, folders, file types, the Recycle Bin).

use std::path::Path;

use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, PrivateExtractIconsW, HICON, ICONINFO};

/// Square RGBA image.
#[derive(Clone, Debug)]
pub struct Rgba {
    pub size: usize,
    pub pixels: Vec<u8>,
}

/// The first icon in an exe, dll or .ico at about `size` pixels.
pub fn load(path: &Path, size: u32) -> Option<Rgba> {
    if !path.is_file() {
        return None;
    }
    let mut icons = [HICON::default(); 1];
    let mut ids = [0u32; 1];
    let mut buf = [0u16; 260];
    let wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
    if wide.len() >= buf.len() {
        return None;
    }
    buf[..wide.len()].copy_from_slice(&wide);
    let got = unsafe { PrivateExtractIconsW(&buf, 0, size as i32, size as i32, Some(&mut icons), Some(ids.as_mut_ptr()), 0) };
    if got == 0 || got == u32::MAX || icons[0].is_invalid() {
        return None;
    }
    let out = unsafe { to_rgba(icons[0]) };
    unsafe {
        let _ = DestroyIcon(icons[0]);
    }
    out
}

/// The icon Explorer shows for a shell item (a path, or `::{CLSID}` for system
/// items) at `size` pixels, as straight RGBA. Needs COM on the calling thread.
pub fn shell_image(parsing: &str, size: u32) -> Option<Rgba> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY};
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(parsing), None).ok()?;
        let bmp = f.GetImage(SIZE { cx: size as i32, cy: size as i32 }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let out = bitmap_rgba(bmp, true);
        let _ = DeleteObject(bmp.into());
        out
    }
}

unsafe fn to_rgba(icon: HICON) -> Option<Rgba> {
    let mut info = ICONINFO::default();
    GetIconInfo(icon, &mut info).ok()?;
    let color = info.hbmColor;
    let mask = info.hbmMask;
    let result = if color.is_invalid() { None } else { bitmap_rgba(color, false) };
    if !color.is_invalid() {
        let _ = DeleteObject(color.into());
    }
    if !mask.is_invalid() {
        let _ = DeleteObject(mask.into());
    }
    result
}

/// A square 32-bit bitmap as straight RGBA (`premultiplied`: undo the shell's premultiplied alpha).
unsafe fn bitmap_rgba(color: HBITMAP, premultiplied: bool) -> Option<Rgba> {
    let mut bm = BITMAP::default();
    if GetObjectW(color.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 || w != h || w > 256 {
        return None;
    }
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; (w * h * 4) as usize];
    let dc = CreateCompatibleDC(None);
    let lines = GetDIBits(dc, color, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
    let _ = DeleteDC(dc);
    if lines == 0 {
        return None;
    }
    // BGRA → RGBA. Old icons have no alpha: treat as opaque.
    let has_alpha = px.as_chunks::<4>().0.iter().any(|c| c[3] != 0);
    for c in px.as_chunks_mut::<4>().0.iter_mut() {
        c.swap(0, 2);
        if !has_alpha {
            c[3] = 255;
        } else if premultiplied && c[3] > 0 && c[3] < 255 {
            let a = c[3] as u32;
            for v in &mut c[..3] {
                *v = ((*v as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Some(Rgba { size: w as usize, pixels: px })
}

#[cfg(test)]
mod tests {
    #[test]
    fn notepads_icon() {
        let win = std::env::var("WINDIR").unwrap();
        let p = std::path::Path::new(&win).join(r"System32\notepad.exe");
        if let Some(i) = super::load(&p, 32) {
            assert_eq!(i.pixels.len(), i.size * i.size * 4);
            assert!(i.pixels.as_chunks::<4>().0.iter().any(|c| c[3] > 0));
        }
        assert!(super::load(std::path::Path::new(r"C:\no\such.exe"), 32).is_none());
    }

    #[test]
    fn recycle_bin_image() {
        let _com = crate::desktop::win::Com::init();
        if let Some(i) = super::shell_image(crate::desktop::RECYCLE_BIN, 48) {
            assert_eq!(i.pixels.len(), i.size * i.size * 4);
            assert!(i.pixels.as_chunks::<4>().0.iter().any(|c| c[3] > 0));
        }
    }
}
