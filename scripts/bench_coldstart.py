# -*- coding: utf-8 -*-
"""
测量本机文件（.zip）右键菜单各个 ContextMenuHandlers COM 扩展的「独立进程冷加载 + Initialize + QueryContextMenu」耗时。
每个 handler 都在全新的子进程中加载，模拟冷启动时第三方 DLL 首次进入进程的开销。只读注册表，不修改任何系统设置。

用法：
    python scripts/bench_coldstart.py                # 列出 handler 并逐个起子进程测量
    python scripts/bench_coldstart.py --worker CLSID # 内部子进程模式
"""
import ctypes
import ctypes.wintypes as wt
import json
import struct
import subprocess
import sys
import time
import winreg
from ctypes import byref, c_void_p

ole32 = ctypes.windll.ole32
user32 = ctypes.windll.user32
kernel32 = ctypes.windll.kernel32

IID_ICONTEXTMENU = (0x000214E4, 0, 0, (0xC0, 0, 0, 0, 0, 0, 0, 0x46))
IID_ISHELLEXTINIT = (0x000214E8, 0, 0, (0xC0, 0, 0, 0, 0, 0, 0, 0x46))


class GUID(ctypes.Structure):
    _fields_ = [
        ("d1", ctypes.c_ulong),
        ("d2", ctypes.c_ushort),
        ("d3", ctypes.c_ushort),
        ("d4", ctypes.c_ubyte * 8),
    ]


def guid_from_str(s):
    s = s.strip().strip("{}")
    parts = s.split("-")
    raw = struct.pack(
        "<IHH", int(parts[0], 16), int(parts[1], 16), int(parts[2], 16)
    ) + bytes(int(parts[3][i : i + 2], 16) for i in (0, 2)) + bytes(
        int(parts[4][i : i + 2], 16) for i in range(0, 12, 2)
    )
    g = GUID()
    ctypes.memmove(byref(g), raw, 16)
    return g


def vcall(this, index, restype, arg_types, *args):
    vtbl_ptr = c_void_p.from_address(this).value
    vtbl = ctypes.cast(vtbl_ptr, ctypes.POINTER(ctypes.c_void_p))
    proto = ctypes.WINFUNCTYPE(restype, c_void_p, *arg_types)
    return proto(vtbl[index])(this, *args)


class FORMATETC(ctypes.Structure):
    _fields_ = [
        ("cfFormat", wt.USHORT),
        ("ptd", c_void_p),
        ("dwAspect", wt.ULONG),
        ("lindex", wt.LONG),
        ("tymed", wt.ULONG),
    ]


def make_hdrop(paths):
    payload = "\0".join(paths) + "\0\0"
    raw = struct.pack("<Iiiii", 20, 0, 0, 0, 1) + payload.encode("utf-16-le")
    kernel32.GlobalAlloc.restype = wt.HGLOBAL
    kernel32.GlobalAlloc.argtypes = [wt.UINT, ctypes.c_size_t]
    kernel32.GlobalLock.argtypes = [wt.HGLOBAL]
    kernel32.GlobalLock.restype = c_void_p
    kernel32.GlobalUnlock.argtypes = [wt.HGLOBAL]
    kernel32.GlobalSize.argtypes = [wt.HGLOBAL]
    kernel32.GlobalSize.restype = ctypes.c_size_t
    h = kernel32.GlobalAlloc(0x0040, len(raw))
    ptr = kernel32.GlobalLock(h)
    ctypes.memmove(ptr, raw, len(raw))
    kernel32.GlobalUnlock(h)
    return h


