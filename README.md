# MenuGlaze

**保留原生条目、默认极简首屏、统一可视化管理、深浅色双适配的 Windows 右键菜单加速器。**
*Native items preserved, minimal first screen, unified GUI control, dark/light adaptive icons.*

> 当前版本：**v1.0 原生设置中心（egui）+ 统一右键项清单 + 默认极简 + 深浅色适配**（纯 Rust、HKCU 免管理员、完整可逆卸载）。
> 文档：[需求规格 SRS](docs/01-Requirements-SRS.md) · [系统架构与详细设计](docs/02-Architecture-Design.md)

## v1.0 新特性：设置中心、统一管控、默认极简、深浅色双修

1. **原生图形设置中心（纯 Rust `egui`，无 C/C++ 依赖、无需 Electron/WebView2）**：
   - 三个标签页：**右键项管理**、**分组与布局**、**通用与生效**。
   - 启动自动扫描本机 **33 个第三方 COM 扩展 + 系统内置项 + 静态菜单项**（独立实例化每个 handler 探测真实菜单文字与子菜单图标，如自动把 `AABdzCtx` 显示为 `Bandizip`、`YunShellExt` 显示为 `上传到百度网盘`；61/61 项均有图标）。
   - 每一项右侧下拉框直接选归宿：**顶层显示 / 分组：某组 / 不显示（Shift 找回）**，无需手改 TOML。
   - 右侧**首屏实时预览**（可切换深色菜单 / 浅色菜单，点击分组可展开看成员），改设置马上看到首屏效果；未应用修改不影响磁盘配置。
   - 支持编辑分组名称/图标、上移下移、新增/删除分组、一键「套用默认极简分组」「完全恢复出厂」「停用整理并恢复原生菜单」。
   - 点击「应用更改」自动备份原配置（`.toml.gui-bak`），写 TOML、差量同步 HKCU `Blocked`；仅当 `Blocked` 集合真的变化时才按需安全重启 Explorer。

2. **统一管控，不按文件类型建独立配置**：
   - 一份统一清单、一套统一规则，跨软件、跨文件/文件夹右键共用。
   - 唯一标识 `uid` 规则：第三方 COM 扩展为 `handler:{大写花括号CLSID}`；系统内置项为稳定的 `sys:*`（如 `sys:open`、`sys:25` 剪切、`sys:18` 删除、`sys:20` 属性、`sys:17` 创建快捷方式、`sys:29` 还原以前的版本），其余静态项为规范化标题 `title:...`。
   - 优先级：**`[entries]` 用户在 GUI 里的显式选择 > `[[handlers]]` / `[[rules]]` 规则 > `[minimal]` 极简默认策略**。

3. **默认最小化显示（首屏极短干净）**：
   - **核心系统项留顶层**：`打开`（或默认项）、`打开方式`、`剪切`、`复制`、`删除`、`属性`。
   - **非核心系统项也可收编**：`创建快捷方式`、`重命名`、`还原以前的版本`、`复制到文件夹`、`移动到文件夹`、`发送到` 等默认自动收进「系统选项」折叠组（每项也可在 GUI 里改成顶层、换组或日常隐藏）。
   - 第三方扩展与静态杂项自动建议归类到 `压缩与解压`、`网盘与同步`、`分享与互传`、`实用工具`、`安全与解锁`，其余进「更多工具」；用户随时改选。空分组自动隐藏。

4. **分组不变灰 + 首屏不穿插**：
   - 根因修复：v0.3 分组项 `wID = 0` 会被 Explorer `CDefContextMenu` 当作无效项画成灰字灰图标。v1.0 在所有懒加载 handler 槽位区间之后为每个分组分配**连续唯一非零 `wID`**，且其对应命令偏移在 `route_command_offset` 里安全返回 `E_INVALIDARG`，点击分组绝不误路由给第三方 handler。
   - 首帧前重排（`reorder_root_blocks`）：所有保留在顶层的原生项按原相对顺序聚成第一块，随后一条干净分隔线，再是所有存活分组按配置顺序连续排列（`position = "bottom"` 的组排分组段末尾），分组绝不再穿插在「打开」和「剪切」之间。

5. **深浅两色图标适配**：
   - 读取系统主题 `HKCU\...\Themes\Personalize\AppsUseLightTheme`，自动切换两套 Apple Dark / Light 配色：深色下高亮蓝 `#0A84FF`、亮绿 `#30D158`、浅银灰滑杆、靛蓝四宫格；浅色下用经典高对比 Apple 蓝 `#007AFF` 等。
   - 分组图标缓存键带 `|light={is_light}`，系统切主题后不会串色；`archive` 重绘为折角文档 + 拉链齿造型（不再是垃圾桶既视感），新增 `folder`、`more` 图标。GUI 预览切换深/浅菜单时用 `menu_icon_for_theme(spec, !dark)` 同步切换色板。

