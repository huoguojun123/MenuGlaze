pub mod config_store;
pub mod registry;

mod com;
mod hook;
pub mod icons;
mod lazy;

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::{BOOL, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
};

static MODULE_HANDLE: AtomicIsize = AtomicIsize::new(0);

/// # Safety
/// 仅由 Windows 加载器在进程加载/卸载 DLL 时调用。
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst: HINSTANCE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        MODULE_HANDLE.store(hinst.0 as isize, Ordering::Relaxed);
    }
    BOOL(1)
}

pub fn dll_module_handle() -> HINSTANCE {
    let cached = MODULE_HANDLE.load(Ordering::Relaxed);
    if cached != 0 {
        return HINSTANCE(cached as *mut c_void);
    }
    unsafe {
        let mut hmod: HMODULE = HMODULE::default();
        let addr = PCWSTR(DllMain as *const () as *const u16);
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
            addr,
            &mut hmod as *mut HMODULE,
        )
        .is_ok()
        {
            MODULE_HANDLE.store(hmod.0 as isize, Ordering::Relaxed);
            return HINSTANCE(hmod.0);
        }
    }
    HINSTANCE::default()
}

pub fn dll_file_path() -> Option<PathBuf> {
    let hinst = dll_module_handle();
    if hinst.0.is_null() {
        return None;
    }
    unsafe {
        let mut buf = vec![0u16; 1024];
        loop {
            let n = GetModuleFileNameW(Some(HMODULE(hinst.0)), &mut buf);
            if n == 0 {
                return None;
            }
            if (n as usize) < buf.len() - 1 {
                buf.truncate(n as usize);
                return Some(PathBuf::from(String::from_utf16_lossy(&buf)));
            }
            buf.resize(buf.len() * 2, 0);
        }
    }
}

const E_FAIL_HR: HRESULT = HRESULT(0x80004005u32 as i32);

/// # Safety
/// 调用方须提供有效的 CLSID/RIID 指针与可写的 ppv 指针。
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return HRESULT(0x80004003u32 as i32); // E_POINTER
    }
    *ppv = std::ptr::null_mut();
    if *rclsid != registry::clsid_guid() {
        return HRESULT(0x80040111u32 as i32); // CLASS_E_CLASSNOTAVAILABLE
    }
    match com::create_class_factory_raw(riid, ppv) {
        Ok(()) => HRESULT(0),
        Err(e) => e.code(),
    }
}

/// # Safety
/// 由 COM 运行时调用，无参数要求。
#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    if com::live_object_count() == 0 && !hook::has_active_hooks() {
        HRESULT(0)
    } else {
        HRESULT(1)
    }
}

/// # Safety
/// 由 regsvr32 或安装器调用，写入当前用户 HKCU 注册表。
#[no_mangle]
pub unsafe extern "system" fn DllRegisterServer() -> HRESULT {
    match dll_file_path() {
        Some(p) => match registry::register(&p) {
            Ok(()) => HRESULT(0),
            Err(_) => E_FAIL_HR,
        },
        None => E_FAIL_HR,
    }
}

/// # Safety
/// 由 regsvr32 或卸载器调用，清理当前用户 HKCU 注册表。
#[no_mangle]
pub unsafe extern "system" fn DllUnregisterServer() -> HRESULT {
    match registry::unregister() {
        Ok(()) => HRESULT(0),
        Err(_) => E_FAIL_HR,
    }
}
