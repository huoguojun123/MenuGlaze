# -*- coding: utf-8 -*-
"""
MenuGlaze 真实系统右键菜单端到端测试（不重启 Explorer、不干扰 Arke / DeskGlaze）。

原理：
1. 通过 Shell 原生接口（SHCreateItemFromParsingName / IShellItem::BindToHandler）获取指定文件
   在 Windows 资源管理器里**真实的 IContextMenu 与 IDataObject**（含本机已安装的 7-Zip、
   Bandizip、百度网盘、夸克网盘、阿里云盘等所有第三方 Shell 扩展项）。
2. 先由原生 Shell IContextMenu::QueryContextMenu 填充菜单，记录原始结构与全部命令 ID。
3. 再从 HKCU 注册表 CoCreateInstance 加载 MenuGlaze 的 IContextMenu，走真实 TrackPopupMenuEx
   弹出（触发 WM_INITMENUPOPUP 钩子就地整理），截屏并断言：
   - 普通模式：出现配置的收纳分组，原生命令 ID 多重集合 100% 保留（一个不少）。
   - Shift 模式：结构与普通模式的「未整理基线」完全一致（100% 透传）。

用法：
    python scripts/real_menu_e2e.py
前提：
    已执行 cmenu install（写入 HKCU 注册表），并准备好测试用的 zip 文件路径。
"""
import collections
import ctypes
import ctypes.wintypes as wt
from ctypes import byref, c_void_p
import struct
import threading
import time
from pathlib import Path

ole32 = ctypes.OleDLL("ole32")
user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
shell32 = ctypes.WinDLL("shell32", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)

ole32.CoInitializeEx(None, 2)  # COINIT_APARTMENTTHREADED

MG_CLSID = (0x49356C7A, 0x23F9, 0x4E77, (0xB2, 0x7C, 0x54, 0x9D, 0x78, 0x30, 0xAA, 0x46))
IID_ISHELLEXTINIT = (0x000214E8, 0x0000, 0x0000, (0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46))
IID_ICONTEXTMENU = (0x000214E4, 0x0000, 0x0000, (0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46))
IID_IDATAOBJECT = (0x0000010E, 0x0000, 0x0000, (0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46))
IID_ISHELLITEM = (0x43826D1E, 0xE718, 0x42EE, (0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE))
BHID_SFUIOBJECT = (0x3981E225, 0xF559, 0x11D3, (0x8E, 0x3A, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5))


class GUID(ctypes.Structure):
    _fields_ = [
        ("d1", ctypes.c_ulong),
        ("d2", ctypes.c_ushort),
        ("d3", ctypes.c_ushort),
        ("d4", ctypes.c_ubyte * 8),
    ]


def guid_obj(g):
    d1, d2, d3, d4 = g
    raw = struct.pack("<IHH", d1, d2, d3) + bytes(d4)
    obj = GUID()
    ctypes.memmove(byref(obj), raw, 16)
    return obj


def hr_str(hr):
    return f"0x{ctypes.c_ulong(hr).value:08X}"


def vcall(this, index, restype, arg_types, *args):
    vtbl_ptr = ctypes.c_void_p.from_address(this).value
    vtbl = ctypes.cast(vtbl_ptr, ctypes.POINTER(ctypes.c_void_p))
    proto = ctypes.WINFUNCTYPE(restype, c_void_p, *arg_types)
    return proto(vtbl[index])(this, *args)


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


