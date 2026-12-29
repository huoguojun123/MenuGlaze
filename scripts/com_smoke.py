# -*- coding: utf-8 -*-
"""
MenuGlaze COM 端到端冒烟测试（纯 Python 标准库 ctypes，零第三方依赖）。
前提：已执行 cmenu install --dir D:\\Apps\\MenuGlaze（写入 HKCU 注册项）。
运行：python scripts/com_smoke.py
验证：CoCreateInstance 加载 DLL → QI IContextMenu → Initialize → QueryContextMenu 不占 ID
      → TrackPopupMenuEx 触发 WM_INITMENUPOPUP 钩子 → 菜单实际完成分组且原有命令 ID 全保留。
"""
import ctypes
import ctypes.wintypes as wt
import struct
import threading
import time

ole32 = ctypes.OleDLL("ole32")
user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

CLSID = (0x49356C7A, 0x23F9, 0x4E77, (0xB2, 0x7C, 0x54, 0x9D, 0x78, 0x30, 0xAA, 0x46))
IID_ISHELLEXTINIT = (0x000214E8, 0x0000, 0x0000, (0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46))
IID_ICONTEXTMENU = (0x000214E4, 0x0000, 0x0000, (0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46))


def guid_obj(g):
    d1, d2, d3, d4 = g
    raw = struct.pack("<IHH", d1, d2, d3) + bytes(d4)
    obj = GUID()
    ctypes.memmove(ctypes.byref(obj), raw, 16)
    return obj


class GUID(ctypes.Structure):
    _fields_ = [("d1", ctypes.c_ulong), ("d2", ctypes.c_ushort), ("d3", ctypes.c_ushort), ("d4", ctypes.c_ubyte * 8)]


def vcall(this, index, restype, arg_types, *args):
    vtbl_ptr = ctypes.c_void_p.from_address(this).value
    vtbl = ctypes.cast(vtbl_ptr, ctypes.POINTER(ctypes.c_void_p))
    proto = ctypes.WINFUNCTYPE(restype, ctypes.c_void_p, *arg_types)
    fn = proto(vtbl[index])
    return fn(this, *args)


class FORMATETC(ctypes.Structure):
    _fields_ = [
        ("cfFormat", ctypes.c_ushort),
        ("ptd", ctypes.c_void_p),
        ("dwAspect", ctypes.c_ulong),
        ("lindex", ctypes.c_long),
        ("tymed", ctypes.c_ulong),
    ]


class MENUITEMINFOW(ctypes.Structure):
    _fields_ = [
        ("cbSize", wt.UINT),
        ("fMask", wt.UINT),
        ("fType", wt.UINT),
        ("fState", wt.UINT),
        ("wID", wt.UINT),
        ("hSubMenu", wt.HMENU),
        ("hbmpChecked", wt.HBITMAP),
        ("hbmpUnchecked", wt.HBITMAP),
        ("dwItemData", ctypes.c_size_t),
        ("dwTypeData", wt.LPWSTR),
        ("cch", wt.UINT),
        ("hbmpItem", wt.HBITMAP),
    ]


def make_hdrop(paths):
    payload = "\0".join(paths) + "\0\0"
    raw = struct.pack("<Iiiii", 20, 0, 0, 0, 1) + payload.encode("utf-16-le")
    hglobal = kernel32.GlobalAlloc(0x0040, len(raw))  # GMEM_MOVEABLE
    ptr = kernel32.GlobalLock(ctypes.c_void_p(hglobal))
    ctypes.memmove(ptr, raw, len(raw))
    kernel32.GlobalUnlock(ctypes.c_void_p(hglobal))
    return hglobal


kernel32.GlobalAlloc.restype = wt.HGLOBAL
kernel32.GlobalLock.argtypes = [wt.HGLOBAL]
kernel32.GlobalLock.restype = wt.LPVOID
kernel32.GlobalSize.argtypes = [wt.HGLOBAL]
kernel32.GlobalSize.restype = ctypes.c_size_t
kernel32.GlobalUnlock.argtypes = [wt.HGLOBAL]


