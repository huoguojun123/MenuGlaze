//! 分组图标加载：内置 Apple SF Symbols 风格线性图标（SDF 距离场 8x 超采样抗锯齿自绘）/
//! 系统 stock 图标 / 外部图标文件 -> 32bpp top-down 预乘 alpha DIB HBITMAP。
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
    SHSTOCKICONINFO, SIID_FOLDER, SIID_FOLDEROPEN, SIID_INTERNET, SIID_LINK, SIID_STUFFEDFOLDER,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DrawIconEx, GetSystemMetrics, DI_NORMAL, HICON, SM_CXMENUCHECK,
};

static BITMAP_CACHE: Mutex<Option<HashMap<String, isize>>> = Mutex::new(None);

fn builtin_stock_siid(name: &str) -> Option<SHSTOCKICONID> {
    match name.trim().to_ascii_lowercase().as_str() {
        "folder" => Some(SIID_FOLDER),
        "folder_open" | "folderopen" => Some(SIID_FOLDEROPEN),
        "link" | "shortcut" => Some(SIID_LINK),
        "internet" | "web" => Some(SIID_INTERNET),
        "package" | "stuffed" => Some(SIID_STUFFEDFOLDER),
        _ => None,
    }
}

fn icon_size() -> i32 {
    unsafe { GetSystemMetrics(SM_CXMENUCHECK) }.clamp(16, 32)
}

// ============================================================================
// 纯 Rust SDF 矢量图标渲染（画布坐标 0..100，y 向下）
// ============================================================================

type Pt = (f32, f32);

fn len(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}

fn sd_segment(p: Pt, a: Pt, b: Pt) -> f32 {
    let pax = p.0 - a.0;
    let pay = p.1 - a.1;
    let bax = b.0 - a.0;
    let bay = b.1 - a.1;
    let bb = bax * bax + bay * bay;
    let h = if bb > 1e-6 {
        ((pax * bax + pay * bay) / bb).clamp(0.0, 1.0)
    } else {
        0.0
    };
    len(pax - bax * h, pay - bay * h)
}

fn sd_polyline(p: Pt, pts: &[Pt], closed: bool) -> f32 {
    if pts.len() < 2 {
        return f32::MAX;
    }
    let mut d = f32::MAX;
    for i in 0..pts.len() - 1 {
        d = d.min(sd_segment(p, pts[i], pts[i + 1]));
    }
    if closed {
        d = d.min(sd_segment(p, *pts.last().unwrap(), pts[0]));
    }
    d
}

fn sd_circle(p: Pt, c: Pt, r: f32) -> f32 {
    len(p.0 - c.0, p.1 - c.1) - r
}

fn sd_round_box(p: Pt, c: Pt, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (p.0 - c.0).abs() - (hx - r);
    let qy = (p.1 - c.1).abs() - (hy - r);
    len(qx.max(0.0), qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = ((k - (a - b).abs()).max(0.0)) / k;
    a.min(b) - h * h * k * 0.25
}

fn smax(a: f32, b: f32, k: f32) -> f32 {
    -smin(-a, -b, k)
}

fn push_quad(pts: &mut Vec<Pt>, p0: Pt, p1: Pt, p2: Pt, steps: usize) {
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let u = 1.0 - t;
        pts.push((
            u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
            u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1,
        ));
    }
}