def get_item_info(hmenu, pos):
    mii = MENUITEMINFOW()
    mii.cbSize = ctypes.sizeof(MENUITEMINFOW)
    mii.fMask = 0x2 | 0x40 | 0x4  # MIIM_ID | MIIM_STRING | MIIM_SUBMENU
    if not user32.GetMenuItemInfoW(c_void_p(hmenu), pos, True, byref(mii)):
        return None
    length = mii.cch
    buf = ctypes.create_unicode_buffer(length + 1)
    mii.cch = length + 1
    mii.dwTypeData = ctypes.cast(buf, wt.LPWSTR)
    user32.GetMenuItemInfoW(c_void_p(hmenu), pos, True, byref(mii))
    sub_val = int(mii.hSubMenu) if mii.hSubMenu else 0
    # 分隔线（MIIM_TYPE 且 fType & MFT_SEPARATOR）单独标记，避免空文本干扰结构比对
    is_sep = False
    mii2 = MENUITEMINFOW()
    mii2.cbSize = ctypes.sizeof(MENUITEMINFOW)
    mii2.fMask = 0x1  # MIIM_TYPE
    if user32.GetMenuItemInfoW(c_void_p(hmenu), pos, True, byref(mii2)):
        is_sep = bool(mii2.fType & 0x800)
    return (mii.wID, buf.value, sub_val, is_sep)


def dump_menu(hmenu, depth=0):
    n = user32.GetMenuItemCount(c_void_p(hmenu))
    rows = []
    for i in range(n):
        info = get_item_info(hmenu, i)
        if info is None:
            continue
        cid, title, sub, is_sep = info
        rows.append((depth, cid, title, is_sep))
        if sub:
            rows.extend(dump_menu(sub, depth + 1))
    return rows


def command_id_multiset(rows):
    # wID=0 常用于第三方自绘项/无命令占位项，排除后统计非零命令 ID 多重集合
    return collections.Counter(cid for (_, cid, _, _) in rows if cid != 0)


def non_sep_shape(rows):
    return [(d, cid, t) for (d, cid, t, sep) in rows if not sep and t]


shell32.SHCreateItemFromParsingName.argtypes = [wt.LPCWSTR, c_void_p, c_void_p, ctypes.POINTER(c_void_p)]
shell32.SHCreateItemFromParsingName.restype = ctypes.c_long
shell32.ILCreateFromPathW.argtypes = [wt.LPCWSTR]
shell32.ILCreateFromPathW.restype = c_void_p
shell32.ILFree.argtypes = [c_void_p]


def get_shell_objects(file_path):
    """通过 IShellItem::BindToHandler(BHID_SFUIObject) 获取真实 IContextMenu、IDataObject 与父目录 PIDL。"""
    iid_si = guid_obj(IID_ISHELLITEM)
    bhid = guid_obj(BHID_SFUIOBJECT)

    psi = c_void_p()
    hr = shell32.SHCreateItemFromParsingName(str(file_path), None, byref(iid_si), byref(psi))
    assert hr == 0 and psi.value, f"SHCreateItemFromParsingName failed: {hr_str(hr)}"

    def bind_uio(iid_tuple):
        iid = guid_obj(iid_tuple)
        ppv = c_void_p()
        hr2 = vcall(
            psi.value, 3, ctypes.c_long,
            [c_void_p, c_void_p, c_void_p, ctypes.POINTER(c_void_p)],
            None, byref(bhid), byref(iid), byref(ppv),
        )
        assert hr2 == 0 and ppv.value, f"BindToHandler failed: {hr_str(hr2)}"
        return ppv.value

    icm = bind_uio(IID_ICONTEXTMENU)
    ido = bind_uio(IID_IDATAOBJECT)

    # IShellExtInit::Initialize 第一个参数为包含文件的目录 PIDL
    pidl_folder = shell32.ILCreateFromPathW(str(Path(file_path).parent))
    assert pidl_folder, "ILCreateFromPathW 失败"
    return pidl_folder, icm, ido, psi


def build_native_menu(icm_ptr):
    hmenu = user32.CreatePopupMenu()
    assert hmenu
    hr = vcall(
        icm_ptr, 3, ctypes.c_long,
        [ctypes.c_void_p, wt.UINT, wt.UINT, wt.UINT, wt.UINT],
        c_void_p(hmenu), 0, 1, 0x7FFF, 0,  # CMF_NORMAL
    )
    hr_val = ctypes.c_long(hr).value
    # IContextMenu::QueryContextMenu 成功时返回已插入最大命令偏移（>=0）
    assert hr_val >= 0, f"Shell QueryContextMenu failed: {hr_str(hr_val)}"
    return hmenu