## 效果预览

| 原生设置中心（深色界面 + 深色菜单实时预览，首屏 6 核心项 + 7 折叠组） | 浅色菜单预览（分组图标自动切换浅色色板） |
| --- | --- |
| ![MenuGlaze v1.0 设置中心](docs/images/v1-settings-center.png) | ![浅色菜单预览](docs/images/v1-settings-light-preview.png) |

真实 Windows 右键菜单首屏效果（核心系统项置顶，分组黑字亮图标不灰）：

![真实右键菜单首屏](docs/images/v1-real-context-menu.png)

## 为什么更快：Blocked 跳过首屏加载 + 悬停懒加载

MenuGlaze 不靠「先全量加载再挪位置」（那样一点也不快），而是**在 Explorer 加载第三方扩展之前减负**：

1. **首屏跳过慢扩展加载**：`cmenu install` / `cmenu sync` / GUI「应用更改」把收纳的第三方 `ContextMenuHandlers` 的 CLSID 写入 **`HKCU\Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked`**。Explorer 首屏构建菜单时直接跳过它们，不加载 DLL、不执行其 `QueryContextMenu`。
2. **核心原生项不动 + 带图标折叠分组**：MenuGlaze 在 `QueryContextMenu` 阶段插入带 `hbmpItem` 图标的分组占位；非核心系统项和静态杂项在首帧前（`WM_INITMENUPOPUP` 钩子）保留原 `wID` 原样搬入对应分组子菜单。
3. **悬停展开分组时才现场加载**：展开分组子菜单触发 `WM_INITMENUPOPUP` 时，才现场 `CoCreateInstance + Initialize + QueryContextMenu` 对应第三方扩展，把真实条目填进该分组。
4. **点击后命令照样正确执行**：通过预留命令 ID 区间把懒加载条目的点击、`GetCommandString`、`IContextMenu2/3` 自绘消息精确路由回原扩展；静态搬入项 `wID` 未变，直接由 Explorer 原生执行。

## 设计铁律

1. **Shift 逃生舱始终可用**：按住 `Shift` 右键（或 `CMF_EXTENDEDVERBS`）时不建分组、不搬动静态项，被 Blocked 跳过的扩展同步加载回顶层，`hide`/`block` 的日常隐藏项也全部恢复。
2. **只动 HKCU、可精确还原**：不写 `HKLM`、不需要管理员。账本 `HKCU\Software\MenuGlaze\ManagedBlocked` 记录自己写入的值，`uninstall` 或「恢复原生菜单」只删账本内的值，用户原有 `Blocked` 一个不动。
3. **保护共享壳组件**：兼任 `ShellIconOverlayIdentifiers`（图标角标）或 `CopyHookHandlers`（拷贝钩子）的 CLSID 自动跳过 `Blocked`、不进懒加载，绝不弄坏云盘同步角标。
4. **未 Blocked 的顶层 Keep 扩展不被误搬**：对于显式设为顶层 `keep` 的第三方 handler，其原生菜单文字通过 `protect_pats` 保护，避免被极简兜底塞进「更多工具」造成重复。

## 实测参考

- 首屏 `QueryContextMenu` 耗时中位数（10 个全新进程、热磁盘缓存）：传统全量 **335.6 ms** → MenuGlaze **263.5 ms**（约省 **21.5%**；冷启动省去第三方 DLL 读盘与杀软扫描收益更明显）。
- v1.0 默认极简首屏实测（`.zip` 样本，真实 Shell 菜单 E2E）：
  - 顶层固定为 `打开 / 打开方式 / 剪切 / 复制 / 删除 / 属性` 6 项核心 → 分隔线 → 7 个连续折叠分组；
  - 分组 `wID` 全非零且唯一（如 `27648..27654`），`fState` 启用不灰、`hbmpItem` 图标全部非空；
  - 非核心系统项（创建快捷方式、发送到、复制/移动到文件夹等）原 `wID` 保留进「系统选项」；
  - 展开压缩分组约 25 ms 懒加载出 Bandizip、7-Zip；Shift 右键一键还原全量原生菜单。

## 构建（无需 Visual Studio）

