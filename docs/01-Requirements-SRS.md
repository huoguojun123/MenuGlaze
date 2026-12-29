# MenuGlaze 需求规格说明书（SRS）

- **版本**：v0.2（懒加载秒弹 + 美化分组）
- **状态**：已实现并验证
- **目标平台**：Windows 10 22H2 x64（首选验证平台），Windows 11 经典右键链路兼容设计
- **代码仓库**：https://github.com/huoguojun123/MenuGlaze

## 1. 背景与 v0.1 → v0.2 演进原因

Windows 原生右键菜单随着软件安装不断膨胀，每次右键都会触发大量第三方 Shell Extension 初始化，导致菜单弹出卡顿（尤其是冷启动时 DLL 读盘与杀软扫描叠加）。

MenuGlaze 的定位是原生右键菜单的「整理器与加速器」。**v0.1 的教训**必须明确记录：
- v0.1 在 `WM_INITMENUPOPUP` 阶段对原生 `HMENU` 做事后移动分组。此时 Explorer 已经把全部第三方 `ContextMenuHandlers` 的 DLL 加载进内存并串行执行完 `QueryContextMenu`。
- 实测用户反馈：「好丑啊，而且一点也不快，尤其是冷启。」事后重排只优化了「摆盘」，完全没有减少首屏加载开销；纯文字分组硬塞索引 0 也不美观。

**v0.2 的核心转向**：在 Explorer 加载扩展**之前**通过 HKCU `Blocked` 跳过慢/杂第三方扩展的首屏加载，改为 MenuGlaze 带图标分组占位，用户悬停展开分组时才现场加载对应扩展（懒加载）。

## 2. 核心设计铁律

1. **首屏提速必须真实发生在 DLL 加载阶段**：被收纳的第三方 COM 扩展首屏不得被 Explorer 加载执行，而不只是显示后挪位置。
2. **原生条目零丢失**：
   - 未被 Blocked 的原生项与第三方项完全不动，命令仍由 Explorer 原生执行。
   - 被 Blocked 的项在当前场景要么进入对应懒加载分组，要么（因 `types`/`exts`/`mode` 场景条件未命中分组规则时）由 MenuGlaze **同步补回顶层**；唯一例外是规则显式 `action = "block"` 且命中当前场景。
3. **Shift 逃生舱始终可用**：按住 `Shift` 右键（或 `CMF_EXTENDEDVERBS`）时，MenuGlaze 不建懒加载分组，把全部被 Blocked 跳过的扩展同步加载回顶层，包括 `action = "block"` 的项。
4. **只写 HKCU、可逆卸载、零误删**：
   - 不写 `HKLM`，不需要 UAC 提权。
   - MenuGlaze 用独立账本记录自己写入的 `Blocked` CLSID，卸载时**只删自己写的值**，用户原有 `Blocked` 值绝不删除。
   - 兼任非右键壳职责（图标角标 `ShellIconOverlayIdentifiers`、CopyHook 拷贝钩子）的 CLSID 不得写入 `Blocked`，防止误伤云盘同步状态图标等功能。

## 3. 用户与典型场景

- **场景 A（普通文件右键）**：右键 `.zip` 文件，Explorer 秒弹原生菜单（7-Zip、Bandizip、百度网盘、夸克等已被跳过加载），「打开」下方独立成块显示带图标的「压缩与解压」「网盘与分享」分组。
- **场景 B（按需展开）**：鼠标悬停「压缩与解压」，子菜单在首次展开时现场加载 7-Zip（含 CRC/SHA 深层子菜单）与 Bandizip 条目，点击后正常执行对应功能。
- **场景 C（Shift 找全部）**：按住 `Shift` 右键时顶层直接列出所有被跳过的扩展项（Bandizip、7-Zip、夸克、百度网盘等）以及任何 `block` 项。
- **场景 D（自定义收纳）**：用户在 `menuglaze.toml` 把 `7-Zip` 改为 `action = "keep"`（或新增分组收纳 FormatFactory 等慢扩展），执行 `cmenu sync --restart-explorer` 后生效。

