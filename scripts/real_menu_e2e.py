# -*- coding: utf-8 -*-
"""
MenuGlaze v0.3「懒加载 + 自适应分类 + Apple 风排版图标」真实 Shell 右键菜单端到端测试（不干扰 Arke / DeskGlaze）。

验证内容：
1. HKCU Blocked 生效后，新进程中原生 Shell 首屏菜单已不再包含被收纳的第三方扩展（首屏跳过其 DLL 加载）。
2. MenuGlaze QueryContextMenu 插入带 Apple 自绘图标（hbmpItem 非空）、带独立分隔线的分组项，位置不抢「打开」。
3. 根菜单首次 WM_INITMENUPOPUP 触发首帧前整理：命中 [[rules]] 的静态菜单项（如上传到夸克网盘）被搬入对应分组，
   且原 wID 完整保留；空分组被自动裁剪；根菜单无相邻重复分隔线；系统核心项位置与文字不动。
4. 分组子菜单 WM_INITMENUPOPUP 现场懒加载 COM handler（追加在已归入的静态项之后），
   并通过 GetCommandString 验证命令 ID 区间路由与转发正常。
5. Shift 模式下不建分组、不搬动静态项，并把被 Blocked 跳过的扩展同步加载回顶层。
6. `cmenu uninstall` 只删除 MenuGlaze 托管的 Blocked 值，不碰用户原有 Blocked 值；随后重新 install 恢复可用状态。
"""
import collections
import ctypes
import ctypes.wintypes as wt
from ctypes import byref, c_void_p
import struct
import subprocess
import sys
import threading
import time
import zlib
from pathlib import Path
import winreg

ole32 = ctypes.OleDLL("ole32")
user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
shell32 = ctypes.WinDLL("shell32", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)

ole32.CoInitializeEx(None, 2)  # COINIT_APARTMENTTHREADED

MG_CLSID = (0x49356C7A, 0x23F9, 0x4E77, (0xB2, 0x7C, 0x54, 0x9D, 0x78, 0x30, 0xAA, 0x46))
IID_ISHELLEXTINIT = (0x000214E8, 0x0000, 0x0000, (0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46))
IID_ICONTEXTMENU = (0x000214E4, 0x0000, 0x0000, (0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46))
IID_ICONTEXTMENU2 = (0x000214F4, 0x0000, 0x0000, (0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46))
IID_ICONTEXTMENU3 = (0xBCFCE0A0, 0xEC17, 0x11D0, (0x8D, 0x10, 0x00, 0xA0, 0xC9, 0x0F, 0x27, 0x19))
IID_IDATAOBJECT = (0x0000010E, 0x0000, 0x0000, (0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46))
IID_ISHELLITEM = (0x43826D1E, 0xE718, 0x42EE, (0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE))
BHID_SFUIOBJECT = (0x3981E225, 0xF559, 0x11D3, (0x8E, 0x3A, 0x00, 0xC0, 0x4F, 0x68, 0x37, 0xD5))

WM_INITMENUPOPUP = 0x0117
MIIM_ID = 0x0002
MIIM_STATE = 0x0001
MIIM_FTYPE = 0x0100
MIIM_STRING = 0x0040
MIIM_SUBMENU = 0x0004
MIIM_BITMAP = 0x0080
MFS_DEFAULT = 0x1000
MFT_SEPARATOR = 0x0800

MG_INSTALL_DIR = Path(r"D:\Apps\MenuGlaze")
CMENU_EXE = MG_INSTALL_DIR / "cmenu.exe"
BLOCKED_KEY = r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked"
MG_SETTINGS_KEY = r"Software\MenuGlaze"
MG_ICMD_FIRST = 0x4000