def make_dataobject(paths):
    hglobal = make_hdrop(paths)

    def QueryInterface(this, riid, ppv):
        ctypes.memmove(ppv, byref(c_void_p(this)), ctypes.sizeof(c_void_p))
        return 0

    c_qi = ctypes.WINFUNCTYPE(ctypes.c_long, c_void_p, c_void_p, c_void_p)(QueryInterface)
    c_ar = ctypes.WINFUNCTYPE(ctypes.c_ulong, c_void_p)(lambda t: 1)
    c_rel = ctypes.WINFUNCTYPE(ctypes.c_ulong, c_void_p)(lambda t: 1)

    def GetData(this, pfmt, pmed):
        fmt = ctypes.cast(pfmt, ctypes.POINTER(FORMATETC)).contents
        if fmt.cfFormat != 15:
            return 0x80040064
        src = kernel32.GlobalLock(hglobal)
        sz = kernel32.GlobalSize(hglobal)
        nh = kernel32.GlobalAlloc(0x0040, sz)
        dst = kernel32.GlobalLock(nh)
        ctypes.memmove(dst, src, sz)
        kernel32.GlobalUnlock(nh)
        kernel32.GlobalUnlock(hglobal)
        ctypes.memset(pmed, 0, 24)
        wt.ULONG.from_address(pmed).value = 1
        c_void_p.from_address(pmed + 8).value = nh
        return 0

    c_gd = ctypes.WINFUNCTYPE(ctypes.c_long, c_void_p, c_void_p, c_void_p)(GetData)
    ni = ctypes.WINFUNCTYPE(ctypes.c_long, c_void_p, c_void_p, c_void_p)(lambda a, b, c: 0x80004001)
    vt = (c_void_p * 12)(*([ctypes.cast(f, c_void_p).value for f in (c_qi, c_ar, c_rel, c_gd)] + [ctypes.cast(ni, c_void_p).value] * 8))
    obj = c_void_p(ctypes.addressof(vt))
    return obj, (vt, c_qi, c_ar, c_rel, c_gd, ni, obj, hglobal)


def run_worker(clsid_str, sample_path):
    ole32.CoInitializeEx(None, 2)
    clsid = guid_from_str(clsid_str)
    iid_icm = guid_from_str("{000214E4-0000-0000-C000-000000000046}")
    iid_init = guid_from_str("{000214E8-0000-0000-C000-000000000046}")

    t0 = time.perf_counter()
    obj = c_void_p()
    hr = ole32.CoCreateInstance(byref(clsid), None, 1, byref(iid_icm), byref(obj))
    t1 = time.perf_counter()
    if hr != 0 or not obj.value:
        print(json.dumps({"clsid": clsid_str, "error": f"CoCreateInstance 0x{hr & 0xFFFFFFFF:08X}"}))
        return

    init_ms = 0.0
    icm = c_void_p()
    hr_qi = vcall(obj.value, 0, ctypes.c_long, [c_void_p, c_void_p], byref(iid_init), byref(icm))
    pdo, ka = make_dataobject([sample_path])
    if hr_qi == 0 and icm.value:
        ts = time.perf_counter()
        vcall(
            icm.value, 3, ctypes.c_long,
            [c_void_p, c_void_p, c_void_p],
            None, c_void_p(ctypes.addressof(pdo)), None,
        )
        init_ms = (time.perf_counter() - ts) * 1000

    # 第二参数用 QI 出的 IContextMenu 接口指针（支持多接口分离实现）
    icm2 = c_void_p()
    vcall(obj.value, 0, ctypes.c_long, [c_void_p, c_void_p], byref(iid_icm), byref(icm2))
    target = icm2.value if icm2.value else obj.value

    hmenu = user32.CreatePopupMenu()
    t2 = time.perf_counter()
    vcall(
        target, 3, ctypes.c_long,
        [c_void_p, wt.UINT, wt.UINT, wt.UINT, wt.UINT],
        c_void_p(hmenu), 0, 100, 0x7FFF, 0,
    )
    t3 = time.perf_counter()

    print(
        json.dumps(
            {
                "clsid": clsid_str,
                "create_ms": round((t1 - t0) * 1000, 2),
                "init_ms": round(init_ms, 2),
                "qcm_ms": round((t3 - t2) * 1000, 2),
                "top_items": user32.GetMenuItemCount(hmenu),
            }
        )
    )


def resolve_clsid(raw):
    raw = raw.strip()
    if raw.startswith("{"):
        return raw
    for root in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
        for prefix in ("Software\\Classes\\", ""):
            try:
                with winreg.OpenKey(root, f"{prefix}{raw}\\CLSID") as k:
                    return winreg.QueryValueEx(k, "")[0]
            except OSError:
                pass
    return None


def inproc_dll(clsid_str):
    for root in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
        try:
            with winreg.OpenKey(root, f"Software\\Classes\\CLSID\\{clsid_str}\\InprocServer32") as k:
                v = winreg.QueryValueEx(k, "")[0]
                return winreg.ExpandEnvironmentStrings(v)
        except OSError:
            pass
    return "?"


