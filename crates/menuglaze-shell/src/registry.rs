use menuglaze_core::lazy_plan::{normalize_clsid, HandlerCandidate};
use std::collections::HashSet;
use std::path::Path;
use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ, KEY_WRITE, REG_CREATE_KEY_DISPOSITION, REG_OPTION_NON_VOLATILE, REG_SZ,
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
        KEY_READ | KEY_WRITE,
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
/// 同时清理 MenuGlaze 自己写入的 HKCU `Shell Extensions\Blocked` 项（用户原有的 Blocked 值绝不删除）。
pub fn unregister() -> Result<(), String> {
    let _ = clear_managed_blocked();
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

// ---------------------------------------------------------------------------
// v0.2 懒加载：ContextMenuHandlers 枚举与 HKCU Blocked 托管同步
// ---------------------------------------------------------------------------

const BLOCKED_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Blocked";
const SETTINGS_SUBKEY: &str = "Software\\MenuGlaze";
const MANAGED_VALUE_NAME: &str = "ManagedBlocked";

unsafe fn open_key_root(root: HKEY, subkey: &str) -> Option<RegHandle> {
    let w = wide_null(subkey);
    let mut hk = HKEY::default();
    if RegOpenKeyExW(root, PCWSTR(w.as_ptr()), None, KEY_READ, &mut hk).0 == 0 {
        Some(RegHandle(hk))
    } else {
        None
    }
}

unsafe fn query_value_sz(hk: HKEY, name: Option<&str>) -> Option<String> {
    let name_w = name.map(wide_null);
    let name_ptr = name_w
        .as_ref()
        .map(|v| PCWSTR(v.as_ptr()))
        .unwrap_or(PCWSTR::null());
    let mut len: u32 = 0;
    if RegQueryValueExW(hk, name_ptr, None, None, None, Some(&mut len)).0 != 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize / 2) + 2];
    len = (buf.len() * 2) as u32;
    if RegQueryValueExW(
        hk,
        name_ptr,
        None,
        None,
        Some(buf.as_mut_ptr() as *mut u8),
        Some(&mut len),
    )
    .0 != 0
    {
        return None;
    }
    let chars = (len as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..chars]))
}

unsafe fn enum_subkey_names(hk: HKEY) -> Vec<String> {
    let mut out = Vec::new();
    let mut idx = 0u32;
    loop {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let err = RegEnumKeyExW(
            hk,
            idx,
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
            None,
            None,
            None,
            None,
        );
        if err.0 != 0 {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
        idx += 1;
    }
    out
}

unsafe fn enum_value_names(hk: HKEY) -> Vec<String> {
    let mut out = Vec::new();
    let mut idx = 0u32;
    loop {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let err = RegEnumValueW(
            hk,
            idx,
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
            None,
            None,
            None,
            None,
        );
        if err.0 != 0 {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
        idx += 1;
    }
    out
}

/// 解析 "{8-4-4-4-12}" 形式的 CLSID 字符串为 GUID。
pub fn parse_clsid(s: &str) -> Option<GUID> {
    let t = s.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = t.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let mut d4 = [0u8; 8];
    for (i, byte) in d4.iter_mut().enumerate() {
        let seg = if i < 2 {
            &parts[3][i * 2..i * 2 + 2]
        } else {
            &parts[4][(i - 2) * 2..(i - 1) * 2]
        };
        *byte = u8::from_str_radix(seg, 16).ok()?;
    }
    Some(GUID::from_values(d1, d2, d3, d4))
}

pub fn guid_to_clsid_string(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7]
    )
}

unsafe fn resolve_clsid_from_registry(val: &str) -> Option<GUID> {
    let t = val.trim();
    if let Some(g) = parse_clsid(t) {
        return Some(g);
    }
    if t.is_empty() {
        return None;
    }
    let sub = format!("Software\\Classes\\{t}\\CLSID");
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        if let Some(hk) = open_key_root(root, &sub) {
            if let Some(def) = query_value_sz(hk.0, None) {
                if let Some(g) = parse_clsid(&def) {
                    return Some(g);
                }
            }
        }
    }
    None
}

