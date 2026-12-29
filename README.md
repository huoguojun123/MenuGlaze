# MenuGlaze

**保留原生条目，首屏秒弹、按需加载的轻量 Windows 右键菜单加速器。**
*Native items, lazy-loaded speed. Skip slow third-party shell extensions on first paint, load them on hover.*

> 当前版本：**v0.2 懒加载秒弹 + 美化分组**（纯 Rust、HKCU 免管理员、完整可逆卸载）。
> 文档：[需求规格 SRS](docs/01-Requirements-SRS.md) · [系统架构与详细设计](docs/02-Architecture-Design.md)

## 为什么 v0.2 更快（以及和 v0.1 的区别）

v0.1 在 `WM_INITMENUPOPUP` 阶段对已经构建好的原生菜单做分组整理——那时 Explorer **早已把所有第三方 COM 右键扩展 DLL 加载进内存并跑完 `QueryContextMenu`**，所以冷启动一点也不快。

v0.2 改为**提前减负 + 悬停懒加载**：

1. **首屏跳过慢扩展加载**：`cmenu install` / `cmenu sync` 把命中规则的第三方 `ContextMenuHandlers` 的 CLSID 写入 **`HKCU\Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked`**。资源管理器首屏构建菜单时直接跳过这些 CLSID，**不加载它们的 DLL、不执行它们的 `QueryContextMenu`**。
2. **原生核心项不动 + 带图标分组**：MenuGlaze 在 `QueryContextMenu` 阶段插入带图标（`hbmpItem`）的分组项，默认放在 `after_open`（「打开」项下方独立成块，上下干净分隔线，不抢「打开」位置），支持多级嵌套（`parent`）。
3. **鼠标展开分组时才现场加载**：悬停展开分组子菜单触发 `WM_INITMENUPOPUP` 时，MenuGlaze 才现场 `CoCreateInstance` + `Initialize` + `QueryContextMenu` 对应第三方扩展，把真实条目填进该分组子菜单（只加载这一次）。
4. **点击后命令照样正确执行**：MenuGlaze 通过命令 ID 区间预留把懒加载条目的点击、`GetCommandString`、自绘消息（`IContextMenu2/3`）精确路由回原扩展。

## 设计原则

1. **零丢失兜底**：凡被加入 `Blocked` 的扩展，在当前场景要么进懒加载分组，要么（若规则限制了 `types` 等场景条件而未进分组）**同步补回顶层**，绝不凭空消失。仅显式 `action = "block"` 命中的项在日常模式下隐藏（Shift 仍可见）。
2. **Shift 逃生舱**：按住 `Shift` 右键时不建懒加载分组，MenuGlaze 把所有被 Blocked 跳过的扩展同步加载并插回顶层，日常隐藏项也能找到。
3. **只动 HKCU、可精确还原**：不写 `HKLM`、不需要管理员、不写 C 盘。MenuGlaze 在 `HKCU\Software\MenuGlaze` 用账本记录自己写入的 `Blocked` 值，卸载时**只删账本里的值**，用户原有的 `Blocked` 值一个不动。
4. **不碰兼任其他角色的 CLSID**：若某 CLSID 同时承担 OneDrive/网盘**图标角标**、拷贝钩子（CopyHook）等职责，同步时会自动跳过该 CLSID，绝不为了右键加速弄坏云同步状态图标。

## 实测参考（本机热磁盘缓存，10 个全新进程取中位数）

| 模式 | 原生首屏 `QueryContextMenu` 耗时中位数 | 首屏顶层项数 |
| --- | --- | --- |
| 传统全量同步（未跳过第三方扩展） | 339.6 ms | 39 |
| MenuGlaze v0.2 默认配置（收纳 6 个扩展） | 264.5 ms | 33 |

- 首屏 `QueryContextMenu` 耗时减少约 **22%**（热缓存下约省 75 ms；真冷启动包含磁盘读 DLL 与杀软扫描时收益更大）。
- 默认收纳的 6 个 CLSID 对应 7-Zip、Bandizip、夸克、百度网盘（YunShellExt）、轻网盘/分享等；展开分组时现场加载实测约 **15 ms** 即出 7-Zip + Bandizip 完整菜单。
- 你可以把更多慢扩展通过一条 `[[handlers]]` 规则收进分组，首屏提速会更明显。