## 4. 功能需求（Functional Requirements）

### FR-1 总开关与懒加载开关
- `[general] enabled`（默认 `true`）与 `[lazy] enabled`（默认 `true`）。任一为 `false` 时：
  - MenuGlaze 的 `QueryContextMenu` 插入 0 项、返回偏移 0，完全透传；
  - `desired_blocked_clsids` 返回空集，`cmenu sync` 会清除 MenuGlaze 托管的 `Blocked` 项。

### FR-2 分组定义与视觉布局
- `[[groups]]` 字段：
  - `id: string`：非空且唯一。
  - `title: string`：显示标题，非空。
  - `parent: Option<string>`：父分组 `id`，支持多级嵌套；配置校验保证 `parent` 存在且无自引用、无环。
  - `position: "top" | "after_open" | "bottom"`（serde `snake_case`），默认 `"after_open"`：
    - `after_open`：找到菜单默认项（`MFS_DEFAULT`，通常即「打开」；无则索引 0）并跳过紧随其后的分隔线，插入分组块；分组块上下各保证一条干净分隔线（已有分隔线不重复添加）。
    - `top`：索引 0 处插入分组块（后面加分隔线）。`bottom`：菜单末尾插入分组块。
  - `icon: Option<string>`：支持内置别名（`archive`、`cloud`、`folder`、`folder_open`、`link`、`tools`、`share`、`internet`、`package`）、`"stock:N"`（系统 `SHSTOCKICONID` 编号）或外部图标路径（支持 `"文件.ico"` 与 `"程序.exe,索引"`）。
  - 图标通过 `SHGetStockIconInfo` / `ExtractIconExW` 取 `HICON`，绘制进 32bpp top-down `HBITMAP`（透明通道正常），以 `MIIM_BITMAP` 设置到分组项 `hbmpItem`，句柄进程内缓存不泄漏。
- 分组项 `wID = 0` 且 `hSubMenu != NULL`（子菜单容器项不占命令 ID），并带 `dwItemData = MG_GROUP_MAGIC` 标记以便幂等清理。
- 空分组裁剪：分组只有存在匹配 handler 或存在存活子孙分组时才显示；分组顺序在同 `position` 内保持配置声明顺序。
- 顶层视觉整理：插入分组后合并顶层相邻的连续 `MFT_SEPARATOR`（绝不删除真实菜单项）。

### FR-3 Handler 收纳规则 `[[handlers]]`
- 匹配对象：`ContextMenuHandlers` 注册子键名（如 `7-Zip`、`AABdzCtx`、`YunShellExt`）或 CLSID 字符串（大小写不敏感，支持 `|` 多模式与 `*` 通配符）。
- 规则字段：`match`（必填非空）、`action`（`"group"` 默认 / `"keep"` / `"block"`）、`group`（`group` 动作必填且存在；`keep`/`block` 不得设置）、`types`、`exts`、`ext_match`（`any`/`all`）、`mode`（`any`/`single`/`multiple`）。
- 规则匹配「先命中先赢」：
  - 全局 `desired_blocked_clsids` 只按名称/CLSID 规则命中决定（`group` 和 `block` 加入，`keep` 阻断后续规则并排除），与场景无关——因为 `Blocked` 是全局键值。
  - 场景内归属 `plan_lazy` 结合 `types`/`exts`/`mode` 决定进哪个分组。
- **零丢失 `top_level_fallback`**：若某候选 handler 会被全局 `Blocked` 跳过（按名称命中了 `group`/`block` 规则），但在当前场景没有命中 `group` 规则，则放入 `top_level_fallback` 在 `QueryContextMenu` 阶段同步加载并插入顶层（不静默丢失）。`action = "block"` 且命中当前场景的项才允许不显示（Shift 下仍恢复）。

