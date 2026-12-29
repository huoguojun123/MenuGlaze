//! 统一右键项清单扫描（在后台线程执行）：
//! - 枚举所有注册的第三方 COM ContextMenuHandlers（含已被 Blocked 的，便于用户重新启用）；
//! - 对样本（软件快捷方式 `.lnk`、程序 `.exe`、文本 `.txt`、压缩包 `.zip`、文件夹）构建真实合并 `IContextMenu`，
//!   提取非分隔线/非 MenuGlaze 分组项的标题、wID、默认态与原生 `hbmpItem` 图标；
//! - 对第三方 handler 按其注册作用域选择样本单独 `CoCreateInstance + Initialize + QueryContextMenu`：
//!   拿到该扩展真实菜单文字（如把 `AABdzCtx` 显示为 Bandizip）与运行时 `hbmpItem` 图标；
//! - 系统内置项若无运行时位图则回退到内置 SDF 线性小图标。
//!
//! 注意：配置归宿统一生效，场景标签仅供用户参考来源。

use menuglaze_core::lazy_plan::{normalize_clsid, HandlerCandidate};
use menuglaze_core::unified::{handler_uid, item_uid};
use menuglaze_shell::registry;
use std::collections::BTreeMap;
use std::path::Path;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    AlphaBlend, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetDIBits,
    GetObjectW, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IDataObject, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CLASSES_ROOT, KEY_READ, REG_SZ,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ExtractIconExW, IContextMenu, IShellExtInit, IShellFolder, IShellLinkW, SHBindToParent,
    SHCreateDataObject, SHParseDisplayName, CMF_NORMAL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyIcon, DestroyMenu, DrawIconEx, GetMenuItemCount, GetMenuItemInfoW,
    GetSystemMetrics, DI_NORMAL, HMENU, MENUITEMINFOW, MFS_DEFAULT, MFT_SEPARATOR, MIIM_BITMAP,
    MIIM_DATA, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU, SM_CXMENUCHECK,
};

/// 与 shell lazy.rs 中 MG_GROUP_MAGIC 保持一致（跳过 MenuGlaze 自己插入的分组项）。
const MG_GROUP_MAGIC: usize = 0x4D47_5A21;

#[derive(Clone, Debug)]
pub struct IconRgba {
    pub w: usize,
    pub h: usize,
    /// 非预乘（straight alpha）RGBA 字节序列，与 egui `from_rgba_unmultiplied` 对应。
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Extension,
    System,
    StaticVerb,
}

#[derive(Clone, Debug)]
pub struct CatalogItem {
    pub uid: String,
    pub label: String,
    pub raw_title: String,
    pub kind: SourceKind,
    pub scenes: Vec<String>,
    pub scope: String,
    pub icon_rgba: Option<IconRgba>,
    pub is_shared_component: bool,
    pub w_id: u32,
    pub is_default: bool,
    pub handler_name: String,
    pub clsid: String,
}

