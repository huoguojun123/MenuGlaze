//! 菜单会话期钩子（WH_CALLWNDPROC）：
//! 不事后整理原生 HMENU，而是在懒加载子菜单每次 WM_INITMENUPOPUP 时触发懒加载填充；
//! 菜单关闭（WM_MENUSELECT 且 lParam==0）或长时间超时（3 分钟）时自动卸载钩子并释放懒加载会话。

use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicI32, Ordering};
use windows::Win32::Foundation::{HINSTANCE, LRESULT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT, HHOOK, HMENU, HOOKPROC,
    WH_CALLWNDPROC, WM_INITMENUPOPUP, WM_MENUSELECT,
};

thread_local! {
    static HOOK_HH: Cell<isize> = const { Cell::new(0) };
    static START_TICK: Cell<u32> = const { Cell::new(0) };
}

static ACTIVE_HOOKS: AtomicI32 = AtomicI32::new(0);
const SESSION_HOOK_TIMEOUT_MS: u32 = 180_000;

pub fn has_active_hooks() -> bool {
    ACTIVE_HOOKS.load(Ordering::Acquire) > 0
}

/// 幂等卸载当前线程的会话钩子；不触碰 lazy 会话对象（由 lazy 模块决定会话生命周期）。
pub fn uninstall_current_thread_hook() {
    let hh = HOOK_HH.with(|c| {
        let v = c.get();
        if v != 0 {
            c.set(0);
        }
        v
    });
    if hh != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(hh as *mut _));
        }
        ACTIVE_HOOKS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn install_session_hook(root_hmenu: HMENU) {
    unsafe {
        uninstall_current_thread_hook();
        if root_hmenu.0.is_null() {
            return;
        }
        let hinst: HINSTANCE = crate::dll_module_handle();
        match SetWindowsHookExW(
            WH_CALLWNDPROC,
            hook_proc_raw(),
            Some(hinst),
            current_thread_id(),
        ) {
            Ok(hh) => {
                HOOK_HH.with(|c| c.set(hh.0 as isize));
                START_TICK.with(|c| c.set(GetTickCount()));
                ACTIVE_HOOKS.fetch_add(1, Ordering::AcqRel);
            }
            Err(_) => {
                // 钩子安装失败时菜单保持首屏分组外观（子菜单暂不懒加载填充），不影响原菜单弹出
            }
        }
    }
}

fn hook_proc_raw() -> HOOKPROC {
    Some(call_wnd_proc)
}

fn current_thread_id() -> u32 {
    unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
}

unsafe extern "system" fn call_wnd_proc(
    code: i32,
    wparam: WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> LRESULT {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if code < 0 || lparam.0 == 0 {
            return;
        }
        let msg = &*(lparam.0 as *const CWPSTRUCT);
        let hh = HOOK_HH.with(|c| c.get());
        if hh == 0 {
            return;
        }

        // 超时兜底：若菜单异常未走 WM_MENUSELECT(lParam==0) 关闭路径，超时也安全释放会话与钩子
        let elapsed = GetTickCount().wrapping_sub(START_TICK.with(|c| c.get()));
        if elapsed > SESSION_HOOK_TIMEOUT_MS {
            crate::lazy::clear_session();
            return;
        }

        if msg.message == WM_INITMENUPOPUP {
            let hm = HMENU(msg.wParam.0 as *mut _);
            crate::lazy::on_init_menu_popup(hm);
        } else if msg.message == WM_MENUSELECT && msg.lParam.0 == 0 {
            crate::lazy::clear_session();
        }
    }));

    CallNextHookEx(None, code, wparam, lparam)
}