### FR-4 悬停懒加载
- 分组子菜单在首屏 `QueryContextMenu` 结束后保持**空菜单**（不预加载任何被收纳扩展）。
- 会话期 `WH_CALLWNDPROC` 钩子监听 `WM_INITMENUPOPUP`：当消息目标 `hMenu` 属于当前会话某个未加载分组子菜单时，**先置 `loaded = true` 防重入**，再依次 `CoCreateInstance` + `IShellExtInit::Initialize` + `IContextMenu::QueryContextMenu` 该分组的所有 handler，把返回的子项插入该分组 `HMENU`。
- 懒加载子菜单填充完成后清理其子菜单内的首、尾及连续冗余分隔线。
- 同一分组在同一次菜单会话中只填充一次；`IContextMenu` COM 引用在会话期间常驻保活，保证子菜单与命令执行有效。

### FR-5 命令 ID 预留与转发
- MenuGlaze `QueryContextMenu` 返回非零命令 ID 偏移 `reserved = 已分配槽位数 × per_span`，使 Explorer 把这段偏移区间内的命令路由给 MenuGlaze。
- 每个 handler 分配固定 `slot`，其命令区间对应传给它的 `idcmdfirst + slot*per_span` 起始 ID；`per_span` 在可用区间不足时自适应收缩（下限 128）。
- 收到 `InvokeCommand` 时：按 `lpVerb` 数值偏移（高字为 0 的数字 verb）定位 `slot` 和局部偏移 `local = offset % per_span`，复制 `CMINVOKECOMMANDINFO`、清除 `CMIC_MASK_UNICODE`，以 `lpVerb = local` 转发给对应 handler。
- `GetCommandString` 按同样规则转发；实现 `IContextMenu2::HandleMenuMsg` 与 `IContextMenu3::HandleMenuMsg2` 向当前已实例化的 handler 转发自绘消息（`HandleMenuMsg2` 无人处理时返回 `E_NOTIMPL` 以便系统回退到 `IContextMenu2`）。

### FR-6 Shift 全量还原
- `[general] bypass_on_shift`（默认 `true`）。物理 `Shift` 键按下（`GetKeyState(VK_SHIFT)` 高位）或 `uflags` 含 `CMF_EXTENDEDVERBS` 时进入 Shift 分支。
- Shift 分支同步加载 `desired_blocked_clsids` 中的所有 CLSID，从 `indexmenu` 起插入顶层 `hmenu`，预留对应命令区间并支持 `InvokeCommand` 转发。
- **已知语义差异（诚实记录）**：由于这些 CLSID 已被写入全局 `Blocked`，Explorer 自身不会加载它们，因此 Shift 下的条目由 MenuGlaze 代插到 `indexmenu` 位置（MenuGlaze 所在槽位），而非逐像素还原它们原先在原生列表中的槽位。菜单文字与功能保持一致。

### FR-7 Blocked 托管同步与 CLI 工作流
- `cmenu install`：注册 COM 与 `ContextMenuHandlers`（`HKCU\Software\Classes` 下 `*`、`Directory`、`Directory\Background`、`Drive` 及 CLSID `InProcServer32`），生成默认配置（若不存在），计算 `desired_blocked_clsids` 并差量同步到 HKCU `Blocked`。
- `cmenu sync [--config <路径>] [--restart-explorer]`：重新扫描配置与注册表，差量同步 `Blocked`。
- `cmenu uninstall [--restart-explorer]`：调用 `unregister()`，删除 MenuGlaze 自己的 `HKCU` CLSID 与 `ContextMenuHandlers` 键，并通过 `clear_managed_blocked()` 清除账本内的全部 `Blocked` 值与 `HKCU\Software\MenuGlaze` 下的账本值。
- `DllUnregisterServer` 复用 `registry::unregister()`，因此 `regsvr32 /u` 同样清理托管 `Blocked`。
- `cmenu status` 显示注册项状态、配置 `lazy.enabled` 及当前托管 `Blocked` CLSID 列表；`cmenu check` 校验 TOML 配置合法性。

