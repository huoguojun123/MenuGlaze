# -*- coding: utf-8 -*-
"""
v0.2 首屏菜单构建耗时对比测试（多轮全新子进程、热磁盘缓存、中位数统计）。

对比两组：
A. 懒加载开启（HKCU Blocked 保持 MenuGlaze 写入值）：第三方被收纳扩展的 DLL 根本不加载进进程；
B. 传统同步（临时移除 MenuGlaze 托管的 Blocked 值）：所有第三方扩展都在首屏同步 CoCreateInstance + QueryContextMenu。

只通过子进程内部新建 Shell IContextMenu 计时，不重启资源管理器；测试结束后在 finally 中精确恢复原 Blocked 键值。
"""
import ctypes
import ctypes.wintypes as wt
from ctypes import byref, c_void_p
import json
import statistics
import subprocess
import sys
import time
import winreg
from pathlib import Path

BLOCKED_KEY = r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked"
MG_SETTINGS_KEY = r"Software\MenuGlaze"


def worker(sample_path: str):
    import real_menu_e2e as e2e

    ole32 = e2e.ole32
    ole32.CoInitializeEx(None, 2)
    t0 = time.perf_counter()
    pidl_folder, icm, ido, keepalive = e2e.get_shell_objects(sample_path)
    t_bind = time.perf_counter()
    hmenu, qcm_ms = e2e.build_native_menu(icm)
    top_count = e2e.user32.GetMenuItemCount(c_void_p(hmenu))
    e2e.user32.DestroyMenu(c_void_p(hmenu))
    e2e.shell32.ILFree(pidl_folder)
    total_ms = (time.perf_counter() - t0) * 1000.0
    ole32.CoUninitialize()
    print(json.dumps({"total_ms": total_ms, "qcm_ms": qcm_ms, "top_items": top_count}))


def read_blocked():
    out = {}
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, BLOCKED_KEY, 0, winreg.KEY_READ | winreg.KEY_SET_VALUE) as k:
            i = 0
            while True:
                try:
                    n, v, _ = winreg.EnumValue(k, i)
                    out[n] = v
                    i += 1
                except OSError:
                    break
    except OSError:
        pass
    return out


def write_blocked_value(name, val):
    with winreg.CreateKeyEx(winreg.HKEY_CURRENT_USER, BLOCKED_KEY, 0, winreg.KEY_SET_VALUE) as k:
        winreg.SetValueEx(k, name, 0, winreg.REG_SZ, val)


def delete_blocked_value(name):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, BLOCKED_KEY, 0, winreg.KEY_SET_VALUE) as k:
            winreg.DeleteValue(k, name)
    except OSError:
        pass


def run_group(label, sample_path, n):
    times = []
    qcms = []
    items = None
    for i in range(n):
        r = subprocess.run([sys.executable, __file__, "--worker", sample_path], capture_output=True, timeout=60)
        lines = r.stdout.decode("utf-8", errors="ignore").strip().splitlines()
        if r.returncode != 0 or not lines:
            raise RuntimeError(f"{label} 第 {i+1} 轮子进程失败: {r.stderr.decode('utf-8', errors='ignore')}")
        d = json.loads(lines[-1])
        times.append(d["total_ms"])
        qcms.append(d["qcm_ms"])
        items = d["top_items"]
    return {
        "median_total_ms": round(statistics.median(times), 1),
        "median_qcm_ms": round(statistics.median(qcms), 1),
        "min_total_ms": round(min(times), 1),
        "all_total_ms": [round(x, 1) for x in times],
        "top_items": items,
    }


def main():
    if len(sys.argv) >= 3 and sys.argv[1] == "--worker":
        worker(sys.argv[2])
        return

    # 托管 Blocked 列表（直接读注册表 Blocked 中 ManagedBlocked 账本）
    managed = []
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, MG_SETTINGS_KEY) as k:
            s = winreg.QueryValueEx(k, "ManagedBlocked")[0]
            managed = [x.strip().upper() for x in s.split(";") if x.strip()]
    except OSError:
        pass

    test_dir = Path(r"D:\mg_e2e_test")
    test_dir.mkdir(parents=True, exist_ok=True)
    sample = str(test_dir / "bench-sample.zip")
    with open(sample, "wb") as f:
        f.write(b"PK\x05\x06" + b"\x00" * 18)

    orig_blocked = read_blocked()
    n_runs = 10
    removed_snapshot = {}
    try:
        lazy_stats = run_group("懒加载开启", sample, n_runs)
        print("懒加载组完成:", json.dumps(lazy_stats, ensure_ascii=False))

        # 临时仅移除 MenuGlaze 托管的 Blocked 值（不重启 Explorer，只影响后续新子进程）
        for name in list(orig_blocked.keys()):
            if name.upper() in {m.upper() for m in managed}:
                removed_snapshot[name] = orig_blocked[name]
                delete_blocked_value(name)

        legacy_stats = run_group("传统全量同步", sample, n_runs)
        print("传统同步组完成:", json.dumps(legacy_stats, ensure_ascii=False))
    finally:
        for name, val in removed_snapshot.items():
            write_blocked_value(name, val)
        # 校验 Blocked 完全恢复
        assert read_blocked() == orig_blocked, "Blocked 未完全恢复！"
        print("已验证 HKCU Blocked 精确恢复到测试前状态。")

    ratio = legacy_stats["median_qcm_ms"] / max(1.0, lazy_stats["median_qcm_ms"])
    print("\n========== 首屏菜单构建对比（热缓存、10 轮全新进程取中位数） ==========")
    print(f"传统全量同步（未用 Blocked 跳过）：QueryContextMenu 中位数 {legacy_stats['median_qcm_ms']} ms，总建菜单中位数 {legacy_stats['median_total_ms']} ms")
    print(f"MenuGlaze v0.2 懒加载           ：QueryContextMenu 中位数 {lazy_stats['median_qcm_ms']} ms，总建菜单中位数 {lazy_stats['median_total_ms']} ms")
    print(f"首屏 QueryContextMenu 提速倍数  ：{ratio:.2f}x（减少 {(1 - 1/ratio)*100:.1f}% 耗时）")
    print(f"菜单项数量（懒加载首屏分组收纳） ：传统 {legacy_stats['top_items']} 项 -> 懒加载首屏 {lazy_stats['top_items']} 项")


if __name__ == "__main__":
    main()