## 构建（无需 Visual Studio）

项目使用纯 Rust `x86_64-pc-windows-gnu` 工具链与 `rust-lld` 链接器。
提示：`windows` crate 的 `raw-dylib` 在此目标下需要 PATH 中可找到 `dlltool.exe` 及 GNU `as.exe`（例如 MSYS2 `mingw-w64-binutils` 加入 PATH）。

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release
```

产物位于 `target/x86_64-pc-windows-gnu/release/`：
- `menuglaze_shell.dll`（部署时命名为 `menuglaze-shell.dll`）
- `cmenu.exe`：安装/卸载/同步 Blocked/状态检查命令行工具

## 安装、使用与还原（HKCU 免管理员）

```bash
# 1. 安装：复制 DLL、生成默认 menuglaze.toml、写 HKCU 注册并自动同步 Blocked
./cmenu.exe install --dir "D:\Apps\MenuGlaze" --restart-explorer

# 2. 查看状态（含托管的 Blocked CLSID 列表）
./cmenu.exe status

# 3. 修改了会改变 Blocked 名单的规则后，同步并重启 Explorer 使其生效
./cmenu.exe sync --restart-explorer

# 4. 随时查看全部扩展项（含日常隐藏项）：按住 Shift 右键

# 5. 彻底卸载：移除 HKCU 注册项，并精确清除 MenuGlaze 写入的全部 Blocked 值
./cmenu.exe uninstall --restart-explorer
```

> **生效时机注意**：Windows `shell32` 会缓存 `Blocked` 列表。
> - **改了分组标题、图标、位置（`position`/`icon`/`title`）**：保存 `menuglaze.toml` 后**下次右键立即生效**，无需重启。
> - **改了哪些扩展进 `Blocked`（增删 `[[handlers]]` 的 `group`/`block`/`keep`）**：执行 `cmenu sync --restart-explorer` 后生效。

## 配置文件（`menuglaze.toml`）

```toml
[general]
enabled = true
bypass_on_shift = true   # Shift 右键全量还原被跳过的扩展

[lazy]
enabled = true           # false 则 MenuGlaze 完全透传，不插分组

[[groups]]
id = "compress"
title = "压缩与解压"
icon = "archive"         # 内置名 archive/cloud/folder/link/tools/share/internet/package，
                         # 或 "stock:105"，或图标文件路径 "C:\\icons\\zip.ico"
position = "after_open"  # "top" | "after_open"（默认） | "bottom"
# parent = "parent_id"   # 可选：多级嵌套分组

[[handlers]]
match = "7-Zip|WinRAR|Bandizip|AABdzCtx"   # 匹配 ContextMenuHandlers 注册子键名或 CLSID
group = "compress"
action = "group"         # "group"（默认）| "keep"（保持原生加载不收纳）| "block"（日常隐藏）
types = ["file"]         # 可选场景限制：file / dir / back / drive；另有 exts、mode

# 想让某个扩展保留在顶层原位不收纳？在前面加一条 action = "keep"（先命中先赢）：
# [[handlers]]
# match = "7-Zip"
# action = "keep"
```

## 测试与基准

- Rust 单元与集成测试：`cargo test --workspace`（24 个测试）
- Clippy 严格检查：`cargo clippy --workspace --all-targets -- -D warnings`
- COM 冒烟测试（已安装状态下）：`python scripts/com_smoke.py`
- 真实 Shell 菜单 v0.2 端到端测试（懒加载、图标、命令转发、Shift 还原、Blocked 卸载精确还原 + 截屏）：`python scripts/real_menu_e2e.py`
- 各第三方扩展独立进程冷启耗时排行：`python scripts/bench_coldstart.py`
- 首屏 `QueryContextMenu` 懒加载 vs 传统全量对比基准：`python scripts/bench_first_screen.py`

## 开源协议

[MIT](LICENSE)