### FR-8 配置加载与生效时机
- 配置文件查找顺序：`MENU_GLAZE_CONFIG` 环境变量 → 已注册 DLL 同目录 `menuglaze.toml`（或进程模块目录）→ `%APPDATA%\MenuGlaze\menuglaze.toml`。
- 基于 `mtime + size` 缓存 `Arc<Config>`，未修改时每次右键仅一次 `GetFileAttributesExW` 系统调用。配置解析/校验失败时返回 `None` 并缓存失败状态，本次菜单原生透传。
- `Blocked` 在 `shell32` 进程内缓存：凡导致 `desired_blocked_clsids` 集合变化的操作需重启 Explorer 生效；纯分组 `title`/`icon`/`position` 变化下次右键即生效。

## 5. 非功能需求（Non-Functional Requirements）

- **NFR-1 性能**：懒加载开启后首屏第三方被收纳扩展 `CoCreateInstance` 与 `QueryContextMenu` 零执行；热路径不解析 TOML。Release 开启 LTO 与符号剥离，DLL 体积目标 < 2 MB（实测约 1.8 MB）。
- **NFR-2 隔离与无副作用**：只整理通过我们自己的 `IContextMenu::QueryContextMenu` 登记过的顶层 `HMENU` 及自建分组子菜单。不触碰 Explorer 视图菜单、任务栏窗口，不与 DeskGlaze / Arke 冲突。所有 COM 与 Blocked 写入均在 `HKCU`，不碰 `HKLM`。
- **NFR-3 无注入新进程、无 C 依赖**：不向其他进程注入 DLL，不使用 C/C++ 库（不依赖 MSVC CRT），纯 Rust `windows` crate 静态链接编译。
- **NFR-4 资源与崩溃安全**：钩子必须配对释放（菜单关闭 `WM_MENUSELECT` lParam==0、180s 超时、下次 `QueryContextMenu` 三重清理）。钩子回调外层包 `catch_unwind`（release 保持 `panic="unwind"`）；外部 COM 调用一律在 `RefCell` 借用释放后执行。`HMENU` 删除/摘除严格遵循 `DestroyMenu` / `RemoveMenu` 所有权语义，零泄漏、零二次销毁。

## 6. 非目标（v0.2 明确不做）

1. 不做图形界面（GUI）拖拽编辑器（列入后续版本规划，可复用 `menuglaze-core` 配置与规划引擎）。
2. 不自绘菜单皮肤、不修改系统菜单圆角/主题色（保持原生 Windows 视觉一致性）。
3. 不接管 Arke 文件管理器内部自绘右键，不接管 DeskGlaze 顶栏/任务栏右键。
4. 不修改静态 `shell\...` 注册表动词条目（如部分软件的静态「上传到网盘」入口），也不调整第三方扩展内部二级子菜单的内部结构。

## 7. 验收标准（已在 v0.2 自动化测试中执行）

1. `cargo test --workspace`（24 个测试）与 `cargo clippy --workspace --all-targets -- -D warnings` 全绿。
2. `scripts/com_smoke.py`：合成菜单上 `QueryContextMenu` 插入分组、原模拟 ID（100/200/300/400）一个不丢、真实弹出与 Esc 关闭正常。
3. `scripts/real_menu_e2e.py`（真实 Shell `IContextMenu` + 本机 7-Zip/Bandizip/网盘/夸克）：
   - Blocked 生效的新进程首屏菜单不含 7-Zip/Bandizip 顶层项；
   - MenuGlaze 插入带非空 `hbmpItem` 的分组项，位于索引 > 0（不抢「打开」），展开前子菜单项数为 0；
   - 触发 `WM_INITMENUPOPUP` 后子菜单加载出真实 7-Zip、Bandizip 与网盘条目，命令 ID 落在预留区间；
   - `GetCommandString` 能经 MenuGlaze 路由从第三方 handler 取回真实动词（如 `SevenZipOpen`）；
   - 物理按住 Shift 时无分组、被跳过的扩展补回顶层；
   - `cmenu uninstall` 后 `Blocked` 精确回到用户原有集合（零误删），再 `install` 恢复原托管集合。
4. `scripts/bench_first_screen.py`：给出懒加载开启与传统全量同步首屏耗时对比，且测试结束 `Blocked` 精确恢复。