项目使用纯 Rust `x86_64-pc-windows-gnu` 工具链与 `rust-lld` 链接器。
提示：`windows` crate 的 `raw-dylib` 在此目标下需要 PATH 中可找到 `dlltool.exe` 及 GNU `as.exe`。

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release --workspace
```

产物位于 `target/x86_64-pc-windows-gnu/release/`：
- `menuglaze_shell.dll`（部署时命名为 `menuglaze-shell.dll`）：Shell 扩展核心
- `menuglaze-settings.exe`：纯 Rust 原生图形设置中心
- `cmenu.exe`：安装 / 卸载 / 同步 Blocked / 打开设置中心命令行工具

## 安装、日常使用与还原

```bash
# 1. 安装：复制 DLL 与 GUI、生成默认极简 menuglaze.toml、写 HKCU 注册并自动同步 Blocked
./cmenu.exe install --dir "D://Apps//MenuGlaze" --restart-explorer

# 2. 打开图形设置中心（三种方式任选其一）：
#    - 双击桌面自动创建的「MenuGlaze 设置.lnk」快捷方式
#    - 直接运行安装目录下的 menuglaze-settings.exe
#    - 命令行执行：
./cmenu.exe settings

# 3. 在 GUI 中逐项选择 顶层显示 / 分组 / 不显示，点「应用更改」即可
#    - 只改顶层/分组/隐藏（不涉及新的 COM Blocked 增删）时下次右键立即生效
#    - 若第三方扩展的 Blocked 集合发生变化，GUI 会自动同步并按设置安全重启 Explorer

# 4. 查看全部原生项与隐藏项：按住 Shift 右键

# 5. 彻底卸载：移除 HKCU 注册项并精确清除 MenuGlaze 写入的全部 Blocked 值
./cmenu.exe uninstall --restart-explorer
```

## 配置文件（`menuglaze.toml` 与 GUI 的关系）

GUI 读写的就是同一份 `menuglaze.toml`。手动编辑同样支持（保存即热加载，涉及 `Blocked` 变化需 `cmenu sync --restart-explorer`）：

```toml
[general]
enabled = true
bypass_on_shift = true   # Shift 右键完全绕过，恢复原生全量菜单

[lazy]
enabled = true

[minimal]
enabled = true           # 默认极简：核心系统项留顶层，其余自动归类进折叠组
system_group = "system"  # 非核心系统项默认归宿分组 id
other_group = "more"     # 其余未命中语义分组的项默认归宿分组 id
auto_classify = true     # 自动按关键字建议归类（仍可被 entries 覆盖）

[[groups]]
id = "compress"
title = "压缩与解压"
icon = "archive"         # archive / cloud / share / shield / tools / folder / more
position = "after_open"  # "top" | "after_open" | "bottom"（重排时分组段内 bottom 排最后）

# ---- 用户在 GUI 中的逐项选择（显式 entries 优先级最高）----
[entries."sys:17"]       # 创建快捷方式
action = "group"
group = "system"

[entries."sys:29"]       # 还原以前的版本：日常隐藏（Shift 右键仍显示）
action = "hide"

[entries."handler:{23170F69-40C1-278A-1000-000100020000}"]  # 7-Zip COM 扩展
action = "group"
group = "compress"
# 也可 action = "top"（保持原生顶层显示，不进 Blocked）或改到任意 group
```

> **生效时机**：分组标题/图标/顺序、`[entries]`、`[minimal]`、`[[rules]]` 改动保存后下次右键即生效；只有导致 HKCU `Blocked` 集合变化的改动（把某个 COM 扩展在 `top` 和 `group`/`hide` 之间切换）才需要重启 Explorer，GUI 会自动处理。

## 测试与基准

- Rust 单元与集成测试：`cargo test --workspace`（配置与 `entries` 校验、`plan_root_decision` 极简策略与覆盖、handler Blocked 策略、SDF 图标深浅双色像素、根菜单块重排与 `wID` 保留、wID=83 在 `.lnk` 上被复用不误判等）
- Clippy 严格检查：`cargo clippy --workspace --all-targets -- -D warnings`
- COM 冒烟测试：`python scripts/com_smoke.py`
- 真实 Shell 菜单 v1.0 端到端测试（分组非零 `wID` 不灰、核心置顶、非核心系统项收纳、懒加载与 `GetCommandString` 转发、分组偏移 `E_INVALIDARG` 安全兜底、`.lnk` 软件右键、Shift 全量恢复、Blocked 卸载精确还原 + 5 张真实菜单截图）：`python scripts/real_menu_e2e.py`
- 冷启排行与首屏对比：`python scripts/bench_coldstart.py`、`python scripts/bench_first_screen.py`

## 开源协议

[MIT](LICENSE)
