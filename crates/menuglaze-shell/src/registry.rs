use std::path::Path;
use windows::core::{GUID, PCWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_CREATE_KEY_DISPOSITION, REG_OPTION_NON_VOLATILE,
    REG_SZ,
};

pub const CLSID_STR: &str = "{49356C7A-23F9-4E77-B27C-549D7830AA46}";
pub const HANDLER_KEY_NAME: &str = "MenuGlaze";
pub const HANDLER_SCOPES: [&str; 4] = ["*", "Directory", "Directory\\Background", "Drive"];

pub fn clsid_guid() -> GUID {
    GUID::from_u128(0x49356c7a23f94e77b27c549d7830aa46)
}

fn clsid_subkey() -> String {
    format!("Software\\Classes\\CLSID\\{CLSID_STR}")
}

fn inproc_subkey() -> String {
    format!("{}\\InProcServer32", clsid_subkey())
}

fn handler_subkey(scope: &str) -> String {
    format!("Software\\Classes\\{scope}\\shellex\\ContextMenuHandlers\\{HANDLER_KEY_NAME}")
}

/// 将 Windows `\\?\` verbatim 路径转为普通 Win32 路径（COM 加载器兼容性更好）。
pub fn strip_verbatim_prefix(p: &str) -> String {
    if let Some(rest) = p.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = p.strip_prefix("\\\\?\\") {
        rest.to_string()
    } else {
        p.to_string()
    }
}

/// 读取当前注册表中 InProcServer32 指向的 DLL 路径（供 status 等工具查询）。
pub fn registered_dll_path() -> Option<String> {
    unsafe {
        let subkey = wide_null(&inproc_subkey());
        let mut hk = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut hk,
        )
        .0 != 0
        {
            return None;
        }
        let _guard = RegHandle(hk);
        let mut buf = [0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let err = windows::Win32::System::Registry::RegQueryValueExW(
            hk,
            PCWSTR::null(),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut len),
        );
        if err.0 != 0 || len < 2 {
            return None;
        }
        let chars = (len as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..chars]))
    }
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct RegHandle(HKEY);

impl Drop for RegHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

unsafe fn create_subkey(subkey: &str) -> Result<RegHandle, String> {
    let path = wide_null(subkey);
    let mut hk = HKEY::default();
    let mut disp: REG_CREATE_KEY_DISPOSITION = std::mem::zeroed();
    let err = RegCreateKeyExW(
        HKEY_CURRENT_USER,
        PCWSTR(path.as_ptr()),
        None,
        PCWSTR::null(),
        REG_OPTION_NON_VOLATILE,
        KEY_WRITE,
        None,
        &mut hk,
        Some(&mut disp as *mut REG_CREATE_KEY_DISPOSITION),
    );
    if err.0 != 0 {
        Err(format!("RegCreateKeyExW({subkey}) 失败，错误码 {}", err.0))
    } else {
        Ok(RegHandle(hk))
    }
}

unsafe fn set_default_value(hk: HKEY, value: &str) -> Result<(), String> {
    set_named_value(hk, None, value)
}

unsafe fn set_named_value(hk: HKEY, name: Option<&str>, value: &str) -> Result<(), String> {
    let val_w = wide_null(value);
    let name_w = name.map(wide_null);
    let name_ptr = name_w
        .as_ref()
        .map(|v| PCWSTR(v.as_ptr()))
        .unwrap_or(PCWSTR::null());
    let bytes = std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2);
    let err = RegSetValueExW(hk, name_ptr, None, REG_SZ, Some(bytes));
    if err.0 != 0 {
        Err(format!("RegSetValueExW 失败，错误码 {}", err.0))
    } else {
        Ok(())
    }
}

/// 注册到 HKCU\Software\Classes（免管理员，当前用户生效）。
pub fn register(dll_path: &Path) -> Result<(), String> {
    let dll_str = dll_path
        .to_str()
        .ok_or_else(|| "DLL 路径包含非 UTF-8 字符".to_string())?;
    if !dll_path.is_absolute() {
        return Err("注册 DLL 路径必须为绝对路径".into());
    }

    unsafe {
        let clsid_hk = create_subkey(&clsid_subkey())?;
        set_default_value(clsid_hk.0, "MenuGlaze Context Menu")?;

        let inproc_hk = create_subkey(&inproc_subkey())?;
        set_default_value(inproc_hk.0, dll_str)?;
        set_named_value(inproc_hk.0, Some("ThreadingModel"), "Apartment")?;

        for scope in HANDLER_SCOPES {
            let hk = create_subkey(&handler_subkey(scope))?;
            set_default_value(hk.0, CLSID_STR)?;
        }
    }
    Ok(())
}

/// 仅删除 MenuGlaze 自己的注册表键，不动任何其他软件项。
pub fn unregister() -> Result<(), String> {
    unsafe {
        for scope in HANDLER_SCOPES {
            let p = wide_null(&handler_subkey(scope));
            // 文件不存在错误码 2，忽略
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(p.as_ptr()));
        }
        let cp = wide_null(&clsid_subkey());
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(cp.as_ptr()));
    }
    Ok(())
}

pub fn registration_status() -> Vec<(String, bool)> {
    let mut out = Vec::new();
    unsafe {
        let cp = wide_null(&clsid_subkey());
        let mut hk = HKEY::default();
        let ok_cls = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(cp.as_ptr()),
            None,
            KEY_READ,
            &mut hk,
        )
        .0 == 0;
        if ok_cls {
            let _ = RegCloseKey(hk);
        }
        out.push((format!("CLSID {CLSID_STR}"), ok_cls));

        for scope in HANDLER_SCOPES {
            let p = wide_null(&handler_subkey(scope));
            let mut hk2 = HKEY::default();
            let ok = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(p.as_ptr()),
                None,
                KEY_READ,
                &mut hk2,
            )
            .0 == 0;
            if ok {
                let _ = RegCloseKey(hk2);
            }
            out.push((format!("ContextMenuHandlers ({scope})"), ok));
        }
    }
    out
}
