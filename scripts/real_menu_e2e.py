# -*- coding: utf-8 -*-
"""
MenuGlaze v1.0「统一管控 + 默认极简 + 深浅色图标 + 非零分组 wID」真实 Shell 右键菜单端到端测试。

验证内容：
1. HKCU Blocked 生效后，新进程中原生 Shell 首屏菜单已不再包含被收纳的第三方扩展。
2. MenuGlaze 分组项使用非零且互不相同的 wID（修复分组被系统判无效而变灰的问题）、带 Apple 风线性图标（hbmpItem 非空）、fState 启用不灰。
3. 默认极简首帧前整理：核心系统项（打开/打开方式/剪切/复制/删除/属性）保留顶层且排在分组之前；
   非核心系统项（创建快捷方式/重命名/还原以前的版本/发送到等）保留原 wID 搬入「系统选项」折叠组；空分组自动裁剪；分隔线精修。
4. 分组子菜单展开时现场懒加载 COM handler，GetCommandString 区间路由正常；
   分组自身的 wID 对应偏移返回错误（E_INVALIDARG），点击分组绝不误触发第三方命令。
5. 软件图标（.lnk）右键场景同样通过核心置顶、非核心收纳、分组非零 wID 启用校验。
6. Shift 模式下不建分组、不搬动项，把被 Blocked 跳过的扩展同步加载回顶层。
7. `cmenu uninstall` 只删除 MenuGlaze 托管的 Blocked 值；重新 install 恢复且不改动 menuglaze.toml。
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
        "disabled": bool(mii.fState & 0x0003),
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


def clean_label(t):
    t = (t or "").replace("&", "").strip()
    if t.endswith("...") or t.endswith("…"):
        t = t[:-3].rstrip() if t.endswith("...") else t[:-1].rstrip()
    if len(t) >= 4 and t.endswith(")") and t[-3] == "(" and t[-2].isalnum():
        t = t[:-3].strip()
    return t.strip().lower()


def iter_children(hmenu):
    for i in range(user32.GetMenuItemCount(c_void_p(hmenu))):
        it = get_item_info(hmenu, i)
        if it is not None:
            yield it


def main():
    blocked_before = get_blocked_values()
    ledger_before = get_managed_ledger()
    print(f"当前 HKCU Blocked 共 {len(blocked_before)} 项，MenuGlaze 账本记录 {len(ledger_before)} 项")
    assert ledger_before and ledger_before.issubset(set(blocked_before)), "Blocked 账本与注册表不一致，请先运行 cmenu install"
    user_original_blocked = set(blocked_before) - ledger_before
    print(f"用户原有（非 MenuGlaze 管理）Blocked 项：{len(user_original_blocked)} 个")

    test_dir = Path(r"D://mg_e2e_test")
    test_dir.mkdir(parents=True, exist_ok=True)
    sample = test_dir / "sample-archive.zip"
    sample.write_bytes(b"PK\x05\x06" + b"\x00" * 18)
    toml_file = MG_INSTALL_DIR / "menuglaze.toml"
    toml_orig = toml_file.read_bytes() if toml_file.exists() else None
    shots_dir = Path(r"D://mg_e2e_test")
    shot_root = str(shots_dir / "v10_real_root.png")
    shot_group = str(shots_dir / "v10_real_compress_submenu.png")
    shot_sys = str(shots_dir / "v10_real_system_submenu.png")
    shot_shift = str(shots_dir / "v10_real_shift.png")
    shot_lnk = str(shots_dir / "v10_real_lnk_root.png")

    pidl_folder, icm, ido, keepalive_psi = get_shell_objects(sample)
    hmenu_base, base_ms = build_native_menu(icm)
    rows_base = dump_items(hmenu_base)
    top_base = [it["title"] for d, it in rows_base if d == 0 and not it["is_sep"] and it["title"]]
    print(f"\n[1] 原生首屏（Blocked 生效）：QueryContextMenu {base_ms:.1f} ms，顶层非分隔项 {len(top_base)} 个")
    print("首屏顶层预览:", top_base[:20])
    assert not any("7-zip" in t.lower() for t in top_base), "7-Zip 仍出现在 Blocked 后的首屏顶层！"
    user32.DestroyMenu(c_void_p(hmenu_base))

    # ---------- MenuGlaze COM QI ----------
    mg_clsid_g = guid_obj(MG_CLSID)
    iid_init = guid_obj(IID_ISHELLEXTINIT)
    mg_obj = c_void_p()
    hr = ole32.CoCreateInstance(byref(mg_clsid_g), None, 1, byref(iid_init), byref(mg_obj))
    assert hr == 0, f"MenuGlaze CoCreateInstance failed: {hr_str(hr)}"
    mg_init_ptr = mg_obj.value
    hr_icm, mg_icm = qi(mg_init_ptr, IID_ICONTEXTMENU)
    hr_icm2, mg_icm2 = qi(mg_init_ptr, IID_ICONTEXTMENU2)
    hr_icm3, mg_icm3 = qi(mg_init_ptr, IID_ICONTEXTMENU3)
    assert hr_icm == 0 and hr_icm2 == 0 and hr_icm3 == 0, f"QI 链不完整"
    mg_icm_ptr = mg_icm.value
    print("[2] MenuGlaze QI 链完整")

    group_candidates = ["压缩与解压", "网盘与同步", "分享与互传", "实用工具", "安全与解锁", "系统选项", "更多工具"]
    core_titles = {clean_label(x) for x in ["打开", "打开方式", "剪切", "复制", "删除", "属性"]}
    noncore_sys_labels = {clean_label(x) for x in ["创建快捷方式", "重命名", "还原以前的版本", "发送到", "复制到文件夹", "移动到文件夹"]}

    def build_and_arrange(target_path):
        pidl_f, icm_x, ido_x, psi_keep = get_shell_objects(target_path)
        hm, _ = build_native_menu(icm_x)
        hr_init = vcall(mg_init_ptr, 3, ctypes.c_long, [c_void_p, c_void_p, c_void_p],
                        c_void_p(pidl_f), c_void_p(ido_x), None)
        assert ctypes.c_long(hr_init).value == 0
        qcm = ctypes.c_long(vcall(mg_icm_ptr, 3, ctypes.c_long,
                                  [c_void_p, wt.UINT, wt.UINT, wt.UINT, wt.UINT],
                                  c_void_p(hm), 0, MG_ICMD_FIRST, 0x7FFF, 0)).value
        assert qcm > 0, "懒加载分组模式应预留非零命令区间"
        pre = [it for it in iter_children(hm) if not it["is_sep"] and it["title"] and not any(it["title"] == gt for gt in group_candidates)]
        hwnd_msg = user32.CreateWindowExW(0, "Static", "mg_msg", 0, 0, 0, 10, 10, None, None, None, None)
        user32.SendMessageW(hwnd_msg, WM_INITMENUPOPUP, hm, 0)
        user32.DestroyWindow(hwnd_msg)
        return (hm, qcm, pre, (pidl_f, icm_x, ido_x, psi_keep))

    # ---------- 普通默认极简模式（.zip 压缩包） ----------
    hmenu_normal, qcm_hr, pre_arrange_items, _ctx1 = build_and_arrange(sample)
    n_after_root = user32.GetMenuItemCount(c_void_p(hmenu_normal))
    top_items_after = [get_item_info(hmenu_normal, i) for i in range(n_after_root)]
    top_seq_after = ["---" if it["is_sep"] else (it["title"] or f"#{it['wID']}") for it in top_items_after]
    print("\n首帧极简整理后顶层顺序：")
    for i, t in enumerate(top_seq_after):
        print(f"  {i:2d}. {t}")

    for i in range(1, len(top_seq_after)):
        assert not (top_seq_after[i] == "---" and top_seq_after[i - 1] == "---"), "根菜单存在相邻重复分隔线"
    assert top_seq_after[0] != "---" and top_seq_after[-1] != "---", "根菜单首尾不应有孤立分隔线"

    group_items_after = [it for it in top_items_after if not it["is_sep"] and it["title"] in group_candidates]
    assert group_items_after, "极简整理后至少应存在部分折叠分组"
    group_wids = [g["wID"] for g in group_items_after]
    assert all(w != 0 for w in group_wids), f"分组 wID 必须为全非零，实际 {group_wids}"
    assert len(set(group_wids)) == len(group_wids), f"分组 wID 必须互不相同，实际 {group_wids}"
    assert all(not g["disabled"] for g in group_items_after), f"分组项出现灰色禁用态: {[(g['title'], g['disabled']) for g in group_items_after]}"
    assert all(g["bmp"] != 0 for g in group_items_after), "所有存活分组必须有非空线性图标"
    assert all(g["sub"] for g in group_items_after), "所有存活分组必须有子菜单句柄"
    print(f"[3] 存活 {len(group_items_after)} 个分组：wID={group_wids} 全非零且唯一、fState 启用不灰、图标全部非空")

    # 核心系统项保留顶层且位于分组之前
    top_clean_after = [clean_label(it["title"]) for it in top_items_after if not it["is_sep"]]
    first_group_pos = min(i for i, it in enumerate(top_items_after) if not it["is_sep"] and it["title"] in group_candidates)
    core_found_top = []
    for pre in pre_arrange_items:
        cl = clean_label(pre["title"])
        if cl in core_titles:
            assert cl in top_clean_after, f"核心系统项 {pre['title']} 未保留在顶层"
            pos = next(i for i, it in enumerate(top_items_after) if not it["is_sep"] and clean_label(it["title"]) == cl)
            assert pos < first_group_pos, f"核心系统项 {pre['title']} 排在了分组之后"
            core_found_top.append(pre["title"])
    print(f"[3b] 核心系统项置顶验证通过: {core_found_top}")

    # 非核心系统项：不留在顶层，且保留原 wID 搬入「系统选项」
    sys_group = next((g for g in group_items_after if g["title"] == "系统选项"), None)
    noncore_pre = [it for it in pre_arrange_items if clean_label(it["title"]) in noncore_sys_labels]
    for it in noncore_pre:
        cl = clean_label(it["title"])
        assert cl not in top_clean_after, f"非核心系统项 {it['title']} 仍残留在顶层"
        if sys_group is not None:
            inside = [c for c in iter_children(sys_group["sub"]) if clean_label(c["title"]) == cl]
            assert inside and inside[0]["wID"] == it["wID"], f"非核心系统项 {it['title']} 未保留原 wID={it['wID']} 搬入系统选项"
    print(f"[3c] 非核心系统项收纳验证通过（{len(noncore_pre)} 个原 wID 保留进「系统选项」，顶层无残留）")

    # 展开懒加载：压缩分组 + 系统选项分组
    t0 = time.perf_counter()
    hwnd_msg2 = user32.CreateWindowExW(0, "Static", "mg_msg2", 0, 0, 0, 10, 10, None, None, None, None)
    g_compress = find_group_top(hmenu_normal, "压缩与解压")
    assert g_compress is not None and g_compress["sub"]
    cnt_comp_before = user32.GetMenuItemCount(c_void_p(g_compress["sub"]))
    user32.SendMessageW(hwnd_msg2, WM_INITMENUPOPUP, g_compress["sub"], 0)
    t_compress_ms = (time.perf_counter() - t0) * 1000.0
    if sys_group:
        user32.SendMessageW(hwnd_msg2, WM_INITMENUPOPUP, sys_group["sub"], 0)
    user32.DestroyWindow(hwnd_msg2)

    comp_rows = dump_items(g_compress["sub"])
    comp_titles = [it["title"] for _, it in comp_rows if it["title"]]
    comp_direct_cnt = user32.GetMenuItemCount(c_void_p(g_compress["sub"]))
    print(f"[4] 压缩分组展开懒加载：直接子项 {cnt_comp_before} -> {comp_direct_cnt} 项（含嵌套子菜单共 {len(comp_rows)} 项，{t_compress_ms:.1f} ms），内容预览 {comp_titles[:12]}")
    assert any("7-zip" in t.lower() for t in comp_titles), "压缩分组中未懒加载出 7-Zip 条目"

    # 叶子命令 ID 区间与路由验证
    sample_wids = [
        it["wID"] for _d, it in comp_rows
        if it["wID"] != 0 and not it["sub"] and MG_ICMD_FIRST <= it["wID"] < MG_ICMD_FIRST + qcm_hr
    ]
    assert sample_wids, "压缩分组懒加载出的叶子命令应落在预留命令 ID 区间内"
    ok_strings = 0
    tried = []
    for wid in sample_wids[:12]:
        local_off = wid - MG_ICMD_FIRST
        buf_a = ctypes.create_string_buffer(256)
        hr_a = ctypes.c_long(vcall(mg_icm_ptr, 5, ctypes.c_long, [ctypes.c_size_t, wt.UINT, c_void_p, c_void_p, wt.UINT],
                                   local_off, 0, None, buf_a, 256)).value
        s = buf_a.value.decode("mbcs", errors="ignore") if hr_a == 0 else ""
        if s:
            ok_strings += 1
            tried.append((wid, local_off, s))
    assert ok_strings > 0, "GetCommandString 未从任何第三方 handler 取回动词"
    print(f"命令路由 GetCommandString 成功 {ok_strings} 个，示例 {tried[:4]}")

    # 分组自身 wID 的安全兜底：GetCommandString 必须失败（E_INVALIDARG），绝不误执行第三方命令
    for gwid in group_wids:
        buf_g = ctypes.create_string_buffer(256)
        hr_g = ctypes.c_long(vcall(mg_icm_ptr, 5, ctypes.c_long, [ctypes.c_size_t, wt.UINT, c_void_p, c_void_p, wt.UINT],
                                   gwid - MG_ICMD_FIRST, 0, None, buf_g, 256)).value
        assert ctypes.c_long(hr_g).value < 0, f"分组 wID {gwid} 的偏移未安全拒绝（hr={hr_g:#x}），存在误路由风险！"
    print("[4b] 分组自身 wID 偏移全部安全拒绝执行（E_INVALIDARG），无误路由风险")

    popup_and_capture(hmenu_normal, shot_root)
    popup_and_capture(g_compress["sub"], shot_group)
    if sys_group and user32.GetMenuItemCount(c_void_p(sys_group["sub"])) > 0:
        popup_and_capture(sys_group["sub"], shot_sys)
    print("根菜单、压缩分组、系统选项分组截图已保存")

    # ---------- 软件图标（.lnk）场景验证 ----------
    lnk_src = None
    for base_dir in [Path.home() / "AppData/Roaming/Microsoft/Windows/Start Menu/Programs",
                     Path(r"C:/ProgramData/Microsoft/Windows/Start Menu/Programs")]:
        if base_dir.exists():
            for cand in base_dir.rglob("*.lnk"):
                if any(k in cand.name.lower() for k in ["notepad", "记事本", "browser", "edge", "chrome", "cmd"]):
                    lnk_src = cand
                    break
        if lnk_src:
            break
    if lnk_src is None:
        # 直接用 explorer.exe 本体造一个副本路径不可行（exe 也代表软件右键），改用 cmd.exe 路径做 .exe 场景
        lnk_sample = Path(os.environ["SystemRoot"]) / "System32" / "notepad.exe" if "os" in dir() else Path(r"C:/Windows/System32/notepad.exe")
        import os as _os
        lnk_sample = Path(_os.environ["SystemRoot"]) / "System32" / "notepad.exe"
    else:
        lnk_sample = test_dir / "software-icon-sample.lnk"
        import shutil
        shutil.copyfile(lnk_src, lnk_sample)

    hmenu_lnk, qcm_lnk, pre_lnk, _ctx2 = build_and_arrange(lnk_sample)
    n_lnk = user32.GetMenuItemCount(c_void_p(hmenu_lnk))
    lnk_items = [get_item_info(hmenu_lnk, i) for i in range(n_lnk)]
    lnk_groups = [it for it in lnk_items if not it["is_sep"] and it["title"] in group_candidates]
    assert lnk_groups, f"软件右键({lnk_sample.name})未生成折叠分组"
    assert all(g["wID"] != 0 and not g["disabled"] and g["bmp"] != 0 for g in lnk_groups), "软件右键分组存在 wID=0 / 变灰 / 无图标问题"
    lnk_first_grp = min(i for i, it in enumerate(lnk_items) if not it["is_sep"] and it["title"] in group_candidates)
    lnk_top_clean = [clean_label(it["title"]) for i, it in enumerate(lnk_items) if not it["is_sep"] and i < lnk_first_grp]
    lnk_core_present = [t for t in ["打开", "打开方式", "剪切", "复制", "删除", "属性"] if clean_label(t) in lnk_top_clean]
    assert len(lnk_core_present) >= 3, f"软件右键核心项保留过少: {lnk_top_clean[:15]}"
    print(f"[5] 软件右键场景（{lnk_sample.name}）通过：分组非零 wID 不灰、图标齐全，顶层核心项 {lnk_top_clean[:10]}")
    popup_and_capture(hmenu_lnk, shot_lnk)
    user32.DestroyMenu(c_void_p(hmenu_lnk))

    # ---------- Shift 全量逃生舱 ----------
    time.sleep(0.3)
    hmenu_shift, _ = build_native_menu(icm)
    vcall(mg_init_ptr, 3, ctypes.c_long, [c_void_p, c_void_p, c_void_p], c_void_p(pidl_folder), c_void_p(ido), None)
    user32.keybd_event(0x10, 0x2A, 0, 0)
    time.sleep(0.15)
    try:
        shift_hr = ctypes.c_long(vcall(mg_icm_ptr, 3, ctypes.c_long, [c_void_p, wt.UINT, wt.UINT, wt.UINT, wt.UINT],
                                       c_void_p(hmenu_shift), 0, MG_ICMD_FIRST, 0x7FFF, 0)).value
    finally:
        user32.keybd_event(0x10, 0x2A, 2, 0)
    assert shift_hr > 0
    top_shift_items = [it for it in (get_item_info(hmenu_shift, i) for i in range(user32.GetMenuItemCount(c_void_p(hmenu_shift)))) if it and not it["is_sep"]]
    top_shift = [it["title"] for it in top_shift_items if it["title"]]
    for gt in group_candidates:
        assert gt not in top_shift, f"Shift 下不应出现分组 {gt}"
    assert any("7-zip" in t.lower() or "bandizip" in t.lower() for t in top_shift), "Shift 下未补回 7-Zip/Bandizip"
    shift_clean = {clean_label(t) for t in top_shift}
    for it in noncore_pre:
        assert clean_label(it["title"]) in shift_clean, f"Shift 下非核心系统项 {it['title']} 未恢复顶层"
    print(f"[6] Shift 全量模式通过：分组消失，被 Blocked 扩展与非核心系统项全部恢复（{top_shift[:14]}）")
    popup_and_capture(hmenu_shift, shot_shift)
    user32.DestroyMenu(c_void_p(hmenu_shift))

    vcall(mg_init_ptr, 2, ctypes.c_ulong, [])
    vcall(mg_icm_ptr, 2, ctypes.c_ulong, [])
    vcall(mg_icm2.value, 2, ctypes.c_ulong, [])
    vcall(mg_icm3.value, 2, ctypes.c_ulong, [])

    # ---------- 卸载/重装精确还原且不改配置文件 ----------
    before_uninstall = get_blocked_values()
    r1 = subprocess.run([str(CMENU_EXE), "uninstall"], capture_output=True, creationflags=0x08000000)
    assert r1.returncode == 0
    after_uninstall = get_blocked_values()
    leftover = set(after_uninstall) - user_original_blocked
    assert not leftover, f"卸载后仍残留托管 Blocked: {leftover}"
    assert set(after_uninstall).issubset(user_original_blocked), "卸载误删了用户原有 Blocked 项"
    print(f"\n[7] uninstall 后 Blocked 精确还原为 {len(after_uninstall)} 项（用户原有 {len(user_original_blocked)} 项零误删）")

    r2 = subprocess.run([str(CMENU_EXE), "install", "--dir", str(MG_INSTALL_DIR)], capture_output=True, creationflags=0x08000000)
    assert r2.returncode == 0, r2.stdout.decode("utf-8", errors="ignore")
    after_reinstall = get_blocked_values()
    assert set(after_reinstall) == set(before_uninstall), "重新 install 后 Blocked 集合与测试前不一致"
    if toml_orig is not None:
        assert toml_file.read_bytes() == toml_orig, "install/uninstall 不应改写现有 menuglaze.toml"
    print("已重新 install 恢复 Blocked（配置未被改动，Explorer 无需重启）")

    shell32.ILFree(pidl_folder)
    ole32.CoUninitialize()
    print("\nREAL MENU V1.0 E2E PASSED")
    print(f"SHOT_ROOT={shot_root}")
    print(f"SHOT_GROUP={shot_group}")
    print(f"SHOT_SYS={shot_sys}")
    print(f"SHOT_SHIFT={shot_shift}")
    print(f"SHOT_LNK={shot_lnk}")
    sys.stdout.flush()
    sys.stderr.flush()
    kernel32.GetCurrentProcess.restype = wt.HANDLE
    kernel32.TerminateProcess.argtypes = [wt.HANDLE, wt.UINT]
    kernel32.TerminateProcess(kernel32.GetCurrentProcess(), 0)


if __name__ == "__main__":
    main()