/// 枚举本机 HKCU/HKLM 常见范围的 ContextMenuHandlers（按 CLSID 去重，跳过 MenuGlaze 自身）。
/// 匹配名使用注册子键名（如 "7-Zip"、"AABdzCtx"），与资源管理器加载顺序无关。
pub fn enumerate_context_handlers() -> Vec<HandlerCandidate> {
    const SCOPES: [&str; 6] = [
        "*",
        "AllFilesystemObjects",
        "Directory",
        "Directory\\Background",
        "Folder",
        "Drive",
    ];
    let mut out: Vec<HandlerCandidate> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    unsafe {
        for scope in SCOPES {
            let rel = format!("Software\\Classes\\{scope}\\shellex\\ContextMenuHandlers");
            for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
                let Some(hk) = open_key_root(root, &rel) else {
                    continue;
                };
                for sub_name in enum_subkey_names(hk.0) {
                    let sub_rel = format!("{rel}\\{sub_name}");
                    let def = open_key_root(root, &sub_rel)
                        .and_then(|sk| query_value_sz(sk.0, None))
                        .unwrap_or_default();
                    let g = resolve_clsid_from_registry(&def)
                        .or_else(|| resolve_clsid_from_registry(&sub_name));
                    let Some(g) = g else { continue };
                    let clsid_str = guid_to_clsid_string(&g);
                    if clsid_str == CLSID_STR || !seen.insert(clsid_str.clone()) {
                        continue;
                    }
                    out.push(HandlerCandidate {
                        name: sub_name,
                        clsid: clsid_str,
                        scope: scope.to_string(),
                    });
                }
            }
        }
    }
    out
}