pub struct ScanOutput {
    pub items: Vec<CatalogItem>,
    pub candidates: Vec<HandlerCandidate>,
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn pretty_label(raw: &str) -> String {
    let mut s: String = raw.chars().filter(|&c| c != '&').collect();
    s = s.trim().to_string();
    if s.ends_with("...") {
        s.truncate(s.len() - 3);
        s = s.trim().to_string();
    }
    for (open, close) in [('(', ')'), ('（', '）')] {
        if s.ends_with(close) {
            if let Some(pos) = s.rfind(open) {
                let inner = &s[pos + open.len_utf8()..s.len() - close.len_utf8()];
                if inner.chars().count() == 1 && !inner.contains(' ') {
                    s.truncate(pos);
                    s = s.trim().to_string();
                }
            }
        }
    }
    s
}

fn push_unpremultiplied(rgba: &mut Vec<u8>, b: u32, g: u32, r: u32, a: u32) {
    if a == 0 {
        rgba.extend_from_slice(&[0, 0, 0, 0]);
    } else if a >= 255 {
        rgba.extend_from_slice(&[r as u8, g as u8, b as u8, 255]);
    } else {
        let ru = ((r * 255 + a / 2) / a).min(255);
        let gu = ((g * 255 + a / 2) / a).min(255);
        let bu = ((b * 255 + a / 2) / a).min(255);
        rgba.extend_from_slice(&[ru as u8, gu as u8, bu as u8, a as u8]);
    }
}

pub unsafe fn hbitmap_to_icon_rgba(hbmp: HBITMAP) -> Option<IconRgba> {
    if hbmp.0.is_null() {
        return None;
    }
    let mut bmp: BITMAP = std::mem::zeroed();
    if GetObjectW(
        HGDIOBJ(hbmp.0),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bmp as *mut BITMAP as *mut core::ffi::c_void),
    ) <= 0
    {
        return None;
    }
    let w = bmp.bmWidth.clamp(1, 128);
    let h = bmp.bmHeight.abs().clamp(1, 128);
    let mut px = vec![0u32; (w * h) as usize];
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h; // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB.0;
    let hdc = GetDC(None);
    let rows = GetDIBits(
        hdc,
        hbmp,
        0,
        h as u32,
        Some(px.as_mut_ptr() as *mut core::ffi::c_void),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    ReleaseDC(None, hdc);
    if rows <= 0 {
        return None;
    }
    let mut max_alpha = px.iter().map(|&p| p >> 24).max().unwrap_or(0);
    if max_alpha == 0 && bmp.bmBitsPixel == 32 {
        // GetDIBits 对非 DIB section 句柄常丢失 alpha；用 AlphaBlend 重绘到已清零 DIB 恢复真实 alpha。
        let mut rec_px = vec![0u32; (w * h) as usize];
        if unsafe { alpha_blend_to_pixels(hbmp, w, h, &mut rec_px) } {
            let rec_max = rec_px.iter().map(|&p| p >> 24).max().unwrap_or(0);
            if rec_max > 0 {
                px = rec_px;
                max_alpha = rec_max;
            } else {
                // 源本身全透明
                return Some(IconRgba {
                    w: w as usize,
                    h: h as usize,
                    rgba: vec![0; (w * h * 4) as usize],
                });
            }
        }
    }
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for &p in &px {
        let b = p & 0xff;
        let g = (p >> 8) & 0xff;
        let r = (p >> 16) & 0xff;
        let a = if max_alpha == 0 {
            // 24bpp 或不带 alpha 的纯色位图：纯黑视为透明底
            if r == 0 && g == 0 && b == 0 {
                0
            } else {
                255
            }
        } else {
            (p >> 24) & 0xff
        };
        push_unpremultiplied(&mut rgba, b, g, r, a);
    }
    Some(IconRgba {
        w: w as usize,
        h: h as usize,
        rgba,
    })
}

unsafe fn alpha_blend_to_pixels(hbmp: HBITMAP, w: i32, h: i32, out: &mut [u32]) -> bool {
    unsafe {
        let screen = GetDC(None);
        let dst_dc = CreateCompatibleDC(Some(screen));
        let src_dc = CreateCompatibleDC(Some(screen));
        if dst_dc.is_invalid() || src_dc.is_invalid() {
            if !dst_dc.is_invalid() {
                let _ = DeleteDC(dst_dc);
            }
            if !src_dc.is_invalid() {
                let _ = DeleteDC(src_dc);
            }
            ReleaseDC(None, screen);
            return false;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dst_bmp = match CreateDIBSection(Some(dst_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        {
            Ok(h) => h,
            Err(_) => {
                let _ = DeleteDC(src_dc);
                let _ = DeleteDC(dst_dc);
                ReleaseDC(None, screen);
                return false;
            }
        };
        let old_dst = SelectObject(dst_dc, HGDIOBJ(dst_bmp.0));
        let old_src = SelectObject(src_dc, HGDIOBJ(hbmp.0));
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let ok = AlphaBlend(dst_dc, 0, 0, w, h, src_dc, 0, 0, w, h, blend).as_bool();
        if ok && !bits.is_null() {
            std::ptr::copy_nonoverlapping(bits as *const u32, out.as_mut_ptr(), (w * h) as usize);
        }
        SelectObject(dst_dc, old_dst);
        SelectObject(src_dc, old_src);
        let _ = DeleteObject(HGDIOBJ(dst_bmp.0));
        let _ = DeleteDC(src_dc);
        let _ = DeleteDC(dst_dc);
        ReleaseDC(None, screen);
        ok
    }
}

unsafe fn hicon_to_icon_rgba(
    hicon: windows::Win32::UI::WindowsAndMessaging::HICON,
) -> Option<IconRgba> {
    if hicon.0.is_null() {
        return None;
    }
    let sz = GetSystemMetrics(SM_CXMENUCHECK).clamp(16, 32);
    let hdc_screen = GetDC(None);
    let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sz,
            biHeight: -sz,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let hbmp_res = CreateDIBSection(Some(hdc_mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
    let out = if let Ok(hbmp) = hbmp_res {
        if !bits.is_null() {
            std::ptr::write_bytes(bits as *mut u8, 0, (sz * sz * 4) as usize);
        }
        let old = SelectObject(hdc_mem, HGDIOBJ(hbmp.0));
        let _ = DrawIconEx(hdc_mem, 0, 0, hicon, sz, sz, 0, None, DI_NORMAL);
        SelectObject(hdc_mem, old);
        let px = std::slice::from_raw_parts(bits as *const u32, (sz * sz) as usize);
        let mut rgba = Vec::with_capacity((sz * sz * 4) as usize);
        for &p in px {
            push_unpremultiplied(
                &mut rgba,
                p & 0xff,
                (p >> 8) & 0xff,
                (p >> 16) & 0xff,
                p >> 24,
            );
        }
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        Some(IconRgba {
            w: sz as usize,
            h: sz as usize,
            rgba,
        })
    } else {
        None
    };
    let _ = DeleteDC(hdc_mem);
    ReleaseDC(None, hdc_screen);
    let _ = DestroyIcon(hicon);
    out
}

/// 展开字符串中的 `%VAR%` 环境变量占位（纯 Rust 实现）。
fn expand_env_vars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('%') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        match after.find('%') {
            Some(end) => {
                let var = &after[..end];
                if !var.is_empty() && !var.contains('\\') {
                    match std::env::var(var) {
                        Ok(val) => out.push_str(&val),
                        Err(_) => {
                            out.push('%');
                            out.push_str(var);
                            out.push('%');
                        }
                    }
                } else {
                    out.push('%');
                    out.push_str(var);
                    out.push('%');
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[pos..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

fn default_icon_spec_for_clsid(clsid: &str) -> Option<String> {
    let path = format!("CLSID\\{clsid}\\DefaultIcon");
    unsafe {
        let pw = wide_null(&path);
        let mut hk: HKEY = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CLASSES_ROOT,
            PCWSTR(pw.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hk,
        )
        .is_err()
        {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let mut ty = REG_SZ;
        let r = RegQueryValueExW(
            hk,
            None,
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut len),
        );
        let _ = RegCloseKey(hk);
        if r.is_err() {
            return None;
        }
        let chars = (len as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..chars])
            .trim_end_matches('\0')
            .to_string();
        if s.trim().is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

unsafe fn load_small_icon(spec: &str) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    let expanded = expand_env_vars(spec);
    let (path_part, idx) = match expanded.rfind(',') {
        Some(p) if expanded[p + 1..].trim().parse::<i32>().is_ok() => (
            expanded[..p].trim().to_string(),
            expanded[p + 1..].trim().parse::<i32>().unwrap_or(0),
        ),
        _ => (expanded.trim().to_string(), 0),
    };
    let path = path_part.trim_matches('"').to_string();
    if path.is_empty() {
        return None;
    }
    let w = wide_null(&path);
    let mut small = windows::Win32::UI::WindowsAndMessaging::HICON::default();
    let n = ExtractIconExW(PCWSTR(w.as_ptr()), idx, None, Some(&mut small), 1);
    if n > 0 && !small.0.is_null() {
        Some(small)
    } else {
        None
    }
}

unsafe fn read_menu_text(hmenu: HMENU, pos: u32) -> String {
    let mut mii = MENUITEMINFOW {
        cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_STRING,
        ..Default::default()
    };
    if GetMenuItemInfoW(hmenu, pos, true, &mut mii).is_err() {
        return String::new();
    }
    let mut buf = vec![0u16; (mii.cch as usize) + 2];
    mii.cch = buf.len() as u32;
    mii.dwTypeData = windows::core::PWSTR(buf.as_mut_ptr());
    if GetMenuItemInfoW(hmenu, pos, true, &mut mii).is_err() {
        return String::new();
    }
    let n = (mii.cch as usize).min(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

fn create_sample_lnk(path: &Path, target: &str) -> bool {
    unsafe {
        let link: windows::core::Result<IShellLinkW> = CoCreateInstance(
            &windows::Win32::UI::Shell::ShellLink,
            None,
            CLSCTX_INPROC_SERVER,
        );
        let Ok(link) = link else {
            return false;
        };
        let tw = wide_null(target);
        if link.SetPath(PCWSTR(tw.as_ptr())).is_err() {
            return false;
        }
        let Ok(pf) = link.cast::<IPersistFile>() else {
            return false;
        };
        let pw = wide_null(&path.to_string_lossy());
        pf.Save(PCWSTR(pw.as_ptr()), true).is_ok()
    }
}

/// 单个样本路径解析后的 PIDL 与 IDataObject 上下文，析构时释放内存。
struct SampleContext {
    scene_label: String,
    kind_tag: SampleKindTag,
    full_pidl: *mut ITEMIDLIST,
    dir_pidl: *mut ITEMIDLIST,
    child_pidl: *mut ITEMIDLIST,
    dataobj: Option<IDataObject>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SampleKindTag {
    SoftwareLnk,
    Folder,
    Background,
    Other,
}

impl Drop for SampleContext {
    fn drop(&mut self) {
        unsafe {
            if !self.full_pidl.is_null() {
                CoTaskMemFree(Some(self.full_pidl as *const core::ffi::c_void));
            }
            if !self.dir_pidl.is_null() {
                CoTaskMemFree(Some(self.dir_pidl as *const core::ffi::c_void));
            }
        }
    }
}

unsafe fn make_sample_ctx(
    path: &Path,
    scene_label: &str,
    tag: SampleKindTag,
) -> Option<SampleContext> {
    let pw = wide_null(&path.to_string_lossy());
    let mut full_pidl = std::ptr::null_mut();
    if SHParseDisplayName(PCWSTR(pw.as_ptr()), None, &mut full_pidl, 0, None).is_err()
        || full_pidl.is_null()
    {
        return None;
    }
    let mut child_pid: *mut ITEMIDLIST = std::ptr::null_mut();
    let _parent: windows::core::Result<IShellFolder> =
        SHBindToParent(full_pidl, Some(&mut child_pid as *mut *mut ITEMIDLIST));
    let parent_dir = if tag == SampleKindTag::Background {
        path.to_path_buf()
    } else {
        path.parent().unwrap_or(path).to_path_buf()
    };
    let dpw = wide_null(&parent_dir.to_string_lossy());
    let mut dir_pidl = std::ptr::null_mut();
    if SHParseDisplayName(PCWSTR(dpw.as_ptr()), None, &mut dir_pidl, 0, None).is_err()
        || dir_pidl.is_null()
    {
        CoTaskMemFree(Some(full_pidl as *const core::ffi::c_void));
        return None;
    }
    let child_arr: Vec<*const ITEMIDLIST> = if tag == SampleKindTag::Background {
        Vec::new()
    } else {
        vec![if child_pid.is_null() {
            full_pidl as *const ITEMIDLIST
        } else {
            child_pid as *const ITEMIDLIST
        }]
    };
    let dataobj: Option<IDataObject> = if tag == SampleKindTag::Background {
        None
    } else {
        SHCreateDataObject(
            Some(dir_pidl as *const ITEMIDLIST),
            Some(&child_arr),
            None::<&IDataObject>,
        )
        .ok()
    };
    Some(SampleContext {
        scene_label: scene_label.to_string(),
        kind_tag: tag,
        full_pidl,
        dir_pidl,
        child_pidl: if tag == SampleKindTag::Background || child_pid.is_null() {
            if tag == SampleKindTag::Background {
                std::ptr::null_mut()
            } else {
                full_pidl
            }
        } else {
            child_pid
        },
        dataobj,
    })
}

pub fn run_scan() -> ScanOutput {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let mut map: BTreeMap<String, CatalogItem> = BTreeMap::new();

    // 1. COM 第三方扩展（先插占位，后面逐个实例化补真实标题与图标）
    let candidates = registry::enumerate_context_handlers();
    for c in &candidates {
        let norm = normalize_clsid(&c.clsid);
        let is_shared = registry::clsid_is_shared_shell_component(&norm);
        let icon_rgba = default_icon_spec_for_clsid(&norm)
            .and_then(|spec| unsafe { load_small_icon(&spec) })
            .and_then(|h| unsafe { hicon_to_icon_rgba(h) });
        let clean_name = c.name.trim().to_string();
        let label = if clean_name.starts_with('{') {
            let bare = norm.trim_matches('{');
            let short8 = &bare[..8.min(bare.len())];
            format!("扩展 {short8}")
        } else {
            clean_name
        };
        map.insert(
            handler_uid(&norm),
            CatalogItem {
                uid: handler_uid(&norm),
                label,
                raw_title: c.name.clone(),
                kind: SourceKind::Extension,
                scenes: Vec::new(),
                scope: c.scope.clone(),
                icon_rgba,
                is_shared_component: is_shared,
                w_id: 0,
                is_default: false,
                handler_name: c.name.clone(),
                clsid: norm,
            },
        );
    }

    // 2. 准备样本上下文（重点覆盖软件图标 .lnk 场景）
    let base = std::env::temp_dir().join("menuglaze_scan_samples");
    let _ = std::fs::create_dir_all(&base);
    let txt = base.join("示例文档.txt");
    let _ = std::fs::write(&txt, "MenuGlaze scan sample\r\n");
    let zip = base.join("示例压缩包.zip");
    let mut zbytes = vec![0x50u8, 0x4b, 0x05, 0x06];
    zbytes.resize(22, 0);
    let _ = std::fs::write(&zip, zbytes);
    let exe = base.join("示例程序.exe");
    if !exe.exists() {
        let _ = std::fs::write(&exe, b"MZ");
    }
    let lnk = base.join("示例软件.lnk");
    create_sample_lnk(&lnk, r"C:\Windows\System32\notepad.exe");
    let dir = base.join("示例文件夹");
    let _ = std::fs::create_dir_all(&dir);

    let mut samples: Vec<SampleContext> = Vec::new();
    unsafe {
        if let Some(s) = make_sample_ctx(&txt, "文本文件", SampleKindTag::Other) {
            samples.push(s);
        }
        if let Some(s) = make_sample_ctx(&zip, "压缩包", SampleKindTag::Other) {
            samples.push(s);
        }
        if let Some(s) = make_sample_ctx(&exe, "程序(.exe)", SampleKindTag::Other) {
            samples.push(s);
        }
        if let Some(s) = make_sample_ctx(&lnk, "软件图标(.lnk)", SampleKindTag::SoftwareLnk) {
            samples.push(s);
        }
        if let Some(s) = make_sample_ctx(&dir, "文件夹", SampleKindTag::Folder) {
            samples.push(s);
        }
        let desktop = std::env::var_os("USERPROFILE")
            .map(|u| std::path::PathBuf::from(u).join("Desktop"))
            .unwrap_or_else(|| base.clone());
        if let Some(s) = make_sample_ctx(&desktop, "桌面背景", SampleKindTag::Background) {
            samples.push(s);
        }
    }

    // 3. 合并菜单扫描（拿静态项、系统项与已原生加载项的真实 hbmpItem 图标）
    for s in &samples {
        unsafe {
            scan_composite_menu(s, &mut map);
        }
    }

    // 4. 逐个第三方 handler 独立实例化扫描（含已被 Blocked 的扩展）
    for c in &candidates {
        let norm = normalize_clsid(&c.clsid);
        let h_uid = handler_uid(&norm);
        let scope_lc = c.scope.trim().to_ascii_lowercase().replace('/', "\\");
        let target_tag = match scope_lc.as_str() {
            "directory\\background" => SampleKindTag::Background,
            "directory" | "folder" | "drive" => SampleKindTag::Folder,
            _ => SampleKindTag::SoftwareLnk,
        };
        let chosen: Option<&SampleContext> = samples
            .iter()
            .find(|s| s.kind_tag == target_tag)
            .or_else(|| samples.iter().find(|s| s.kind_tag == SampleKindTag::Other));
        if let Some(sc) = chosen {
            unsafe {
                probe_single_handler(c, &h_uid, sc, &mut map);
            }
        }
    }

    // 5. 兜底矢量图标：系统项用 SDF 小图标；扩展/菜单项若无原生图标，按功能语义匹配分组矢量图标
    let sys_light = menuglaze_shell::icons::apps_use_light_theme();
    for it in map.values_mut() {
        if it.icon_rgba.is_some() {
            continue;
        }
        if it.kind == SourceKind::System {
            it.icon_rgba = Some(crate::sys_icons::system_icon_rgba(&it.uid, 20));
        } else {
            let spec = semantic_fallback_spec(it);
            it.icon_rgba = render_builtin_straight_rgba(&spec, 20, sys_light);
        }
    }

    let mut items: Vec<CatalogItem> = map.into_values().collect();
    items.sort_by(|a, b| {
        fn rank(k: SourceKind) -> u8 {
            match k {
                SourceKind::System => 0,
                SourceKind::Extension => 1,
                SourceKind::StaticVerb => 2,
            }
        }
        rank(a.kind)
            .cmp(&rank(b.kind))
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });

    unsafe {
        CoUninitialize();
    }
    ScanOutput { items, candidates }
}

unsafe fn scan_composite_menu(s: &SampleContext, map: &mut BTreeMap<String, CatalogItem>) {
    if s.kind_tag == SampleKindTag::Background {
        return; // 背景专属扩展在第 4 步单独实例化覆盖
    }
    let Ok(parent) = SHBindToParent::<IShellFolder>(s.full_pidl, None) else {
        return;
    };
    let icm_res: windows::core::Result<IContextMenu> =
        parent.GetUIObjectOf(HWND::default(), &[s.child_pidl as *const ITEMIDLIST], None);
    if let Ok(icm) = icm_res {
        if let Ok(hmenu) = CreatePopupMenu() {
            let _ = icm.QueryContextMenu(hmenu, 0, 100, 30000, CMF_NORMAL);
            collect_hmenu_items(hmenu, &s.scene_label, map);
            let _ = DestroyMenu(hmenu);
        }
    }
}

struct RawItemInfo {
    uid: String,
    title: String,
    pretty: String,
    w_id: u32,
    is_default: bool,
    icon: Option<IconRgba>,
}

unsafe fn read_raw_items(hmenu: HMENU) -> Vec<RawItemInfo> {
    let mut out = Vec::new();
    let count = GetMenuItemCount(Some(hmenu)).max(0) as u32;
    for pos in 0..count {
        let mut mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_FTYPE
                | MIIM_ID
                | MIIM_STRING
                | MIIM_BITMAP
                | MIIM_DATA
                | MIIM_SUBMENU
                | MIIM_STATE,
            ..Default::default()
        };
        if GetMenuItemInfoW(hmenu, pos, true, &mut mii).is_err() {
            continue;
        }
        if (mii.fType.0 & MFT_SEPARATOR.0) != 0 || mii.dwItemData == MG_GROUP_MAGIC {
            continue;
        }
        let title = read_menu_text(hmenu, pos);
        if title.trim().is_empty() {
            continue;
        }
        let is_default = (mii.fState.0 & MFS_DEFAULT.0) != 0;
        let uid = item_uid(mii.wID, is_default, &title);
        let icon = hbitmap_to_icon_rgba(mii.hbmpItem);
        let pretty = pretty_label(&title);
        out.push(RawItemInfo {
            uid,
            title,
            pretty,
            w_id: mii.wID,
            is_default,
            icon,
        });
    }
    out
}

unsafe fn collect_hmenu_items(
    hmenu: HMENU,
    scene_label: &str,
    map: &mut BTreeMap<String, CatalogItem>,
) {
    for r in read_raw_items(hmenu) {
        if let Some(existing) = map.get_mut(&r.uid) {
            if existing.icon_rgba.is_none() && r.icon.is_some() {
                existing.icon_rgba = r.icon;
            }
            if !existing.scenes.iter().any(|s| s == scene_label) {
                existing.scenes.push(scene_label.to_string());
            }
        } else {
            let is_sys = r.uid.starts_with("sys:");
            map.insert(
                r.uid.clone(),
                CatalogItem {
                    uid: r.uid,
                    label: r.pretty,
                    raw_title: r.title,
                    kind: if is_sys {
                        SourceKind::System
                    } else {
                        SourceKind::StaticVerb
                    },
                    scenes: vec![scene_label.to_string()],
                    scope: String::new(),
                    icon_rgba: r.icon,
                    is_shared_component: false,
                    w_id: r.w_id,
                    is_default: r.is_default,
                    handler_name: String::new(),
                    clsid: String::new(),
                },
            );
        }
    }
}

unsafe fn probe_single_handler(
    c: &HandlerCandidate,
    h_uid: &str,
    sc: &SampleContext,
    map: &mut BTreeMap<String, CatalogItem>,
) {
    let Some(guid) = registry::parse_clsid(&c.clsid) else {
        return;
    };
    let icm_res: windows::core::Result<IContextMenu> =
        CoCreateInstance(&guid, None, CLSCTX_INPROC_SERVER);
    let Ok(icm) = icm_res else {
        return;
    };
    if let Ok(init) = icm.cast::<IShellExtInit>() {
        let _ = init.Initialize(
            Some(sc.dir_pidl as *const ITEMIDLIST),
            sc.dataobj.as_ref(),
            None,
        );
    }
    let Ok(hmenu) = CreatePopupMenu() else {
        return;
    };
    let hr = icm.QueryContextMenu(hmenu, 0, 2000, 28000, CMF_NORMAL);
    if hr.0 < 0 {
        let _ = DestroyMenu(hmenu);
        return;
    }
    let raws = read_raw_items(hmenu);
    let mut budget = 96u32;
    let deep_icon = first_icon_recursive(hmenu, 0, &mut budget);
    let _ = DestroyMenu(hmenu);
    if raws.is_empty() {
        return;
    }

    let first_icon = raws.iter().find_map(|r| r.icon.clone()).or(deep_icon);
    let first_label = raws
        .iter()
        .map(|r| r.pretty.trim())
        .find(|s| !s.is_empty() && !s.starts_with('{'))
        .map(|s| s.to_string());

    for r in &raws {
        if let Some(existing) = map.get_mut(&r.uid) {
            if existing.icon_rgba.is_none() && r.icon.is_some() {
                existing.icon_rgba = r.icon.clone();
            }
        }
    }

    if let Some(entry) = map.get_mut(h_uid) {
        if let Some(fl) = first_label {
            entry.label = fl;
        }
        if first_icon.is_some() {
            entry.icon_rgba = first_icon;
        }
        if !entry.scenes.iter().any(|s| s == &sc.scene_label) {
            entry.scenes.push(sc.scene_label.clone());
        }
    }
}

fn semantic_fallback_spec(it: &CatalogItem) -> String {
    let t = format!("{} {}", it.label, it.handler_name).to_lowercase();
    if t.contains("zip")
        || t.contains("rar")
        || t.contains("压缩")
        || t.contains("解压")
        || t.contains("bandizip")
    {
        return "archive".into();
    }
    if t.contains("网盘")
        || t.contains("上传")
        || t.contains("云")
        || t.contains("quark")
        || t.contains("onedrive")
        || t.contains("同步")
        || t.contains("filesync")
    {
        return "cloud".into();
    }
    if t.contains("发送")
        || t.contains("分享")
        || t.contains("qq")
        || t.contains("share")
        || t.contains("手机")
    {
        return "share".into();
    }
    if t.contains("杀毒")
        || t.contains("火绒")
        || t.contains("安全")
        || t.contains("lock")
        || t.contains("锁")
        || t.contains("unlock")
    {
        return "shield".into();
    }
    if t.contains("文件夹")
        || t.contains("复制到")
        || t.contains("移动到")
        || t.contains("folder")
        || t.contains("库中")
    {
        return "folder".into();
    }
    "tools".into()
}

fn render_builtin_straight_rgba(spec: &str, size: i32, is_light: bool) -> Option<IconRgba> {
    let px = menuglaze_shell::icons::render_builtin_pixels(spec, size, is_light)?;
    let mut rgba = Vec::with_capacity(px.len() * 4);
    for p in px {
        push_unpremultiplied(
            &mut rgba,
            p & 0xff,
            (p >> 8) & 0xff,
            (p >> 16) & 0xff,
            (p >> 24) & 0xff,
        );
    }
    Some(IconRgba {
        w: size as usize,
        h: size as usize,
        rgba,
    })
}

fn first_icon_recursive(hmenu: HMENU, depth: u8, budget: &mut u32) -> Option<IconRgba> {
    if depth > 2 || *budget == 0 {
        return None;
    }
    unsafe {
        let count = GetMenuItemCount(Some(hmenu)).max(0) as u32;
        for pos in 0..count {
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            let mut mii = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_BITMAP | MIIM_SUBMENU | MIIM_FTYPE,
                ..Default::default()
            };
            if GetMenuItemInfoW(hmenu, pos, true, &mut mii).is_err() {
                continue;
            }
            if (mii.fType.0 & MFT_SEPARATOR.0) != 0 {
                continue;
            }
            if let Some(ic) = hbitmap_to_icon_rgba(mii.hbmpItem) {
                return Some(ic);
            }
            if !mii.hSubMenu.0.is_null() {
                if let Some(ic) = first_icon_recursive(mii.hSubMenu, depth + 1, budget) {
                    return Some(ic);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn scan_smoke_report() {
        let out = super::run_scan();
        let with_icon = out.items.iter().filter(|i| i.icon_rgba.is_some()).count();
        let ext_with_icon = out
            .items
            .iter()
            .filter(|i| i.kind == super::SourceKind::Extension && i.icon_rgba.is_some())
            .count();
        println!(
            "TOTAL items={} with_icon={} ext_with_icon={} handlers={}",
            out.items.len(),
            with_icon,
            ext_with_icon,
            out.candidates.len()
        );
        for it in out
            .items
            .iter()
            .filter(|i| i.kind == super::SourceKind::Extension)
        {
            println!(
                "  EXT icon={} label={} name={} scenes={:?}",
                it.icon_rgba.is_some(),
                it.label,
                it.handler_name,
                it.scenes
            );
        }
    }
}
