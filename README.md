# MenuGlaze

**保留原生条目，首屏秒弹、按需加载、自适应语义分组的轻量 Windows 右键菜单加速器。**
*Native items, lazy-loaded speed, semantic grouping & Apple-style SF icons.*

> 当前版本：**v0.3 自适应分类 + 细致排版 + Apple 风线性图标**（纯 Rust、HKCU 免管理员、完整可逆卸载）。
> 文档：[需求规格 SRS](docs/01-Requirements-SRS.md) · [系统架构与详细设计](docs/02-Architecture-Design.md)

## v0.3 新特性：自适应分类、首帧零闪烁排版、SF Symbols 风图标

在 v0.2 懒加载秒弹的基础上，v0.3 把「剩下的静态杂项」也收拾干净，并把视觉往 macOS 方向打磨：

1. **两层规则分工，真正的自适应分类**：
   - `[[handlers]]` 管 **COM `ContextMenuHandlers`**：加入 `HKCU Blocked` 跳过首屏 DLL 加载，悬停分组时才懒加载。
   - `[[rules]]` 管 **根菜单上的静态菜单项**（如 `上传到夸克网盘`、`使用 ToDesk 快传文件`、`使用微信输入法隔空传送` 这类静态 `shell` 动词，`Blocked` 管不到它们）：在**菜单首帧弹出前**按标题（支持 `*` 通配、场景 `types`/`exts`/`mode`）原样搬入对应分组，**完整保留原命令 `wID`、图标和子菜单**，点击后仍由 Explorer 原生执行！
2. **按作用域自适应，不跨场景乱塞**：`Directory` 专用 handler（如轻网盘、小米互传）只在文件夹右键时归组，文件右键不会误收；桌面背景右键不匹配任何分组时自动全部隐藏，**背景菜单 100% 原生**。
3. **空组自动裁剪、首帧前零闪烁整理**：在根菜单第一次 `WM_INITMENUPOPUP`（`WH_CALLWNDPROC` 钩子先于菜单窗口过程执行）时完成搬动与自底向上空组裁剪——既无静态归入项又无待懒加载项的分组直接消失，绝不留空壳。分隔线自动去重、去首尾孤立线。
4. **Apple SF Symbols 风格自绘矢量图标**：纯 Rust 距离场（SDF）+ 8×8 超采样抗锯齿绘制，预乘 alpha 32bpp 位图，圆头细线、干净配色，替换掉老气的系统黄色压缩包和地球图标。内置 5 款：
   - `archive`（归档盒·Apple 蓝 `#007AFF`）、`cloud`（云朵·蓝）、`share`（方框分享箭头·蓝）、`shield`（盾牌对勾·绿 `#34C759`）、`tools`（三滑杆·石板灰）。仍兼容 `stock:N` 和外部 `.ico/.exe` 图标路径。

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

| 模式 | 首屏 `QueryContextMenu` 耗时中位数 | 顶层菜单项数 |
| --- | --- | --- |
| 传统全量同步（未跳过第三方扩展） | 335.6 ms | 42 |
| MenuGlaze v0.3（15 个 CLSID 被 Blocked 跳过加载） | 263.5 ms | 首屏构建 28 → **首帧整理后非分隔可见项约 19 项** |

- 首屏 `QueryContextMenu` 耗时减少约 **21.5%**（热缓存下约省 72 ms；冷启动省去第三方 DLL 读盘与杀软扫描，收益更明显）。
- 默认懒加载收纳 15 个 CLSID（7-Zip、Bandizip、夸克、百度网盘、格式工厂、QQ、火绒杀毒/解锁/粉碎、LockHunter 等）+ 静态标题归类（夸克上传、ToDesk 快传、微信隔空传送等）进 5 个语义分组：`压缩与解压`、`网盘与同步`、`分享与互传`、`安全与解锁`、`实用工具`。
- 展开压缩分组实测约 **14 ms** 懒加载出 Bandizip 与 7-Zip；点击静态搬入项与懒加载项的命令均已验证正常。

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
> - **改了分组标题、图标、位置（`position`/`icon`/`title`）或 `[[rules]]` 标题归类规则**：保存 `menuglaze.toml` 后**下次右键立即生效**，无需重启（`[[rules]]` 每次右键实时读取）。
> - **改了哪些 COM 扩展进 `Blocked`（增删 `[[handlers]]` 的 `group`/`block`/`keep`）**：执行 `cmenu sync --restart-explorer` 后生效。

## 配置文件（`menuglaze.toml`）

```toml
[general]
enabled = true
bypass_on_shift = true   # Shift 右键不建分组、不搬动静态项，全量还原

[lazy]
enabled = true           # false 则 MenuGlaze 完全透传，不插分组

[[groups]]
id = "compress"
title = "压缩与解压"
icon = "archive"         # SF 风线性图标：archive / cloud / share / shield / tools，
                         # 或 "stock:105" 系统图标编号，或外部路径 "C:\\icons\\zip.ico"
position = "after_open"  # "top" | "after_open"（默认） | "bottom"
# parent = "parent_id"   # 可选：多级嵌套分组；空分组自动隐藏

# ---- 管 COM ContextMenuHandlers（走 Blocked 懒加载）----
[[handlers]]
match = "7-Zip|WinRAR|Bandizip|AABdzCtx"   # 匹配注册子键名或 CLSID（支持 | 与 *）
group = "compress"
action = "group"         # "group"（默认）| "keep"（原生首屏保留）| "block"（日常隐藏）
# types / exts / mode 可选场景限制；注册作用域（如 Directory）也会自动匹配当前场景

# ---- 管根菜单上的静态菜单文字（首帧前原样搬入分组，保留原命令 ID 与图标）----
[[rules]]
match = "*上传到*网盘*|*上传至*网盘*"   # 匹配显示标题；不含 * 走子串包含，含 * 走通配
action = "move"          # "move"（默认，需写 group）| "hide"（日常隐藏，Shift 仍显示）
group = "cloud"
# 同样支持 types = ["file", "dir"]、exts = [".zip"]、mode = "single" 等条件；先命中先赢

# 示例：把开发工具静态入口收进一个自定义组
# [[groups]]
# id = "dev"
# title = "开发工具"
# icon = "tools"
# [[rules]]
# match = "*Sublime Text*|*Cursor*|*ChatGPT*"
# group = "dev"
```

## 测试与基准

- Rust 单元与集成测试：`cargo test --workspace`（含 SDF 图标抗锯齿/alpha 校验、根菜单搬动 `wID` 保留与空组裁剪、多场景自适应规划）
- Clippy 严格检查：`cargo clippy --workspace --all-targets -- -D warnings`
- COM 冒烟测试（已安装状态下）：`python scripts/com_smoke.py`
- 真实 Shell 菜单 v0.3 端到端测试（懒加载、苹果风图标、根菜单静态项归类保留原 `wID`、空组裁剪、命令转发、Shift 还原、Blocked 卸载精确还原 + PNG 截屏）：`python scripts/real_menu_e2e.py`
- 各第三方扩展独立进程冷启耗时排行：`python scripts/bench_coldstart.py`
- 首屏 `QueryContextMenu` 懒加载 vs 传统全量对比基准：`python scripts/bench_first_screen.py`

## 开源协议

[MIT](LICENSE)