def list_handlers():
    found = {}
    for root, rname in ((winreg.HKEY_CURRENT_USER, "HKCU"), (winreg.HKEY_LOCAL_MACHINE, "HKLM")):
        for scope in ("*", r"Directory\Background"):
            sub = f"Software\\Classes\\{scope}\\shellex\\ContextMenuHandlers"
            if rname == "HKLM":
                sub = f"Classes\\{scope}\\shellex\\ContextMenuHandlers" if False else f"Software\\Classes\\{scope}\\shellex\\ContextMenuHandlers"
            try:
                with winreg.OpenKey(root, sub) as k:
                    for i in range(winreg.QueryInfoKey(k)[0]):
                        name = winreg.EnumKey(k, i)
                        with winreg.OpenKey(k, name) as sk:
                            try:
                                val = winreg.QueryValueEx(sk, "")[0]
                            except OSError:
                                val = name
                        clsid = resolve_clsid(val) or resolve_clsid(name)
                        key = clsid or f"{rname}:{scope}:{name}"
                        if key not in found:
                            found[key] = {"name": name, "scope": scope, "source": rname, "clsid": clsid, "dll": inproc_dll(clsid) if clsid else "?"}
            except OSError:
                pass
    # MenuGlaze 自身也在列表里，单独标注
    return list(found.values())


def main():
    if "--worker" in sys.argv:
        clsid = sys.argv[sys.argv.index("--worker") + 1]
        sample = sys.argv[sys.argv.index("--sample") + 1]
        run_worker(clsid, sample)
        return

    sample = r"D:\MenuGlaze_bench_sample.zip"
    with open(sample, "wb") as f:
        f.write(b"PK\x05\x06" + b"\x00" * 18)

    handlers = list_handlers()
    print(f"发现 {len(handlers)} 个文件/背景右键扩展注册项，开始逐个独立冷进程测量...\n")
    results = []
    try:
        for h in handlers:
            if not h["clsid"] or h["clsid"].lower() == "{49356c7a-23f9-4e77-b27c-549d7830aa46}":
                continue
            r = subprocess.run(
                [sys.executable, __file__, "--worker", h["clsid"], "--sample", sample],
                capture_output=True,
                timeout=25,
            )
            out = r.stdout.decode("utf-8", errors="ignore").strip().splitlines()
            if out:
                try:
                    d = json.loads(out[-1])
                    d.update(h)
                    results.append(d)
                except Exception:
                    results.append({**h, "error": out[-1][:80]})
            else:
                err = r.stderr.decode("utf-8", errors="ignore").strip().splitlines()
                results.append({**h, "error": (err[-1][:80] if err else f"rc={r.returncode}")})
    finally:
        import os
        try:
            os.remove(sample)
        except OSError:
            pass

    ok = [r for r in results if "create_ms" in r]
    err = [r for r in results if "create_ms" not in r]
    ok.sort(key=lambda r: -(r["create_ms"] + r["init_ms"] + r["qcm_ms"]))

    print(f"{'总耗时ms':>9} {'加载':>7} {'Init':>7} {'QCM':>7} {'项':>3}  {'范围':<4} {'名称 / DLL'}")
    print("-" * 110)
    for r in ok:
        total = r["create_ms"] + r["init_ms"] + r["qcm_ms"]
        dll_short = r["dll"].split("\\")[-1] if r["dll"] != "?" else "?"
        is_win = "\\windows\\" in r["dll"].lower()
        tag = " [系统]" if is_win else ""
        print(
            f"{total:9.1f} {r['create_ms']:7.1f} {r['init_ms']:7.1f} {r['qcm_ms']:7.1f} {r.get('top_items',0):3d}  {r['scope'][:4]:<4} {r['name']} ({dll_short}){tag}"
        )
    if err:
        print("\n未能单独测出的项：")
        for e in err:
            print(" ", e["name"], "->", e["error"])

    third_party = [r for r in ok if "\\windows\\" not in r["dll"].lower()]
    sys_h = [r for r in ok if "\\windows\\" in r["dll"].lower()]
    print(f"\n第三方扩展合计（{len(third_party)} 个）：{sum(r['create_ms']+r['init_ms']+r['qcm_ms'] for r in third_party):.0f} ms")
    print(f"系统自带扩展合计（{len(sys_h)} 个）：{sum(r['create_ms']+r['init_ms']+r['qcm_ms'] for r in sys_h):.0f} ms")


if __name__ == "__main__":
    main()