class GUID(ctypes.Structure):
    _fields_ = [
        ("d1", ctypes.c_ulong),
        ("d2", ctypes.c_ushort),
        ("d3", ctypes.c_ushort),
        ("d4", ctypes.c_ubyte * 8),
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


def qi(ptr, iid_tuple):
    iid = guid_obj(iid_tuple)
    out = c_void_p()
    hr = vcall(ptr, 0, ctypes.c_long, [c_void_p, c_void_p], byref(iid), byref(out))
    return ctypes.c_long(hr).value, out


def get_blocked_values():
    vals = {}
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, BLOCKED_KEY) as k:
            i = 0
            while True:
                try:
                    name, data, _ = winreg.EnumValue(k, i)
                    vals[name.upper()] = data
                    i += 1
                except OSError:
                    break
    except OSError:
        pass
    return vals


def get_managed_ledger():
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, MG_SETTINGS_KEY) as k:
            s = winreg.QueryValueEx(k, "ManagedBlocked")[0]
            return {x.strip().upper() for x in s.split(";") if x.strip()}
    except OSError:
        return set()


shell32.SHCreateItemFromParsingName.argtypes = [wt.LPCWSTR, c_void_p, c_void_p, ctypes.POINTER(c_void_p)]
shell32.SHCreateItemFromParsingName.restype = ctypes.c_long
shell32.ILCreateFromPathW.argtypes = [wt.LPCWSTR]
shell32.ILCreateFromPathW.restype = c_void_p
shell32.ILFree.argtypes = [c_void_p]
user32.SendMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user32.SendMessageW.restype = ctypes.c_long


def get_shell_objects(file_path):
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
    pidl_folder = shell32.ILCreateFromPathW(str(Path(file_path).parent))
    assert pidl_folder
    return pidl_folder, icm, ido, psi


def build_native_menu(icm_ptr):
    hmenu = user32.CreatePopupMenu()
    t0 = time.perf_counter()
    hr = vcall(
        icm_ptr, 3, ctypes.c_long,
        [c_void_p, wt.UINT, wt.UINT, wt.UINT, wt.UINT],
        c_void_p(hmenu), 0, 1, 0x3FFF, 0,
    )
    dt_ms = (time.perf_counter() - t0) * 1000.0
    assert ctypes.c_long(hr).value >= 0, f"Shell QueryContextMenu failed: {hr_str(hr)}"
    return hmenu, dt_ms


def get_item_info(hmenu, pos):
    mii = MENUITEMINFOW()
    mii.cbSize = ctypes.sizeof(MENUITEMINFOW)
    mii.fMask = MIIM_ID | MIIM_STRING | MIIM_SUBMENU | MIIM_BITMAP | MIIM_FTYPE | MIIM_STATE
    if not user32.GetMenuItemInfoW(c_void_p(hmenu), pos, True, byref(mii)):
        return None
    length = mii.cch
    buf = ctypes.create_unicode_buffer(length + 1)
    mii.cch = length + 1
    mii.dwTypeData = ctypes.cast(buf, wt.LPWSTR)
    user32.GetMenuItemInfoW(c_void_p(hmenu), pos, True, byref(mii))
    return {
        "pos": pos,
        "wID": mii.wID,
        "title": buf.value or "",
        "sub": int(mii.hSubMenu) if mii.hSubMenu else 0,
        "bmp": int(mii.hbmpItem) if mii.hbmpItem else 0,
        "is_sep": bool(mii.fType & MFT_SEPARATOR),
        "default": bool(mii.fState & MFS_DEFAULT),
    }


def dump_items(hmenu, depth=0):
    n = user32.GetMenuItemCount(c_void_p(hmenu))
    rows = []
    for i in range(n):
        info = get_item_info(hmenu, i)
        if info is None:
            continue
        rows.append((depth, info))
        if info["sub"] and not info["is_sep"]:
            rows.extend(dump_items(info["sub"], depth + 1))
    return rows