def make_fake_dataobject(paths):
    hglobal = make_hdrop(paths)
    VTableType = ctypes.c_void_p * 12

    def QueryInterface(this, riid, ppv):
        # 只做简单回指，供 GetData 内部引用计数测试使用
        ctypes.memmove(ppv, ctypes.byref(ctypes.c_void_p(this)), ctypes.sizeof(ctypes.c_void_p))
        return 0

    c_qi = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p)(QueryInterface)
    c_ar = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(lambda t: 1)
    c_rel = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(lambda t: 1)

    def GetDataImpl(this, pfmt, pmed):
        fmt = ctypes.cast(pfmt, ctypes.POINTER(FORMATETC)).contents
        if fmt.cfFormat != 15:  # CF_HDROP
            return 0x80040064  # DV_E_FORMATETC
        src_ptr = kernel32.GlobalLock(hglobal)
        sz = kernel32.GlobalSize(hglobal)
        new_h = kernel32.GlobalAlloc(0x0040, sz)
        dst_ptr = kernel32.GlobalLock(new_h)
        ctypes.memmove(dst_ptr, src_ptr, sz)
        kernel32.GlobalUnlock(new_h)
        kernel32.GlobalUnlock(hglobal)
        ctypes.memset(pmed, 0, 24)
        ctypes.c_ulong.from_address(pmed).value = 1  # TYMED_HGLOBAL
        ctypes.c_void_p.from_address(pmed + 8).value = new_h
        return 0

    c_getdata = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p)(GetDataImpl)
    notimpl_fn = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p)(lambda a, b, c: 0x80004001)

    vtable = VTableType()
    vtable[0] = ctypes.cast(c_qi, ctypes.c_void_p).value
    vtable[1] = ctypes.cast(c_ar, ctypes.c_void_p).value
    vtable[2] = ctypes.cast(c_rel, ctypes.c_void_p).value
    vtable[3] = ctypes.cast(c_getdata, ctypes.c_void_p).value
    for i in range(4, 12):
        vtable[i] = ctypes.cast(notimpl_fn, ctypes.c_void_p).value

    obj_buf = ctypes.c_void_p(ctypes.addressof(vtable))
    keepalive = (vtable, c_qi, c_ar, c_rel, c_getdata, notimpl_fn, obj_buf, hglobal)
    return obj_buf, keepalive


def append_item(hmenu, text, cmd_id):
    assert user32.AppendMenuW(ctypes.c_void_p(hmenu), 0, cmd_id, ctypes.c_wchar_p(text))


def get_item_info(hmenu, pos):
    mii = MENUITEMINFOW()
    mii.cbSize = ctypes.sizeof(MENUITEMINFOW)
    mii.fMask = 0x2 | 0x40 | 0x4  # MIIM_ID | MIIM_STRING | MIIM_SUBMENU
    if not user32.GetMenuItemInfoW(ctypes.c_void_p(hmenu), pos, True, ctypes.byref(mii)):
        return None
    length = mii.cch
    buf = ctypes.create_unicode_buffer(length + 1)
    mii.cch = length + 1
    mii.dwTypeData = ctypes.cast(buf, wt.LPWSTR)
    user32.GetMenuItemInfoW(ctypes.c_void_p(hmenu), pos, True, ctypes.byref(mii))
    sub_val = int(mii.hSubMenu) if mii.hSubMenu else 0
    return (mii.wID, buf.value, sub_val)


def dump_menu(hmenu, depth=0):
    n = user32.GetMenuItemCount(ctypes.c_void_p(hmenu))
    rows = []
    for i in range(n):
        info = get_item_info(hmenu, i)
        if not info:
            continue
        cid, title, sub = info
        rows.append((depth, cid, title))
        if sub:
            rows.extend(dump_menu(sub, depth + 1))
    return rows