fn push_arc(pts: &mut Vec<Pt>, cx: f32, cy: f32, r: f32, deg0: f32, deg1: f32) {
    let steps = 10;
    for i in 0..=steps {
        let deg = deg0 + (deg1 - deg0) * (i as f32 / steps as f32);
        let rad = deg.to_radians();
        pts.push((cx + r * rad.cos(), cy + r * rad.sin()));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuiltinIcon {
    Archive,
    Cloud,
    Share,
    Shield,
    Tools,
}

impl BuiltinIcon {
    fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "archive" | "zip" | "compress" | "archivebox" => Some(Self::Archive),
            "cloud" | "net" | "network" | "sync" => Some(Self::Cloud),
            "share" | "airdrop" => Some(Self::Share),
            "shield" | "security" | "protect" => Some(Self::Shield),
            "tools" | "settings" | "sliders" => Some(Self::Tools),
            _ => None,
        }
    }

    /// 返回 (R, G, B)，参考 Apple 系统色。
    fn color(self) -> (f32, f32, f32) {
        match self {
            Self::Archive | Self::Cloud | Self::Share => (0.0, 122.0, 255.0), // #007AFF 系统蓝
            Self::Shield => (52.0, 199.0, 89.0),                              // #34C759 系统绿
            Self::Tools => (94.0, 107.0, 123.0), // 石板灰蓝，克制不抢视觉
        }
    }

    /// 笔画有向距离（负值在笔画内）。
    fn stroke_sdf(self, p: Pt) -> f32 {
        const HS: f32 = 3.4; // 半线宽（100 画布上线宽约 6.8，16px 图标约 1.1px）
        match self {
            Self::Archive => {
                // SF Symbols archivebox：上盖扁圆角矩形 + 略窄的下箱体 + 中间拉手
                let lid = (sd_round_box(p, (50.0, 26.5), 35.0, 8.5, 2.5)).abs() - HS;
                let body_pts = [
                    (23.5, 38.0),
                    (23.5, 78.0),
                    (27.0, 82.5),
                    (73.0, 82.5),
                    (76.5, 78.0),
                    (76.5, 38.0),
                ];
                let body = sd_polyline(p, &body_pts, false) - HS;
                let handle = sd_segment(p, (42.0, 52.0), (58.0, 52.0)) - HS;
                lid.min(body).min(handle)
            }
            Self::Cloud => {
                // SF Symbols cloud：三个饱满圆弧平滑连接 + 水平平底
                let d1 = sd_circle(p, (33.0, 55.0), 20.0);
                let d2 = sd_circle(p, (51.0, 43.0), 24.0);
                let d3 = sd_circle(p, (69.0, 56.0), 19.0);
                let d_union = smin(d1, smin(d2, d3, 6.0), 6.0);
                let sdf = smax(d_union, p.1 - 73.5, 4.0);
                sdf.abs() - HS
            }
            Self::Share => {
                // SF Symbols square.and.arrow.up：顶部开口圆角方框 + 向上分享箭头
                let mut box_pts: Vec<Pt> = vec![(41.0, 37.0)];
                push_arc(&mut box_pts, 31.0, 45.0, 8.0, -90.0, -180.0);
                push_arc(&mut box_pts, 31.0, 75.0, 8.0, 180.0, 90.0);
                push_arc(&mut box_pts, 69.0, 75.0, 8.0, 90.0, 0.0);
                push_arc(&mut box_pts, 69.0, 45.0, 8.0, 0.0, -90.0);
                box_pts.push((59.0, 37.0));
                let box_d = sd_polyline(p, &box_pts, false) - HS;
                let shaft = sd_segment(p, (50.0, 15.5), (50.0, 58.0)) - HS;
                let head = sd_polyline(p, &[(37.5, 28.0), (50.0, 15.5), (62.5, 28.0)], false) - HS;
                box_d.min(shaft).min(head)
            }
            Self::Shield => {
                // SF Symbols checkmark.shield：盾牌轮廓 + 对勾
                let mut pts = Vec::new();
                push_quad(&mut pts, (24.0, 26.0), (36.0, 23.0), (50.0, 16.0), 8);
                push_quad(&mut pts, (50.0, 16.0), (64.0, 23.0), (76.0, 26.0), 8);
                push_quad(&mut pts, (76.0, 26.0), (77.5, 58.0), (50.0, 85.0), 12);
                push_quad(&mut pts, (50.0, 85.0), (22.5, 58.0), (24.0, 26.0), 12);
                let outline = sd_polyline(p, &pts, true) - 3.2;
                let check =
                    sd_polyline(p, &[(37.5, 50.0), (46.5, 59.0), (63.5, 41.0)], false) - 3.3;
                outline.min(check)
            }
            Self::Tools => {
                // SF Symbols slider.horizontal.3：三条滑杆 + 空心圆钮（线不穿进圆心）
                let knobs = [(36.0, 27.0), (64.0, 50.0), (33.0, 73.0)];
                let mut d = f32::MAX;
                for (kx, ky) in knobs {
                    let l1 = sd_segment(p, (17.0, ky), (kx - 11.5, ky)) - 3.1;
                    let l2 = sd_segment(p, (kx + 11.5, ky), (83.0, ky)) - 3.1;
                    let ring = (sd_circle(p, (kx, ky), 8.0)).abs() - 2.8;
                    d = d.min(l1).min(l2).min(ring);
                }
                d
            }
        }
    }

    /// 8x8 超采样 + box filter 输出 top-down 32bpp 预乘 BGRA 像素（u32 小端存储 B,G,R,A）。
    fn render_bgra_pixels(self, size: i32) -> Vec<u32> {
        let ss = 8usize;
        let out_n = size.max(1) as usize;
        let grid_n = out_n * ss;
        let cell_to_unit = 100.0f32 / grid_n as f32;
        let (sr, sg, sb) = self.color();
        let mut out = vec![0u32; out_n * out_n];

        for oy in 0..out_n {
            for ox in 0..out_n {
                let mut acc = 0.0f32;
                for sy in 0..ss {
                    let y = ((oy * ss + sy) as f32 + 0.5) * cell_to_unit;
                    for sx in 0..ss {
                        let x = ((ox * ss + sx) as f32 + 0.5) * cell_to_unit;
                        let d = self.stroke_sdf((x, y));
                        // 1 个子像素宽度的平滑过渡
                        let cov = (0.5 - d / cell_to_unit).clamp(0.0, 1.0);
                        acc += cov;
                    }
                }
                let a = acc / (ss * ss) as f32;
                if a <= 0.001 {
                    continue;
                }
                let r = (sr * a + 0.5) as u32;
                let g = (sg * a + 0.5) as u32;
                let b = (sb * a + 0.5) as u32;
                let ai = (a * 255.0 + 0.5) as u32;
                out[oy * out_n + ox] = (ai << 24) | (r << 16) | (g << 8) | b;
            }
        }
        out
    }
}