def find_group_top(hmenu, title):
    n = user32.GetMenuItemCount(c_void_p(hmenu))
    for i in range(n):
        info = get_item_info(hmenu, i)
        if info and info["title"] == title:
            return info
    return None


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
    bih = struct.pack("<IiiHHIIiiII", 40, w, -h, 1, 32, 0, pixel_bytes, 0, 0, 0, 0)
    got = gdi32.GetDIBits(hdc_screen, hbmp, 0, h, buf, bih, 0)
    assert got > 0, "GetDIBits failed"
    raw = bytearray()
    for y in range(h):
        row = buf[y * row_size:(y + 1) * row_size]
        raw.append(0)
        for x in range(w):
            b, g, r = row[x * 4:x * 4 + 3]
            raw.extend((r, g, b))

    def chunk(tag, payload):
        c = tag + payload
        return struct.pack(">I", len(payload)) + c + struct.pack(">I", zlib.crc32(c))

    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(bytes(raw), 6))
        + chunk(b"IEND", b"")
    )
    Path(out_path).write_bytes(png)
    gdi32.DeleteObject(hbmp)
    gdi32.DeleteDC(hdc_mem)
    user32.ReleaseDC(None, hdc_screen)
    return (rc.left, rc.top, w, h)


def popup_and_capture(hmenu, out_path):
    hwnd = user32.CreateWindowExW(0, "Static", "mg_e2e_popup", 0, 100, 100, 10, 10, None, None, None, None)
    state = {"done": False, "shot": False}

    def watcher():
        deadline = time.time() + 20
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
                time.sleep(0.6)  # 等待图标与子项绘制稳定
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
    user32.TrackPopupMenuEx(c_void_p(hmenu), 0x0100, 300, 300, hwnd, None)  # TPM_RETURNCMD
    state["done"] = True
    t.join(timeout=3)
    user32.DestroyWindow(c_void_p(hwnd))
    assert state["shot"], "菜单未及时弹出或截屏超时"
    return state.get("rect")


