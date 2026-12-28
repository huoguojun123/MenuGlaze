use menuglaze_core::context::SceneContext;
use menuglaze_core::planner::CompiledConfig;
use std::cell::{Cell, RefCell};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use windows::Win32::Foundation::{HINSTANCE, LRESULT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT, HHOOK, HMENU, HOOKPROC,
    WH_CALLWNDPROC, WM_INITMENUPOPUP,
};

thread_local! {
    static PENDING_HMENU: Cell<isize> = const { Cell::new(0) };
    static HOOK_HH: Cell<isize> = const { Cell::new(0) };
    static START_TICK: Cell<u32> = const { Cell::new(0) };
    static PENDING_CTX: RefCell<Option<(Arc<CompiledConfig>, SceneContext)>> = const { RefCell::new(None) };
}

static ACTIVE_HOOKS: AtomicI32 = AtomicI32::new(0);
const HOOK_TIMEOUT_MS: u32 = 5000;

pub fn has_active_hooks() -> bool {
    ACTIVE_HOOKS.load(Ordering::Acquire) > 0
}

unsafe fn uninstall_current_thread_hook() {
    let hh = HOOK_HH.with(|c| {
        let v = c.get();
        if v != 0 {
            c.set(0);
        }
        v
    });
    if hh != 0 {
        let _ = UnhookWindowsHookEx(HHOOK(hh as *mut _));
        ACTIVE_HOOKS.fetch_sub(1, Ordering::AcqRel);
    }
    PENDING_HMENU.with(|c| c.set(0));
    PENDING_CTX.with(|c| c.borrow_mut().take());
}

pub fn install_context_menu_hook(hmenu: HMENU, cfg: Arc<CompiledConfig>, scene: SceneContext) {
    unsafe {
        // 先清掉当前线程可能的残留钩子，保证同线程绝不叠加
        uninstall_current_thread_hook();

        let hinst: HINSTANCE = crate::dll_module_handle();
        match SetWindowsHookExW(
            WH_CALLWNDPROC,
            hook_proc_raw(),
            Some(hinst),
            current_thread_id(),
        ) {
            Ok(hh) => {
                PENDING_HMENU.with(|c| c.set(hmenu.0 as isize));
                HOOK_HH.with(|c| c.set(hh.0 as isize));
                START_TICK.with(|c| c.set(GetTickCount()));
                PENDING_CTX.with(|c| *c.borrow_mut() = Some((cfg, scene)));
                ACTIVE_HOOKS.fetch_add(1, Ordering::AcqRel);
            }
            Err(_) => {
                // 钩子安装失败则本次不整理，不影响原菜单弹出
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
    let handled = catch_unwind(AssertUnwindSafe(|| {
        if code < 0 || lparam.0 == 0 {
            return false;
        }
        let msg = &*(lparam.0 as *const CWPSTRUCT);
        let pending = PENDING_HMENU.with(|c| c.get());
        if pending == 0 {
            return false;
        }

        // 超时自动清理（防止 Explorer 调用 QueryContextMenu 后异常取消弹出的情况）
        let elapsed = GetTickCount().wrapping_sub(START_TICK.with(|c| c.get()));
        if elapsed > HOOK_TIMEOUT_MS {
            uninstall_current_thread_hook();
            return false;
        }

        if msg.message == WM_INITMENUPOPUP && msg.wParam.0 as isize == pending {
            // 1. 先把上下文与配置从 TLS 取出来，并立刻卸载钩子（防重入第一优先级）
            let ctx = PENDING_CTX.with(|c| c.borrow_mut().take());
            uninstall_current_thread_hook();

            // 2. 检查物理 Shift 键状态
            let shift_down = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;

            // 3. 执行就地整理
            if let Some((cfg, scene)) = ctx {
                let hmenu = HMENU(msg.wParam.0 as *mut _);
                let inner = catch_unwind(AssertUnwindSafe(|| {
                    crate::winmenu::apply_plan_to_menu(hmenu, &cfg, &scene, shift_down);
                }));
                let _ = inner;
            }
        }
        false
    }))
    .unwrap_or(false);

    let _ = handled;
    CallNextHookEx(None, code, wparam, lparam)
}