unsafe fn pixels_to_bitmap(pixels: &[u32], size: i32) -> Option<HBITMAP> {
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
    let hbmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    if hbmp.0.is_null() || bits.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(
        pixels.as_ptr() as *const u8,
        bits as *mut u8,
        pixels.len() * 4,
    );
    Some(hbmp)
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

fn icon_from_stock_id(id: i32) -> Option<HICON> {
    let mut info: SHSTOCKICONINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHSTOCKICONINFO>() as u32;
    if unsafe { SHGetStockIconInfo(SHSTOCKICONID(id), SHGSI_ICON | SHGSI_SMALLICON, &mut info) }
        .is_ok()
    {
        Some(info.hIcon)
    } else {
        None
    }
}

fn load_hicon_from_spec(spec: &str) -> Option<HICON> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("stock:") {
        if let Ok(id) = rest.trim().parse::<i32>() {
            return icon_from_stock_id(id);
        }
        return None;
    }

    if let Some(siid) = builtin_stock_siid(trimmed) {
        return icon_from_stock_id(siid.0);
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

unsafe fn create_icon_bitmap(key: &str) -> Option<HBITMAP> {
    if let Some(builtin) = BuiltinIcon::from_name(key) {
        let size = icon_size();
        let pixels = builtin.render_bgra_pixels(size);
        return pixels_to_bitmap(&pixels, size);
    }
    load_hicon_from_spec(key).and_then(|h| icon_to_bitmap(h))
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

    let hbmp = unsafe { create_icon_bitmap(key) }?;

    if let Ok(mut guard) = BITMAP_CACHE.lock() {
        let map = guard.get_or_insert_with(HashMap::new);
        map.insert(key.to_string(), hbmp.0 as isize);
    }
    Some(hbmp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{GetDC, GetDIBits, ReleaseDC};

    #[test]
    fn builtin_sdf_icons_become_nonblank_cached_bitmaps() {
        for name in ["archive", "cloud", "share", "shield", "tools"] {
            let hbmp = menu_icon_for(Some(name)).unwrap_or_else(|| panic!("{name} 图标应可生成"));
            assert!(!hbmp.0.is_null());
            let hbmp2 = menu_icon_for(Some(name)).unwrap();
            assert_eq!(hbmp.0, hbmp2.0, "同名图标应命中缓存返回同一句柄");

            let size = icon_size();
            let mut px = vec![0u32; (size * size) as usize];
            let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = size;
            bmi.bmiHeader.biHeight = -size;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;
            let hdc = unsafe { GetDC(None) };
            let rows = unsafe {
                GetDIBits(
                    hdc,
                    hbmp,
                    0,
                    size as u32,
                    Some(px.as_mut_ptr() as *mut core::ffi::c_void),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            };
            unsafe { ReleaseDC(None, hdc) };
            assert_eq!(rows, size, "{name} GetDIBits 读取失败");
            let opaque = px.iter().filter(|&&p| (p >> 24) > 128).count();
            let partial = px
                .iter()
                .filter(|&&p| {
                    let a = p >> 24;
                    a > 0 && a <= 128
                })
                .count();
            assert!(opaque >= 8, "{name} 有效不透明像素过少: {opaque}");
            assert!(partial >= 8, "{name} 抗锯齿半透明像素过少: {partial}");
            // 验证颜色不是纯黑
            let max_blue = px
                .iter()
                .filter(|&&p| (p >> 24) > 200)
                .map(|&p| p & 0xff)
                .max()
                .unwrap_or(0);
            assert!(max_blue > 50, "{name} 颜色异常偏黑");

            if std::env::var_os("MG_ICON_PREVIEW").is_some() {
                dump_preview_icon(name, &px, size);
            }
        }
        if std::env::var_os("MG_ICON_PREVIEW").is_some() {
            write_preview_sheet();
        }
    }

    fn dump_preview_icon(name: &str, px: &[u32], size: i32) {
        let mut previews = PREVIEW_ICONS.lock().unwrap();
        previews.push((name.to_string(), px.to_vec(), size));
    }

    static PREVIEW_ICONS: std::sync::Mutex<Vec<(String, Vec<u32>, i32)>> =
        std::sync::Mutex::new(Vec::new());

    fn write_preview_sheet() {
        let icons = PREVIEW_ICONS.lock().unwrap();
        // 画布 1600x200，浅色 macOS 菜单底色，top-down 32bpp BMP
        let w = 1600i32;
        let h = 200i32;
        let mut canvas = vec![0u32; (w * h) as usize];
        for p in canvas.iter_mut() {
            *p = 0xfff5_f5f7; // #F5F5F7
        }
        for x in 20..w - 20 {
            canvas[(175 * w + x) as usize] = 0xffe0_e0e5;
        }
        let mut col = 40i32;
        for (name, px, size) in icons.iter() {
            // 实际尺寸最近邻放大 5 倍（左）
            let scale = 5usize;
            for y in 0..*size as usize {
                for x in 0..*size as usize {
                    let p = px[y * *size as usize + x];
                    let a = (p >> 24) & 0xff;
                    if a == 0 {
                        continue;
                    }
                    let r = (p >> 16) & 0xff;
                    let g = (p >> 8) & 0xff;
                    let b = p & 0xff;
                    let out_r = (r + 0xF5u32 * (255 - a) / 255).min(255);
                    let out_g = (g + 0xF5u32 * (255 - a) / 255).min(255);
                    let out_b = (b + 0xF7u32 * (255 - a) / 255).min(255);
                    let c = 0xff00_0000 | (out_r << 16) | (out_g << 8) | out_b;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let xx = col + (x * scale + dx) as i32;
                            let yy = 20 + (y * scale + dy) as i32;
                            canvas[(yy * w + xx) as usize] = c;
                        }
                    }
                }
            }
            // 64x64 高分辨率版本放大 2 倍（右）
            let big_size = 64;
            let builtin = BuiltinIcon::from_name(name).unwrap();
            let big_px = builtin.render_bgra_pixels(big_size);
            let bx0 = col + (*size * scale as i32) + 30;
            for y in 0..big_size as usize {
                for x in 0..big_size as usize {
                    let p = big_px[y * big_size as usize + x];
                    let a = (p >> 24) & 0xff;
                    if a == 0 {
                        continue;
                    }
                    let r = (p >> 16) & 0xff;
                    let g = (p >> 8) & 0xff;
                    let b = p & 0xff;
                    let out_r = (r + 0xF5u32 * (255 - a) / 255).min(255);
                    let out_g = (g + 0xF5u32 * (255 - a) / 255).min(255);
                    let out_b = (b + 0xF7u32 * (255 - a) / 255).min(255);
                    let c = 0xff00_0000 | (out_r << 16) | (out_g << 8) | out_b;
                    for dy in 0..2 {
                        for dx in 0..2 {
                            let xx = bx0 + (x * 2 + dx) as i32;
                            let yy = 20 + (y * 2 + dy) as i32;
                            canvas[(yy * w + xx) as usize] = c;
                        }
                    }
                }
            }
            col += 310;
        }
        let row_size = w as usize * 4;
        let pixel_bytes = row_size * h as usize;
        let mut bmp = Vec::with_capacity(54 + pixel_bytes);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&(54 + pixel_bytes as u32).to_le_bytes());
        bmp.extend_from_slice(&[0; 4]);
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&w.to_le_bytes());
        bmp.extend_from_slice(&(-h).to_le_bytes()); // top-down
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
        bmp.extend_from_slice(&[0; 16]);
        for p in &canvas {
            bmp.extend_from_slice(&p.to_le_bytes());
        }
        let _ = std::fs::create_dir_all(r"D:\mg_e2e_test");
        std::fs::write(r"D:\mg_e2e_test\apple_icon_preview.bmp", &bmp).unwrap();
    }

    #[test]
    fn invalid_spec_returns_none() {
        assert!(menu_icon_for(Some("")).is_none());
        assert!(menu_icon_for(Some("C:\\nonexistent_dir_xyz\\no_such_icon.ico")).is_none());
        assert!(menu_icon_for(None).is_none());
    }
}
