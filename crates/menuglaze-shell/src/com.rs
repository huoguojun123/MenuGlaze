use crate::{config_store, lazy};
use menuglaze_core::context::{SceneContext, SceneKind};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};
use windows::core::{implement, IUnknown, Interface, Ref, GUID, HRESULT};
use windows::Win32::Foundation::{HGLOBAL, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{
    IClassFactory, IClassFactory_Impl, IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{ReleaseStgMedium, CF_HDROP};
use windows::Win32::System::Registry::HKEY;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    DragQueryFileW, IContextMenu2_Impl, IContextMenu3, IContextMenu3_Impl, IContextMenu_Impl,
    ILClone, IShellExtInit, IShellExtInit_Impl, CMINVOKECOMMANDINFO, HDROP,
};
use windows::Win32::UI::WindowsAndMessaging::HMENU;

static LIVE_OBJECTS: AtomicI32 = AtomicI32::new(0);

pub fn live_object_count() -> i32 {
    LIVE_OBJECTS.load(Ordering::Acquire)
}

#[implement(IShellExtInit, IContextMenu3)]
struct MenuGlazeCom {
    scene: RefCell<SceneContext>,
    pidl_folder: RefCell<lazy::PidlGuard>,
    pdtobj: RefCell<Option<IDataObject>>,
    hkey_progid: RefCell<HKEY>,
}

impl Drop for MenuGlazeCom {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

impl MenuGlazeCom {
    fn create() -> Self {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        Self {
            scene: RefCell::new(SceneContext::back()),
            pidl_folder: RefCell::new(lazy::PidlGuard(std::ptr::null_mut())),
            pdtobj: RefCell::new(None),
            hkey_progid: RefCell::new(HKEY::default()),
        }
    }
}

fn extract_selection(pdtobj: &Ref<'_, IDataObject>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(obj) = pdtobj.as_ref() else {
        return out;
    };
    unsafe {
        let fmt = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let Ok(mut medium) = obj.GetData(&fmt) else {
            return out;
        };
        let hglobal: HGLOBAL = medium.u.hGlobal;
        let ptr = GlobalLock(hglobal);
        if !ptr.is_null() {
            let hdrop = HDROP(ptr);
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None).min(4096);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None) as usize;
                if len == 0 || len > 32768 {
                    continue;
                }
                let mut buf = vec![0u16; len + 1];
                let written = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
                if written > 0 {
                    buf.truncate(written.min(buf.len()));
                    out.push(String::from_utf16_lossy(&buf));
                }
            }
            let _ = GlobalUnlock(hglobal);
        }
        ReleaseStgMedium(&mut medium);
    }
    out
}

fn compute_scene_context(pdtobj: &Ref<'_, IDataObject>) -> SceneContext {
    let files = extract_selection(pdtobj);
    if files.is_empty() {
        return SceneContext::back();
    }
    let count = files.len();
    let all_dirs = files.iter().take(64).all(|p| Path::new(p).is_dir());
    let b0 = files[0].as_bytes();
    let single_drive_root =
        count == 1 && b0.len() == 3 && b0[1] == b':' && (b0[2] == b'\\' || b0[2] == b'/');

    let kind = if single_drive_root {
        SceneKind::Drive
    } else if all_dirs {
        SceneKind::Dir
    } else {
        SceneKind::File
    };

    let mut ext_set = BTreeSet::new();
    if kind == SceneKind::File {
        for p in files.iter().take(512) {
            if !Path::new(p).is_dir() {
                if let Some(ext) = Path::new(p).extension().and_then(|e| e.to_str()) {
                    if !ext.is_empty() {
                        ext_set.insert(format!(".{}", ext.to_lowercase()));
                    }
                }
            }
        }
    }

    SceneContext {
        kind,
        count,
        exts: ext_set.into_iter().collect(),
    }
}

impl IShellExtInit_Impl for MenuGlazeCom_Impl {
    fn Initialize(
        &self,
        pidlfolder: *const ITEMIDLIST,
        pdtobj: Ref<'_, IDataObject>,
        hkeyprogid: HKEY,
    ) -> windows::core::Result<()> {
        *self.scene.borrow_mut() = compute_scene_context(&pdtobj);
        *self.pdtobj.borrow_mut() = pdtobj.as_ref().cloned();
        *self.hkey_progid.borrow_mut() = hkeyprogid;
        let cloned_pidl = if pidlfolder.is_null() {
            std::ptr::null_mut()
        } else {
            unsafe { ILClone(pidlfolder) }
        };
        *self.pidl_folder.borrow_mut() = lazy::PidlGuard(cloned_pidl);
        Ok(())
    }
}

