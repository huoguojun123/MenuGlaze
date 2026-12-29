//! 分组图标加载：内置 stock 图标 / 外部图标文件 -> 32bpp top-down DIB HBITMAP（带 alpha）。
//! 生成的 HBITMAP 按规格缓存于进程级 Mutex，整个进程生命周期复用，不随菜单反复创建而泄漏 GDI 句柄。

use std::collections::HashMap;
use std::sync::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, GetDC, ReleaseDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    ExtractIconExW, SHGetStockIconInfo, SHGSI_ICON, SHGSI_SMALLICON, SHSTOCKICONID,
    SHSTOCKICONINFO, SIID_FOLDER, SIID_FOLDEROPEN, SIID_INTERNET, SIID_LINK, SIID_SETTINGS,
    SIID_SHARE, SIID_STUFFEDFOLDER, SIID_WORLD, SIID_ZIPFILE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DrawIconEx, GetSystemMetrics, DI_NORMAL, HICON, SM_CXMENUCHECK,
};

static BITMAP_CACHE: Mutex<Option<HashMap<String, isize>>> = Mutex::new(None);

fn builtin_siid(name: &str) -> Option<SHSTOCKICONID> {
    match name.trim().to_ascii_lowercase().as_str() {
        "archive" | "zip" | "compress" => Some(SIID_ZIPFILE),
        "cloud" | "net" | "network" => Some(SIID_WORLD),
        "folder" => Some(SIID_FOLDER),
        "folder_open" | "folderopen" => Some(SIID_FOLDEROPEN),
        "link" | "shortcut" => Some(SIID_LINK),
        "tools" | "settings" => Some(SIID_SETTINGS),
        "share" => Some(SIID_SHARE),
        "internet" | "web" => Some(SIID_INTERNET),
        "package" | "stuffed" => Some(SIID_STUFFEDFOLDER),
        _ => None,
    }
}

fn icon_size() -> i32 {
    unsafe { GetSystemMetrics(SM_CXMENUCHECK) }.clamp(16, 32)
}

unsafe fn icon_to_bitmap(hicon: HICON) -> Option<HBITMAP> {
    if hicon.0.is_null() {
        return None;
    }
    let size = icon_size();
    let hdc_screen = GetDC(None);
    if hdc_screen.0.is_null() {
        let _ = DestroyIcon(hicon);
        return None;
    }
    let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
    if hdc_mem.0.is_null() {
        ReleaseDC(None, hdc_screen);
        let _ = DestroyIcon(hicon);
        return None;
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let hbmp_res = CreateDIBSection(Some(hdc_mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);

    let out = match hbmp_res {
        Ok(hbmp) if !hbmp.0.is_null() => {
            if !bits.is_null() {
                std::ptr::write_bytes(bits as *mut u8, 0, (size * size * 4) as usize);
            }
            let old = SelectObject(hdc_mem, HGDIOBJ(hbmp.0));
            let _ = DrawIconEx(hdc_mem, 0, 0, hicon, size, size, 0, None, DI_NORMAL);
            SelectObject(hdc_mem, old);
            Some(hbmp)
        }
        _ => None,
    };

    let _ = DeleteDC(hdc_mem);
    ReleaseDC(None, hdc_screen);
    let _ = DestroyIcon(hicon);
    out
}

fn load_hicon_from_spec(spec: &str) -> Option<HICON> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("stock:") {
        if let Ok(id) = rest.trim().parse::<i32>() {
            let mut info: SHSTOCKICONINFO = unsafe { std::mem::zeroed() };
            info.cbSize = std::mem::size_of::<SHSTOCKICONINFO>() as u32;
            if unsafe {
                SHGetStockIconInfo(SHSTOCKICONID(id), SHGSI_ICON | SHGSI_SMALLICON, &mut info)
            }
            .is_ok()
            {
                return Some(info.hIcon);
            }
        }
        return None;
    }

    if let Some(siid) = builtin_siid(trimmed) {
        let mut info: SHSTOCKICONINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHSTOCKICONINFO>() as u32;
        if unsafe { SHGetStockIconInfo(siid, SHGSI_ICON | SHGSI_SMALLICON, &mut info) }.is_ok() {
            return Some(info.hIcon);
        }
        return None;
    }

    // 外部图标路径：支持 "C:\\a.ico" 或 "C:\\app.exe,0"
    let (path_part, index) = match trimmed.rfind(',') {
        Some(pos) if trimmed[pos + 1..].trim().parse::<i32>().is_ok() => (
            &trimmed[..pos],
            trimmed[pos + 1..].trim().parse::<i32>().unwrap_or(0),
        ),
        _ => (trimmed, 0),
    };
    let w: Vec<u16> = path_part.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut small: HICON = HICON::default();
        let got = ExtractIconExW(PCWSTR(w.as_ptr()), index, None, Some(&mut small), 1);
        if got > 0 && !small.0.is_null() {
            return Some(small);
        }
    }
    None
}

/// 返回分组菜单项可用的图标句柄（失败返回 None，不影响文字与功能）。
/// 返回的句柄由内部缓存持有，调用方不得 DeleteObject。
pub fn menu_icon_for(spec: Option<&str>) -> Option<HBITMAP> {
    let spec = spec?;
    let key = spec.trim();
    if key.is_empty() {
        return None;
    }

    if let Ok(guard) = BITMAP_CACHE.lock() {
        if let Some(map) = guard.as_ref() {
            if let Some(&raw) = map.get(key) {
                return Some(HBITMAP(raw as *mut core::ffi::c_void));
            }
        }
    }

    let hbmp = unsafe { load_hicon_from_spec(key).and_then(|h| icon_to_bitmap(h)) }?;

    if let Ok(mut guard) = BITMAP_CACHE.lock() {
        let map = guard.get_or_insert_with(HashMap::new);
        map.insert(key.to_string(), hbmp.0 as isize);
    }
    Some(hbmp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_stock_icon_becomes_bitmap() {
        let hbmp = menu_icon_for(Some("archive")).expect("内置 archive 图标应可生成");
        assert!(!hbmp.0.is_null());
        // 再次获取命中缓存，返回同一句柄（不重复分配）
        let hbmp2 = menu_icon_for(Some("archive")).unwrap();
        assert_eq!(hbmp.0, hbmp2.0);
    }

    #[test]
    fn invalid_spec_returns_none() {
        assert!(menu_icon_for(Some("")).is_none());
        assert!(menu_icon_for(Some("C:\\nonexistent_dir_xyz\\no_such_icon.ico")).is_none());
        assert!(menu_icon_for(None).is_none());
    }
}