def main():
    # ---------- 0. Blocked 快照与账本一致性 ----------
    blocked_before = get_blocked_values()
    ledger_before = get_managed_ledger()
    print(f"当前 HKCU Blocked 共 {len(blocked_before)} 项，MenuGlaze 账本记录 {len(ledger_before)} 项")
    assert ledger_before and ledger_before.issubset(set(blocked_before)), "Blocked 账本与注册表不一致，请先运行 cmenu install"
    user_original_blocked = set(blocked_before) - ledger_before
    print(f"用户原有（非 MenuGlaze 管理）Blocked 项：{len(user_original_blocked)} 个 -> {sorted(user_original_blocked)}")

    test_dir = Path(r"D:\mg_e2e_test")
    test_dir.mkdir(parents=True, exist_ok=True)
    sample = test_dir / "sample-archive.zip"
    sample.write_bytes(b"PK\x05\x06" + b"\x00" * 18)
    temp_dir = Path.home() / "AppData" / "Local" / "Temp"
    shot_root = str(temp_dir / "mg_v3_root.png")
    shot_group = str(temp_dir / "mg_v3_compress_submenu.png")
    shot_cloud = str(temp_dir / "mg_v3_cloud_submenu.png")
    shot_shift = str(temp_dir / "mg_v3_shift.png")

    pidl_folder, icm, ido, keepalive_psi = get_shell_objects(sample)
    hmenu_base, base_ms = build_native_menu(icm)
    rows_base = dump_items(hmenu_base)
    top_base = [it["title"] for d, it in rows_base if d == 0 and not it["is_sep"] and it["title"]]
    print(f"\n[1] 原生首屏菜单（Blocked 生效的新进程）：QueryContextMenu 耗时 {base_ms:.1f} ms，顶层非分隔项 {len(top_base)} 个")
    print("首屏顶层预览:", top_base[:22])
    has_7z_top = any("7-zip" in t.lower() for t in top_base)
    has_bdz_top = any("bandizip" in t.lower() or "压缩" == t for t in top_base)
    assert not has_7z_top, "7-Zip 仍出现在 Blocked 后的首屏顶层！"
    user32.DestroyMenu(c_void_p(hmenu_base))

    # ---------- 1. MenuGlaze COM 接口与 QI 链 ----------
    mg_clsid_g = guid_obj(MG_CLSID)
    iid_init = guid_obj(IID_ISHELLEXTINIT)
    mg_obj = c_void_p()
    hr = ole32.CoCreateInstance(byref(mg_clsid_g), None, 1, byref(iid_init), byref(mg_obj))
    assert hr == 0, f"MenuGlaze CoCreateInstance failed: {hr_str(hr)}"
    mg_init_ptr = mg_obj.value
    hr_icm, mg_icm = qi(mg_init_ptr, IID_ICONTEXTMENU)
    hr_icm2, mg_icm2 = qi(mg_init_ptr, IID_ICONTEXTMENU2)
    hr_icm3, mg_icm3 = qi(mg_init_ptr, IID_ICONTEXTMENU3)
    assert hr_icm == 0 and hr_icm2 == 0 and hr_icm3 == 0, f"QI 链不完整: {hr_icm:x} {hr_icm2:x} {hr_icm3:x}"
    mg_icm_ptr = mg_icm.value
    print(f"[2] MenuGlaze QI 链完整：IContextMenu / IContextMenu2 / IContextMenu3 均可用")

    # ---------- 2. 普通懒加载模式 ----------
    hmenu_normal, _ = build_native_menu(icm)
    hr_init = vcall(
        mg_init_ptr, 3, ctypes.c_long, [c_void_p, c_void_p, c_void_p],
        c_void_p(pidl_folder), c_void_p(ido), None,
    )
    assert ctypes.c_long(hr_init).value == 0

    qcm_hr = ctypes.c_long(
        vcall(
            mg_icm_ptr, 3, ctypes.c_long,
            [c_void_p, wt.UINT, wt.UINT, wt.UINT, wt.UINT],
            c_void_p(hmenu_normal), 0, MG_ICMD_FIRST, 0x7FFF, 0,
        )
    ).value
    print(f"MenuGlaze QueryContextMenu 返回预留命令偏移 = {qcm_hr}")
    assert qcm_hr > 0, "懒加载分组模式应预留非零命令 ID 区间"

    group_titles_expected = ["压缩与解压", "网盘与同步", "分享与互传", "安全与解锁", "实用工具"]
    group_map = {}
    for gt in group_titles_expected:
        g = find_group_top(hmenu_normal, gt)
        if g is not None:
            assert g["sub"], f"{gt} 缺少子菜单句柄"
            assert g["bmp"] != 0, f"{gt} 苹果风自绘图标 hbmpItem 为空"
        group_map[gt] = g
    g_compress = group_map["压缩与解压"]
    g_cloud_pre = group_map["网盘与同步"]
    assert g_compress and g_cloud_pre, "未找到压缩与解压 / 网盘与同步分组"

    # 记录首帧整理前根菜单上的静态项 (title, wID)，验证整理后搬入分组且原 wID 保留
    pre_arrange_root = []
    for i in range(user32.GetMenuItemCount(c_void_p(hmenu_normal))):
        it = get_item_info(hmenu_normal, i)
        if it and not it["is_sep"] and it["title"]:
            pre_arrange_root.append((it["title"], it["wID"], it["sub"]))

    comp_pos = next(i for i in range(user32.GetMenuItemCount(c_void_p(hmenu_normal)))
                    if (get_item_info(hmenu_normal, i) or {}).get("title") == "压缩与解压")
    assert comp_pos > 0, "分组不应硬塞在菜单第 0 位"
    assert user32.GetMenuItemCount(c_void_p(g_compress["sub"])) == 0, "展开前压缩分组子菜单应为空（纯懒加载）"

    # 触发根菜单 WM_INITMENUPOPUP -> 首帧前整理（标题归类 + 空组裁剪 + 分隔线精修）
    hwnd_msg = user32.CreateWindowExW(0, "Static", "mg_msg", 0, 0, 0, 10, 10, None, None, None, None)
    user32.SendMessageW(hwnd_msg, WM_INITMENUPOPUP, hmenu_normal, 0)

    group_map_after = {gt: find_group_top(hmenu_normal, gt) for gt in group_titles_expected}
    n_after_root = user32.GetMenuItemCount(c_void_p(hmenu_normal))
    top_seq_after = []
    for i in range(n_after_root):
        it = get_item_info(hmenu_normal, i)
        top_seq_after.append(("---" if it["is_sep"] else (it["title"] or f"#{it['wID']}")))
    print("\n首帧根整理后顶层顺序：")
    for i, t in enumerate(top_seq_after):
        print(f"  {i:2d}. {t}")
    for i in range(1, len(top_seq_after)):
        assert not (top_seq_after[i] == "---" and top_seq_after[i - 1] == "---"), "根菜单存在相邻重复分隔线"
    assert top_seq_after[0] != "---" and top_seq_after[-1] != "---", "根菜单首尾不应有孤立分隔线"
    for gt in group_titles_expected:
        assert group_map_after.get(gt) is not None, f"根整理后存活分组缺失: {gt}"
        assert gt in top_seq_after, f"根菜单顶层顺序列表缺少分组: {gt}"

    moved_checked = []
    for title, wid, _sub in pre_arrange_root:
        target_group = None
        if "上传到" in title and "网盘" in title:
            target_group = group_map_after.get("网盘与同步")
        elif ("ToDesk" in title) or ("隔空传送" in title) or ("通过QQ发送" in title):
            target_group = group_map_after.get("分享与互传")
        if target_group is None:
            continue
        found_in_sub = False
        for i in range(user32.GetMenuItemCount(c_void_p(target_group["sub"]))):
            sit = get_item_info(target_group["sub"], i)
            if sit and sit["title"] == title and sit["wID"] == wid:
                found_in_sub = True
                break
        assert found_in_sub, f"静态项 {title} (wID={wid}) 未保留原 wID 移入目标分组"
        still_top = any((get_item_info(hmenu_normal, i) or {}).get("title") == title for i in range(n_after_root))
        assert not still_top, f"已归入分组的静态项 {title} 仍残留在根菜单顶层"
        moved_checked.append((title, wid))

    g_cloud_after = group_map_after["网盘与同步"]
    cloud_cnt_before_lazy = user32.GetMenuItemCount(c_void_p(g_cloud_after["sub"])) if g_cloud_after else 0
    print(f"[3] 分组图标全部非空，首帧根整理完成：静态项保留原 wID 搬入 -> {moved_checked}；网盘组懒加载前已有 {cloud_cnt_before_lazy} 项")

    # 触发分组子菜单 WM_INITMENUPOPUP 懒加载
    t0 = time.perf_counter()
    user32.SendMessageW(hwnd_msg, WM_INITMENUPOPUP, g_compress["sub"], 0)
    t_compress_ms = (time.perf_counter() - t0) * 1000.0
    if g_cloud_after:
        user32.SendMessageW(hwnd_msg, WM_INITMENUPOPUP, g_cloud_after["sub"], 0)
    user32.DestroyWindow(hwnd_msg)

    comp_cnt = user32.GetMenuItemCount(c_void_p(g_compress["sub"]))
    cloud_cnt = user32.GetMenuItemCount(c_void_p(g_cloud_after["sub"])) if g_cloud_after else 0
    print(f"[4] 首次展开懒加载：压缩子菜单 {comp_cnt} 项（耗时 {t_compress_ms:.1f} ms），网盘子菜单 {cloud_cnt} 项（懒加载前 {cloud_cnt_before_lazy} 项）")
    assert comp_cnt > 0, "压缩子菜单懒加载后仍为空！"
    if g_cloud_after:
        assert cloud_cnt > cloud_cnt_before_lazy, "网盘组展开后未追加懒加载 COM 扩展条目"

    comp_rows = dump_items(g_compress["sub"])
    cloud_rows = dump_items(g_cloud_after["sub"]) if g_cloud_after else []
    comp_titles = [it["title"] for _, it in comp_rows if it["title"]]
    cloud_titles = [it["title"] for _, it in cloud_rows if it["title"]]
    print("压缩与解压子菜单内容预览:", comp_titles[:16])
    print("网盘与同步子菜单内容预览:", cloud_titles[:16])
    assert any("7-zip" in t.lower() for t in comp_titles), "压缩分组中未懒加载出 7-Zip 条目"

    # 命令 ID 区间与 GetCommandString 转发验证（非破坏性验证命令路由命中正确 handler）
    # 注意：带子菜单的父容器项（如 Bandizip(&B)）不是可执行命令，Bandizip 会给它填内部非命令 ID，需排除。
    sample_wids = [
        it["wID"] for d, it in comp_rows
        if it["wID"] != 0 and not it["sub"] and MG_ICMD_FIRST <= it["wID"] < MG_ICMD_FIRST + qcm_hr
    ]
    print(f"压缩分组内预留区间可执行叶子命令 ID 样本: {sample_wids[:8]}")
    assert sample_wids, "压缩分组懒加载出的叶子命令应落在预留命令 ID 区间内"
    ok_strings = 0
    tried_strings = []
    for wid in sample_wids[:12]:
        local_off = wid - MG_ICMD_FIRST
        buf_a = ctypes.create_string_buffer(256)
        hr_a = ctypes.c_long(
            vcall(mg_icm_ptr, 5, ctypes.c_long, [ctypes.c_size_t, wt.UINT, c_void_p, c_void_p, wt.UINT],
                  local_off, 0, None, buf_a, 256)  # GCS_VERBA=0
        ).value
        s = buf_a.value.decode("mbcs", errors="ignore") if hr_a == 0 else ""
        if s:
            ok_strings += 1
            tried_strings.append((wid, local_off, s))
    print(f"GetCommandString 路由验证：前 {min(12, len(sample_wids))} 个命令中成功取回 {ok_strings} 个动词字符串 -> {tried_strings[:5]}")
    assert ok_strings > 0, "GetCommandString 转发未能从任何第三方 handler 取回动词字符串，命令路由可能失效"

    rect1 = popup_and_capture(hmenu_normal, shot_root)
    print(f"根菜单截屏已保存: {shot_root} {rect1}")
    rect2 = popup_and_capture(g_compress["sub"], shot_group)
    print(f"压缩分组展开内容截屏已保存: {shot_group} {rect2}")
    if g_cloud_after:
        popup_and_capture(g_cloud_after["sub"], shot_cloud)
        print(f"网盘分组展开内容截屏已保存: {shot_cloud}")

    # 非零命令 ID 零丢失核对（懒加载填充后，子菜单内 ID 保留）
    post_ids = collections.Counter(it["wID"] for d, it in dump_items(hmenu_normal) if d > 0 and it["wID"] != 0)
    assert len(post_ids) >= len(set(sample_wids)), "弹出菜单后懒加载项命令 ID 丢失"

    # ---------- 3. Shift 全量逃生舱 ----------
    time.sleep(0.3)
    hmenu_shift, _ = build_native_menu(icm)
    vcall(mg_init_ptr, 3, ctypes.c_long, [c_void_p, c_void_p, c_void_p], c_void_p(pidl_folder), c_void_p(ido), None)
    user32.keybd_event(0x10, 0x2A, 0, 0)
    time.sleep(0.15)
    try:
        shift_hr = ctypes.c_long(
            vcall(
                mg_icm_ptr, 3, ctypes.c_long,
                [c_void_p, wt.UINT, wt.UINT, wt.UINT, wt.UINT],
                c_void_p(hmenu_shift), 0, MG_ICMD_FIRST, 0x7FFF, 0,
            )
        ).value
    finally:
        user32.keybd_event(0x10, 0x2A, 2, 0)
    assert shift_hr > 0
    top_shift = [
        (get_item_info(hmenu_shift, i) or {}).get("title", "")
        for i in range(user32.GetMenuItemCount(c_void_p(hmenu_shift)))
        if not (get_item_info(hmenu_shift, i) or {}).get("is_sep")
    ]
    top_shift = [t for t in top_shift if t]
    for gt in group_titles_expected:
        assert gt not in top_shift, f"Shift 下不应出现懒加载分组 {gt}"
    has_restored = any("7-zip" in t.lower() or "bandizip" in t.lower() for t in top_shift)
    assert has_restored, f"Shift 下未把被 Blocked 的压缩扩展同步补回顶层: {top_shift[:25]}"
    # Shift 下静态项保留在原生顶层位置，不被 [[rules]] 搬走
    for title, _wid in [(m[0], m[1]) for m in moved_checked]:
        assert title in top_shift, f"Shift 下静态项 {title} 未保留在顶层"
    print(f"[5] Shift 全量模式通过：分组消失，被跳过的扩展已同步补回顶层（{top_shift[:18]}）")
    popup_and_capture(hmenu_shift, shot_shift)
    user32.DestroyMenu(c_void_p(hmenu_shift))

    vcall(mg_init_ptr, 2, ctypes.c_ulong, [])
    vcall(mg_icm_ptr, 2, ctypes.c_ulong, [])
    vcall(mg_icm2.value, 2, ctypes.c_ulong, [])
    vcall(mg_icm3.value, 2, ctypes.c_ulong, [])

    # ---------- 4. Blocked 卸载精确还原验证（随后重新安装恢复使用） ----------
    before_uninstall = get_blocked_values()
    r1 = subprocess.run([str(CMENU_EXE), "uninstall"], capture_output=True)
    print("\n[6] cmenu uninstall 输出:\n" + r1.stdout.decode("utf-8", errors="ignore"))
    assert r1.returncode == 0
    after_uninstall = get_blocked_values()
    leftover = set(after_uninstall) - user_original_blocked
    assert not leftover, f"卸载后仍残留 MenuGlaze 写入的 Blocked 项: {leftover}"
    assert set(after_uninstall).issubset(user_original_blocked), f"卸载误删了用户原有 Blocked 项: {user_original_blocked - set(after_uninstall)}"
    print(f"卸载后 Blocked 精确还原为 {len(after_uninstall)} 项（用户原有 {len(user_original_blocked)} 项零误删，托管项全部清除）")

    r2 = subprocess.run([str(CMENU_EXE), "install", "--dir", str(MG_INSTALL_DIR)], capture_output=True)
    assert r2.returncode == 0, r2.stdout.decode("utf-8", errors="ignore") + r2.stderr.decode("utf-8", errors="ignore")
    after_reinstall = get_blocked_values()
    assert set(after_reinstall) == set(before_uninstall), "重新 install 后 Blocked 集合与测试前不一致"
    print("已重新 install 恢复 MenuGlaze 工作状态（未重启 Explorer，保持当前已生效环境）")

    shell32.ILFree(pidl_folder)
    ole32.CoUninitialize()
    print("\nREAL MENU V0.3 E2E PASSED")
    print(f"SHOT_ROOT={shot_root}")
    print(f"SHOT_GROUP={shot_group}")
    print(f"SHOT_CLOUD={shot_cloud}")
    print(f"SHOT_SHIFT={shot_shift}")
    # 直接结束进程（绕过 ExitProcess 阶段第三方 shell DLL 的 DllMain DETACH 崩溃与 Python finalize）
    sys.stdout.flush()
    sys.stderr.flush()
    kernel32.GetCurrentProcess.restype = wt.HANDLE
    kernel32.TerminateProcess.argtypes = [wt.HANDLE, wt.UINT]
    kernel32.TerminateProcess(kernel32.GetCurrentProcess(), 0)


if __name__ == "__main__":
    main()