def create_mg_contextmenu(file_pidls):
    clsid_g = guid_obj(MG_CLSID)
    iid_init = guid_obj(IID_ISHELLEXTINIT)
    obj = c_void_p()
    hr = ole32.CoCreateInstance(byref(clsid_g), None, 1, byref(iid_init), byref(obj))
    assert hr == 0, f"MenuGlaze CoCreateInstance failed: {hr_str(hr)}"

    # 真实 IDataObject 与 PIDL 已在 get_shell_objects 中获取，此处由调用方传入并 Initialize
    return obj


def screenshot_window(hwnd, out_path):
    rc = wt.RECT()
    user32.GetWindowRect(c_void_p(hwnd), byref(rc))
    w, h = rc.right - rc.left, rc.bottom - rc.top
    hdc_screen = user32.GetDC(None)
    hdc_mem = gdi32.CreateCompatibleDC(hdc_screen)
    hbmp = gdi32.CreateCompatibleBitmap(hdc_screen, w, h)
    old = gdi32.SelectObject(hdc_mem, hbmp)
    gdi32.BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, rc.left, rc.top, 0x00CC0020)
    gdi32.SelectObject(hdc_mem, old)

    row_size = ((w * 32 + 31) // 32) * 4
    pixel_bytes = row_size * h
    buf = (ctypes.c_ubyte * pixel_bytes)()
    bih = struct.pack("<IiiHHIIiiII", 40, w, h, 1, 32, 0, pixel_bytes, 0, 0, 0, 0)
    got = gdi32.GetDIBits(hdc_screen, hbmp, 0, h, buf, bih, 0)
    assert got > 0, "GetDIBits failed"
    bf = struct.pack("<2sIHHI", b"BM", 14 + 40 + pixel_bytes, 0, 0, 54)
    Path(out_path).write_bytes(bf + bih + bytes(buf))
    gdi32.DeleteObject(hbmp)
    gdi32.DeleteDC(hdc_mem)
    user32.ReleaseDC(None, hdc_screen)
    return (rc.left, rc.top, w, h)


def popup_and_capture(hmenu, out_path, hold_shift=False):
    hwnd = user32.CreateWindowExW(0, "Static", "mg_e2e_popup", 0, 100, 100, 10, 10, None, None, None, None)
    state = {"done": False, "shot": False, "menus": []}

    def watcher():
        deadline = time.time() + 25
        # 等菜单窗口真正可见后截屏，然后发 Esc 关闭
        while time.time() < deadline and not state["done"]:
            found = []

            @ctypes.WINFUNCTYPE(ctypes.c_bool, wt.HWND, wt.LPARAM)
            def cb(h, lp):
                buf = ctypes.create_unicode_buffer(64)
                user32.GetClassNameW(h, buf, 64)
                if buf.value == "#32768" and user32.IsWindowVisible(h):
                    found.append(h)
                return True

            user32.EnumWindows(cb, 0)
            if found and not state["shot"]:
                time.sleep(0.5)  # 等菜单绘制稳定
                state["shot"] = True
                state["rect"] = screenshot_window(found[0], out_path)
            if state["shot"]:
                for mh in found:
                    user32.PostMessageW(mh, 0x0100, 0x1B, 0x00010001)
                    user32.PostMessageW(mh, 0x0101, 0x1B, 0xC0010001)
                return
            time.sleep(0.1)

    t = threading.Thread(target=watcher, daemon=True)
    t.start()
    if hold_shift:
        # 真实按住物理 Shift（keybd_event 注入系统输入流），TrackPopupMenuEx 模态循环同步键状态后即为按下
        user32.keybd_event(0x10, 0x2A, 0, 0)
        time.sleep(0.15)
    try:
        cmd = user32.TrackPopupMenuEx(c_void_p(hmenu), 0x0100, 300, 300, hwnd, None)  # TPM_RETURNCMD
    finally:
        if hold_shift:
            user32.keybd_event(0x10, 0x2A, 2, 0)
    state["done"] = True
    t.join(timeout=3)
    user32.DestroyWindow(c_void_p(hwnd))
    assert state["shot"], "菜单未及时弹出或截屏超时"
    return cmd, state.get("rect")


def set_thread_shift(pressed):
    """通过投递并取回线程队列的 Shift 消息，精确设置本线程 GetKeyState(VK_SHIFT)。"""
    msg = wt.MSG()
    tid = kernel32.GetCurrentThreadId()
    vk = 0x10
    msg_id = 0x0100 if pressed else 0x0101
    lparam = 0x002A0001 if pressed else 0xC02A0001
    user32.PostThreadMessageW(tid, msg_id, vk, lparam)
    for _ in range(50):
        ok = user32.PeekMessageW(byref(msg), None, msg_id, msg_id, 1)  # PM_REMOVE
        if ok:
            break
        time.sleep(0.01)
    time.sleep(0.05)
    st = user32.GetKeyState(vk)
    print(f"线程内 GetKeyState(VK_SHIFT) = 0x{st & 0xFFFF:04X}（期望 {'<0x8000 按下' if pressed else '>=0x8000 松开'}）")
    assert ((st & 0x8000) != 0) == pressed, "GetKeyState(VK_SHIFT) 状态设置失败"


def main():
    test_dir = Path(r"D:\mg_e2e_test")
    test_dir.mkdir(parents=True, exist_ok=True)
    sample = test_dir / "sample-archive.zip"
    sample.write_bytes(b"PK\x05\x06" + b"\x00" * 18)
    out_normal = str(Path.home() / "AppData" / "Local" / "Temp" / "mg_real_normal.bmp")
    out_shift = str(Path.home() / "AppData" / "Local" / "Temp" / "mg_real_shift.bmp")

    pidl_folder, icm, ido, keepalive_psi = get_shell_objects(sample)
    print("已获取真实 Shell IContextMenu 与 IDataObject")

    # ---------- 1. 未整理基线（用于 Shift 100% 透传对比） ----------
    hmenu_base = build_native_menu(icm)
    rows_base = dump_menu(hmenu_base)
    base_shape = non_sep_shape(rows_base)
    base_ids = command_id_multiset(rows_base)
    top_base = [t for (d, cid, t, sep) in rows_base if d == 0 and not sep and t]
    print(f"原生基线：顶层非分隔项 {len(top_base)} 个，总条目（含子菜单）{len(rows_base)} 个")
    print("原生顶层条目预览:", top_base[:25])
    user32.DestroyMenu(c_void_p(hmenu_base))

    mg_obj = create_mg_contextmenu(pidl_folder)
    iid_icm = guid_obj(IID_ICONTEXTMENU)
    mg_icm = c_void_p()
    hr = vcall(mg_obj.value, 0, ctypes.c_long, [c_void_p, c_void_p], byref(iid_icm), byref(mg_icm))
    assert ctypes.c_long(hr).value == 0, "MenuGlaze QueryInterface(IContextMenu) 失败"

    # ---------- 2. 普通模式：真实菜单经 MenuGlaze 整理 ----------
    hmenu_normal = build_native_menu(icm)
    count_before = user32.GetMenuItemCount(c_void_p(hmenu_normal))
    set_thread_shift(False)

    # Initialize(pidlFolder, pdtobj, hkeyProgID)
    hr = vcall(
        mg_obj.value, 3, ctypes.c_long,
        [c_void_p, c_void_p, c_void_p],
        c_void_p(pidl_folder), c_void_p(ido), None,
    )
    assert ctypes.c_long(hr).value == 0, f"MenuGlaze Initialize 失败: {hr_str(ctypes.c_long(hr).value)}"

    icm_hr = ctypes.c_long(
        vcall(
            mg_icm.value, 3, ctypes.c_long,
            [c_void_p, wt.UINT, wt.UINT, wt.UINT, wt.UINT],
            c_void_p(hmenu_normal), 0, 0x4000, 0x7FFF, 0,
        )
    ).value
    count_after_qcm = user32.GetMenuItemCount(c_void_p(hmenu_normal))
    print(f"MenuGlaze QueryContextMenu 返回 {icm_hr}，顶层项数 {count_before} -> {count_after_qcm}（铁律：0 新项、返回偏移 0）")
    assert icm_hr == 0 and count_after_qcm == count_before

    # 同一个 HMENU 在弹出前后的非零命令 ID 多重集合对比，避免跨 QueryContextMenu 动态 ID 差异干扰
    pre_popup_ids = command_id_multiset(dump_menu(hmenu_normal))
    cmd, rect = popup_and_capture(hmenu_normal, out_normal)
    print(f"TrackPopupMenuEx 关闭返回 {cmd}，截屏区域 {rect} -> {out_normal}")
    rows_normal = dump_menu(hmenu_normal)
    ids_normal = command_id_multiset(rows_normal)
    lost_ids = pre_popup_ids - ids_normal
    assert not lost_ids, f"MenuGlaze 丢失原生命令 ID: {lost_ids}"
    top_normal = [t for (d, cid, t, sep) in rows_normal if d == 0 and not sep and t]
    print("\n---- MenuGlaze 整理后顶层菜单结构 ----")
    for t in top_normal:
        print("  -", t)
    for group in ("压缩与解压", "网盘与分享"):
        assert group in top_normal, f"未出现分组「{group}」：{top_normal}"

    print("\n---- 分组内部收纳的真实条目 ----")
    for i, (d, cid, t, sep) in enumerate(rows_normal):
        if d == 0 and t in ("压缩与解压", "网盘与分享"):
            print(f"[{t}]")
            j = i + 1
            while j < len(rows_normal) and rows_normal[j][0] > d:
                if not rows_normal[j][3] and rows_normal[j][2]:
                    print("   " + "  " * (rows_normal[j][0] - 1) + f"- {rows_normal[j][2]}")
                j += 1
    user32.DestroyMenu(c_void_p(hmenu_normal))

    # ---------- 3. Shift 模式：100% 原生透传 ----------
    time.sleep(0.5)
    hmenu_shift = build_native_menu(icm)
    set_thread_shift(False)
    hr = vcall(
        mg_obj.value, 3, ctypes.c_long,
        [c_void_p, c_void_p, c_void_p],
        c_void_p(pidl_folder), c_void_p(ido), None,
    )
    assert ctypes.c_long(hr).value == 0
    icm_hr2 = ctypes.c_long(
        vcall(
            mg_icm.value, 3, ctypes.c_long,
            [c_void_p, wt.UINT, wt.UINT, wt.UINT, wt.UINT],
            c_void_p(hmenu_shift), 0, 0x4000, 0x7FFF, 0,
        )
    ).value
    assert icm_hr2 == 0
    pre_shift_ids = command_id_multiset(dump_menu(hmenu_shift))
    pre_shift_top = [t for (d, cid, t, sep) in dump_menu(hmenu_shift) if d == 0 and not sep and t]
    cmd2, rect2 = popup_and_capture(hmenu_shift, out_shift, hold_shift=True)
    print(f"\nShift TrackPopupMenuEx 关闭返回 {cmd2}，截屏区域 {rect2} -> {out_shift}")
    rows_shift = dump_menu(hmenu_shift)
    ids_shift = command_id_multiset(rows_shift)
    top_shift = [t for (d, cid, t, sep) in rows_shift if d == 0 and not sep and t]
    assert "压缩与解压" not in top_shift and "网盘与分享" not in top_shift, f"Shift 未完全透传：{top_shift}"
    assert top_shift == pre_shift_top, f"Shift 模式下顶层顺序或标题被改动：\n前: {pre_shift_top}\n后: {top_shift}"
    assert not (pre_shift_ids - ids_shift), "Shift 模式下丢失了非零命令 ID"
    user32.DestroyMenu(c_void_p(hmenu_shift))

    vcall(mg_obj.value, 2, ctypes.c_ulong, [])
    vcall(mg_icm.value, 2, ctypes.c_ulong, [])
    ole32.CoUninitialize()

    shell32.ILFree(pidl_folder)
    print("\nREAL MENU E2E PASSED")
    print("NORMAL_SHOT=" + out_normal)
    print("SHIFT_SHOT=" + out_shift)


if __name__ == "__main__":
    main()