/// 防护检查：若某 CLSID 同时承担图标角标（OneDrive/网盘同步状态图标）、图标处理或拷贝钩子角色，
/// 则不应放进全局 `Blocked`（否则会把它的非右键功能一并禁用）。
pub fn clsid_is_shared_shell_component(norm_clsid: &str) -> bool {
    unsafe {
        // 1. ShellIconOverlayIdentifiers：子键默认值即 CLSID
        let ovl = r"Software\Microsoft\Windows\CurrentVersion\Explorer\ShellIconOverlayIdentifiers";
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            if let Some(hk) = open_key_root(root, ovl) {
                for sub in enum_subkey_names(hk.0) {
                    let sub_rel = format!("{ovl}\\{sub}");
                    if let Some(skh) = open_key_root(root, &sub_rel) {
                        if let Some(def) = query_value_sz(skh.0, None) {
                            if parse_clsid(&def)
                                .map(|g| guid_to_clsid_string(&g))
                                .as_deref()
                                == Some(norm_clsid)
                            {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        // 2. IconHandler / CopyHookHandlers：默认值或子键名含 CLSID
        for rel in [
            r"Software\Classes\Directory\shellex\CopyHookHandlers",
            r"Software\Classes\Folder\shellex\CopyHookHandlers",
        ] {
            for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
                if let Some(hk) = open_key_root(root, rel) {
                    for name in enum_value_names(hk.0) {
                        if let Some(v) = query_value_sz(hk.0, Some(&name)) {
                            if parse_clsid(&v).map(|g| guid_to_clsid_string(&g)).as_deref()
                                == Some(norm_clsid)
                            {
                                return true;
                            }
                        }
                    }
                    for sub in enum_subkey_names(hk.0) {
                        if parse_clsid(&sub)
                            .map(|g| guid_to_clsid_string(&g))
                            .as_deref()
                            == Some(norm_clsid)
                        {
                            return true;
                        }
                        if let Some(skh) = open_key_root(root, &format!("{rel}\\{sub}")) {
                            if let Some(def) = query_value_sz(skh.0, None) {
                                if parse_clsid(&def)
                                    .map(|g| guid_to_clsid_string(&g))
                                    .as_deref()
                                    == Some(norm_clsid)
                                {
                                    return true;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    false
}

fn read_managed_blocked() -> Vec<String> {
    unsafe {
        let mut list = open_key_root(HKEY_CURRENT_USER, SETTINGS_SUBKEY)
            .and_then(|hk| query_value_sz(hk.0, Some(MANAGED_VALUE_NAME)))
            .map(|s| {
                s.split(';')
                    .map(normalize_clsid)
                    .filter(|x| parse_clsid(x).is_some())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        list.sort();
        list.dedup();
        list
    }
}

pub fn managed_blocked_clsids() -> Vec<String> {
    read_managed_blocked()
}

fn write_managed_blocked(list: &[String]) -> Result<(), String> {
    unsafe {
        let hk = create_subkey(SETTINGS_SUBKEY)?;
        if list.is_empty() {
            let _ = RegDeleteValueW(hk.0, PCWSTR(wide_null(MANAGED_VALUE_NAME).as_ptr()));
            Ok(())
        } else {
            set_named_value(hk.0, Some(MANAGED_VALUE_NAME), &list.join(";"))
        }
    }
}

/// 将 `desired` 差量同步到 HKCU `Shell Extensions\Blocked`：
/// - 只新增本次需要的 CLSID；
/// - 只删除「上一次由 MenuGlaze 写入」且本次不再需要的 CLSID；
/// - 跳过 MenuGlaze 自身与兼任图标角标/拷贝钩子的 CLSID；
///
/// 返回 (新增条数, 移除条数)。
pub fn sync_managed_blocked(desired: &[String]) -> Result<(usize, usize), String> {
    let mut target: Vec<String> = desired
        .iter()
        .map(|s| normalize_clsid(s))
        .filter(|c| {
            parse_clsid(c).is_some() && c != CLSID_STR && !clsid_is_shared_shell_component(c)
        })
        .collect();
    target.sort();
    target.dedup();

    let target_set: HashSet<&str> = target.iter().map(|s| s.as_str()).collect();
    let prev = read_managed_blocked();

    unsafe {
        let hk = create_subkey(BLOCKED_SUBKEY)?;
        let existing_names = enum_value_names(hk.0);
        let mut existing: HashSet<String> = existing_names
            .iter()
            .map(|n| n.trim().to_uppercase())
            .collect();
        // 兼容注册表里可能不带花括号的写法
        for n in &existing_names {
            if parse_clsid(n).is_some() {
                existing.insert(normalize_clsid(n));
            }
        }

        let mut added = 0usize;
        for c in &target {
            if !existing.contains(c) {
                set_named_value(hk.0, Some(c), "1")?;
                added += 1;
            }
        }

        let mut removed = 0usize;
        for p in &prev {
            if !target_set.contains(p.as_str()) && existing.contains(p) {
                let pw = wide_null(p);
                let err = RegDeleteValueW(hk.0, PCWSTR(pw.as_ptr()));
                if err.0 == 0 {
                    removed += 1;
                }
            }
        }

        write_managed_blocked(&target)?;
        Ok((added, removed))
    }
}

/// 卸载/清理：只删除 MenuGlaze 记录为「自己写入」的 Blocked 值，并清除账本。
pub fn clear_managed_blocked() -> Result<usize, String> {
    let prev = read_managed_blocked();
    if prev.is_empty() {
        return Ok(0);
    }
    let mut removed = 0usize;
    unsafe {
        if let Some(hk) = open_key_root_rw(HKEY_CURRENT_USER, BLOCKED_SUBKEY) {
            for p in &prev {
                let pw = wide_null(p);
                if RegDeleteValueW(hk.0, PCWSTR(pw.as_ptr())).0 == 0 {
                    removed += 1;
                }
            }
        }
        write_managed_blocked(&[])?;
    }
    Ok(removed)
}

unsafe fn open_key_root_rw(root: HKEY, subkey: &str) -> Option<RegHandle> {
    let w = wide_null(subkey);
    let mut hk = HKEY::default();
    if RegOpenKeyExW(
        root,
        PCWSTR(w.as_ptr()),
        None,
        KEY_READ | KEY_WRITE,
        &mut hk,
    )
    .0 == 0
    {
        Some(RegHandle(hk))
    } else {
        None
    }
}