impl IContextMenu_Impl for MenuGlazeCom_Impl {
    fn QueryContextMenu(
        &self,
        hmenu: HMENU,
        indexmenu: u32,
        idcmdfirst: u32,
        idcmdlast: u32,
        uflags: u32,
    ) -> HRESULT {
        let Some(cfg) = config_store::get_active_config() else {
            return HRESULT(0);
        };
        if !cfg.general.enabled || !cfg.lazy.enabled {
            return HRESULT(0);
        }
        let scene = self.scene.borrow().clone();
        let pidl_ptr = self.pidl_folder.borrow().0 as *const ITEMIDLIST;
        let pdtobj = self.pdtobj.borrow().clone();
        let hkey = *self.hkey_progid.borrow();
        lazy::query_context_menu(
            hmenu, indexmenu, idcmdfirst, idcmdlast, uflags, cfg, scene, pidl_ptr, pdtobj, hkey,
        )
    }

    fn InvokeCommand(&self, pici: *const CMINVOKECOMMANDINFO) -> windows::core::Result<()> {
        lazy::invoke_command(pici)
    }

    fn GetCommandString(
        &self,
        idcmd: usize,
        utype: u32,
        preserved: *const u32,
        pszname: windows::core::PSTR,
        cchmax: u32,
    ) -> windows::core::Result<()> {
        lazy::get_command_string(idcmd, utype, preserved, pszname, cchmax)
    }
}

impl IContextMenu2_Impl for MenuGlazeCom_Impl {
    fn HandleMenuMsg(
        &self,
        umsg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> windows::core::Result<()> {
        lazy::handle_menu_msg(umsg, wparam, lparam)
    }
}

impl IContextMenu3_Impl for MenuGlazeCom_Impl {
    fn HandleMenuMsg2(
        &self,
        umsg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        plresult: *mut LRESULT,
    ) -> windows::core::Result<()> {
        lazy::handle_menu_msg2(umsg, wparam, lparam, plresult)
    }
}

struct MenuGlazeClassFactory;

impl Drop for MenuGlazeClassFactory {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

#[implement(IClassFactory)]
struct FactoryCom {
    _keep: MenuGlazeClassFactory,
}

impl FactoryCom {
    fn create() -> Self {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        Self {
            _keep: MenuGlazeClassFactory,
        }
    }
}

impl IClassFactory_Impl for FactoryCom_Impl {
    fn CreateInstance(
        &self,
        punkouter: Ref<'_, IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> windows::core::Result<()> {
        if !punkouter.is_null() {
            return Err(windows::core::Error::from_hresult(HRESULT(
                0x80040110u32 as i32,
            )));
        }
        if ppvobject.is_null() || riid.is_null() {
            return Err(windows::core::Error::from_hresult(HRESULT(
                0x80004003u32 as i32,
            )));
        }
        unsafe { *ppvobject = std::ptr::null_mut() };

        let obj: IContextMenu3 = MenuGlazeCom::create().into();
        let unk: IUnknown = obj.cast()?;
        let hr = unsafe { query_interface_raw(&unk, riid, ppvobject) };
        if hr.is_ok() {
            Ok(())
        } else {
            Err(windows::core::Error::from_hresult(hr))
        }
    }

    fn LockServer(&self, _flock: windows::core::BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

unsafe fn query_interface_raw(unk: &IUnknown, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    let vtbl = Interface::vtable(unk);
    (vtbl.QueryInterface)(Interface::as_raw(unk), riid, ppv)
}

pub unsafe fn create_class_factory_raw(
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> windows::core::Result<()> {
    let factory: IClassFactory = FactoryCom::create().into();
    let unk: IUnknown = factory.cast()?;
    let hr = query_interface_raw(&unk, riid, ppv);
    if hr.is_ok() {
        Ok(())
    } else {
        Err(windows::core::Error::from_hresult(hr))
    }
}