def run_once():
    ole32.CoInitialize(None)
    clsid_g = guid_obj(CLSID)
    iid_extinit = guid_obj(IID_ISHELLEXTINIT)
    obj = ctypes.c_void_p()
    hr = ole32.CoCreateInstance(ctypes.byref(clsid_g), None, 1, ctypes.byref(iid_extinit), ctypes.byref(obj))
    assert hr == 0, f"CoCreateInstance(IShellExtInit) failed: 0x{hr & 0xFFFFFFFF:08X}"
    print(f"[1] CoCreateInstance 成功，对象地址 0x{obj.value:X}")

    iid_icm = guid_obj(IID_ICONTEXTMENU)
    icm = ctypes.c_void_p()
    hr = vcall(obj.value, 0, ctypes.c_long, [ctypes.c_void_p, ctypes.c_void_p], ctypes.byref(iid_icm), ctypes.byref(icm))
    assert ctypes.c_long(hr).value == 0, "QueryInterface(IContextMenu) 失败"
    print("[2] QueryInterface(IContextMenu) 成功")

    pdo, keepalive = make_fake_dataobject(["D:\\test_a.zip", "D:\\test_b.zip"])
    hr = vcall(
        obj.value, 3, ctypes.c_long,
        [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p],
        ctypes.c_void_p(0), ctypes.cast(ctypes.byref(pdo), ctypes.c_void_p), ctypes.c_void_p(0),
    )
    assert ctypes.c_long(hr).value == 0, "Initialize 失败"
    print("[3] IShellExtInit.Initialize 成功")

    hmenu = user32.CreatePopupMenu()
    assert hmenu
    append_item(hmenu, "打开(&O)", 100)
    user32.AppendMenuW(ctypes.c_void_p(hmenu), 0x800, 0, None)  # 分隔线
    append_item(hmenu, "7-Zip", 200)
    append_item(hmenu, "上传到百度网盘", 300)
    user32.AppendMenuW(ctypes.c_void_p(hmenu), 0x800, 0, None)
    append_item(hmenu, "属性(&R)", 400)
    orig_count = user32.GetMenuItemCount(ctypes.c_void_p(hmenu))

    icm_hr = vcall(
        icm.value, 3, ctypes.c_long,
        [ctypes.c_void_p, ctypes.c_uint, ctypes.c_uint, ctypes.c_uint, ctypes.c_uint],
        ctypes.c_void_p(hmenu), 0, 1000, 60000, 0,
    )
    icm_hr = ctypes.c_long(icm_hr).value
    now_count = user32.GetMenuItemCount(ctypes.c_void_p(hmenu))
    print(f"[4] QueryContextMenu 返回预留命令偏移 {icm_hr}，项数 {orig_count} -> {now_count}")
    # v0.2：QueryContextMenu 直接插入带图标分组项（wID=0 不占命令）并返回懒加载命令区间偏移（>=0）
    assert icm_hr >= 0 and now_count >= orig_count

    hwnd = user32.CreateWindowExW(0, "Static", "mg_smoke", 0, 100, 100, 10, 10, None, None, None, None)
    assert hwnd

    def dismiss_later():
        time.sleep(1.5)
        found = []

        @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_long)
        def enum_proc(h, lp):
            buf = ctypes.create_unicode_buffer(256)
            user32.GetClassNameW(h, buf, 256)
            if buf.value == "#32768" and user32.IsWindowVisible(h):
                found.append(h)
            return True

        user32.EnumWindows(enum_proc, 0)
        for mh in found:
            user32.PostMessageW(mh, 0x0100, 0x1B, 0x00010001)  # WM_KEYDOWN Esc
            user32.PostMessageW(mh, 0x0101, 0x1B, 0xC0010001)  # WM_KEYUP Esc

    threading.Thread(target=dismiss_later, daemon=True).start()
    cmd = user32.TrackPopupMenuEx(ctypes.c_void_p(hmenu), 0x0100, 200, 200, hwnd, None)  # TPM_RETURNCMD
    print(f"[5] TrackPopupMenuEx 返回 cmd = {cmd}（0 表示 Esc 正常关闭菜单）")

    rows = dump_menu(hmenu)
    print("---- 菜单弹出后的实际结构 ----")
    for depth, cid, title in rows:
        print("  " * depth + f"- [{cid}] {title}")

    all_ids = [cid for (_, cid, _) in rows]
    for expected_id in [100, 200, 300, 400]:
        assert expected_id in all_ids, f"原始命令 ID {expected_id} 丢失！"
    top_titles = [title for (d, cid, title) in rows if d == 0]
    assert "压缩与解压" in top_titles, f"顶层未出现分组 压缩与解压：{top_titles}"
    print(f"[6] 顶层分组检查通过（本机分组：{[t for t in ('压缩与解压', '网盘与分享') if t in top_titles]}）")

    user32.DestroyMenu(ctypes.c_void_p(hmenu))
    user32.DestroyWindow(ctypes.c_void_p(hwnd))
    vcall(obj.value, 2, ctypes.c_ulong, [])
    vcall(icm.value, 2, ctypes.c_ulong, [])
    print("SMOKE TEST PASSED")


if __name__ == "__main__":
    run_once()
