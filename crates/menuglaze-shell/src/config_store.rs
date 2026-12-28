use menuglaze_core::config::parse_and_validate_toml;
use menuglaze_core::planner::CompiledConfig;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    GetFileAttributesExW, GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA,
};

struct CachedEntry {
    path: PathBuf,
    mtime: i64,
    size: u32,
    /// None 表示该版本配置解析/校验失败：在文件再次修改前不再重复读盘解析，也不执行整理。
    cfg: Option<Arc<CompiledConfig>>,
}

static CACHE: RwLock<Option<CachedEntry>> = RwLock::new(None);

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn file_stamp(path: &Path) -> Option<(i64, u32)> {
    let s = path.to_string_lossy().to_string();
    let w = wide_null(&s);
    unsafe {
        let mut data: WIN32_FILE_ATTRIBUTE_DATA = std::mem::zeroed();
        if GetFileAttributesExW(
            PCWSTR(w.as_ptr()),
            GetFileExInfoStandard,
            &mut data as *mut _ as *mut _,
        )
        .is_ok()
        {
            let ft = data.ftLastWriteTime;
            let mtime =
                ((ft.dwHighDateTime as i64) << 32) | (ft.dwLowDateTime as i64 & 0xFFFF_FFFF);
            Some((mtime, data.nFileSizeLow))
        } else {
            None
        }
    }
}

/// 配置文件查找顺序：
/// 1. 环境变量 MENU_GLAZE_CONFIG
/// 2. DLL 同目录 menuglaze.toml（便携优先）
/// 3. %APPDATA%\MenuGlaze\menuglaze.toml
pub fn find_config_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("MENU_GLAZE_CONFIG") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    if let Some(dll) = crate::dll_file_path() {
        if let Some(dir) = dll.parent() {
            let candidate = dir.join("menuglaze.toml");
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    // 查询注册表中实际注册的 DLL 目录（使 CLI status/check 也能找到 Explorer 使用的配置）
    if let Some(reg_dll) = crate::registry::registered_dll_path() {
        let p = PathBuf::from(crate::registry::strip_verbatim_prefix(&reg_dll));
        if let Some(dir) = p.parent() {
            let candidate = dir.join("menuglaze.toml");
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let candidate = PathBuf::from(appdata)
            .join("MenuGlaze")
            .join("menuglaze.toml");
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

/// 每次右键仅做一次文件属性 syscall；内容未变直接返回内存中的 Arc。
/// 若配置写坏则返回 None（跳过本次整理，沿用原生菜单），并记住该 mtime 避免反复解析坏文件。
pub fn get_active_config() -> Option<Arc<CompiledConfig>> {
    let path = find_config_path()?;
    let (mtime, size) = file_stamp(&path)?;

    if let Ok(guard) = CACHE.read() {
        if let Some(entry) = guard.as_ref() {
            if entry.path == path && entry.mtime == mtime && entry.size == size {
                return entry.cfg.clone();
            }
        }
    }

    let loaded = std::fs::read_to_string(&path)
        .ok()
        .and_then(|txt| parse_and_validate_toml(&txt).ok())
        .map(|cfg| Arc::new(CompiledConfig::new(&cfg)));

    if let Ok(mut guard) = CACHE.write() {
        *guard = Some(CachedEntry {
            path: path.clone(),
            mtime,
            size,
            cfg: loaded.clone(),
        });
    }
    loaded
}
