# MenuGlaze 需求规格说明书（SRS）

- **版本**：v1.0（原生设置中心 + 统一右键项清单 + 默认极简 + 深浅色双适配）
- **状态**：已实现并验证
- **目标平台**：Windows 10 22H2 x64（首选验证平台），Windows 11 经典右键链路兼容设计
- **代码仓库**：https://github.com/huoguojun123/MenuGlaze

## 1. 背景与 v0.1 → v0.2 → v0.3 → v1.0 演进原因

Windows 原生右键菜单随着软件安装不断膨胀，每次右键都会触发大量第三方 Shell Extension 初始化，导致菜单弹出卡顿（尤其是冷启动时 DLL 读盘与杀软扫描叠加）。

MenuGlaze 的定位是原生右键菜单的「整理器与加速器」。**v0.1 的教训**必须明确记录：
- v0.1 在 `WM_INITMENUPOPUP` 阶段对原生 `HMENU` 做事后移动分组。此时 Explorer 已经把全部第三方 `ContextMenuHandlers` 的 DLL 加载进内存并串行执行完 `QueryContextMenu`。
- 实测用户反馈：「好丑啊，而且一点也不快，尤其是冷启。」事后重排只优化了「摆盘」，完全没有减少首屏加载开销；纯文字分组硬塞索引 0 也不美观。

**v0.2 的核心转向**：在 Explorer 加载扩展**之前**通过 HKCU `Blocked` 跳过慢/杂第三方扩展的首屏加载，改为 MenuGlaze 带图标分组占位，用户悬停展开分组时才现场加载对应扩展（懒加载）。

**v0.3 的深化**（用户反馈「速度好像还可以，需要细致的优化排版以及自适应分类，还有美化往苹果风格上优化」）：
- v0.2 只收纳了部分 COM handler，根菜单上还散落着静态动词（夸克上传、ToDesk 快传、微信隔空传送）以及火绒、LockHunter、格式工厂等未收纳 COM 扩展；图标用的是系统 stock 图标（黄色压缩包、地球），视觉上不够现代。
- v0.3 引入 **`[[handlers]]`（COM 懒加载）+ `[[rules]]`（静态菜单标题归类）双层自适应规则**，配合注册作用域过滤与根菜单首帧前空组裁剪/分隔线精修；分组图标改为自绘 Apple SF Symbols 风格 SDF 抗锯齿线性矢量图标。

**v1.0 的重构**（用户实测 v0.3 后反馈：分组项和图标变灰、分组夹在系统项中间杂乱、压缩包图标像垃圾桶、深浅两色适配不好、希望软件右键和系统项也能取消显示、不要手改配置而要有设置界面、「系统自动分类，然后自己选到底需要什么东西到里面」、「只做统一的管控，不分类别」）：
1. **提供纯 Rust 原生图形设置中心（egui）**：普通用户通过下拉框即可自定义每一项的归宿（顶层 / 某分组 / 不显示），实时预览深浅色首屏效果，一键生效。
2. **统一右键项模型与默认极简**：不按文件类型建立独立配置，一份统一清单、一套 `entries` 归宿表；默认首屏只露核心系统 6 项（打开、打开方式、剪切、复制、删除、属性），非核心系统项（创建快捷方式、重命名、还原以前的版本等）同样可被折叠或关闭。
3. **修复分组变灰与穿插**：分组 `wID=0` 被系统判无效画成灰色的问题改为分配连续唯一非零 `wID`；首帧整理增加顶层块重排，保留项聚顶、分组集中连续排列。
4. **深浅色图标色板双适配**：图标颜色按 Windows 应用主题自动选深浅两套配色，SDF 图形库扩充并优化压缩包造型。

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
  - `icon: Option<string>`：内置 Apple 风线性图标名 `archive` / `cloud` / `share` / `shield` / `tools`（含别名如 `zip`、`security`、`settings`），兼容 `"stock:N"` 系统编号与外部路径（`"文件.ico"` / `"程序.exe,索引"`）及原有 stock 别名（`folder` 等）。
  - 内置线性图标由纯 Rust 距离场（SDF）以 8×8 超采样抗锯齿直接渲染到 `size × size`（`SM_CXMENUCHECK`）的 32bpp top-down 预乘 BGRA `HBITMAP`（`CreateDIBSection` 直写像素），配色参考 Apple 系统色（蓝 `#007AFF`、绿 `#34C759`、石板灰）；非内置别名才回退 `SHGetStockIconInfo` / `ExtractIconExW` 绘制路径。句柄进程内缓存不泄漏。
- 分组项必须使用**非零且互不相同的命令 `wID`**（v1.0 修复：v0.3 的 `wID=0` 会被 Explorer `CDefContextMenu` 判为无效/重复项绘制为禁用灰字灰图标）：在所有懒加载 handler 槽位区间之后连续分配（`idcmdfirst + next_slot*per_span` 起递增），`per_span` 计算分母计入预估分组数 `est_groups`，`reserved` 覆盖全部分组区间；并带 `dwItemData = MG_GROUP_MAGIC` 标记以便幂等清理与防误搬。
- 分组 `wID` 对应的路由偏移满足 `slot >= live_handlers.len()`，`invoke_command` 与 `get_command_string` 对此返回 `E_INVALIDARG` 安全拒绝，点击分组或菜单消息路由绝不误执行第三方 handler。
- 分组图标色板支持深浅两套主题：按 `AppsUseLightTheme` 自动选色（缓存键带 `|light=`），内置 SDF 图标为 `archive`（拉链造型）/`cloud`/`share`/`shield`/`tools`/`folder`/`more`；GUI 预览可脱离系统主题用 `menu_icon_for_theme(spec, !dark)` 指定配色。
- 空分组裁剪：QCM 阶段为「含懒加载 handler 的分组」∪「被 `[[rules]]` Move 引用的分组（含祖先链）」预建容器；根菜单首帧整理完成后自底向上裁掉「既无子项又无待懒加载 handler」的分组（从父菜单 `RemoveMenu` 并 `DestroyMenu` 其子菜单）。分组顺序在同 `position` 内保持配置声明顺序。
- 视觉精修：分组插入后及根菜单首帧整理后均折叠相邻 `MFT_SEPARATOR`、去除首尾孤立分隔线（绝不删除非分隔线真实条目）。

### FR-3 Handler 收纳规则 `[[handlers]]`
- 匹配对象：`ContextMenuHandlers` 注册子键名（如 `7-Zip`、`AABdzCtx`、`YunShellExt`）或 CLSID 字符串（大小写不敏感，支持 `|` 多模式与 `*` 通配符）。
- 规则字段：`match`（必填非空）、`action`（`"group"` 默认 / `"keep"` / `"block"`）、`group`（`group` 动作必填且存在；`keep`/`block` 不得设置）、`types`、`exts`、`ext_match`（`any`/`all`）、`mode`（`any`/`single`/`multiple`）。
- 规则匹配「先命中先赢」：
  - 全局 `desired_blocked_clsids` 只按名称/CLSID 规则命中决定（`group` 和 `block` 加入，`keep` 阻断后续规则并排除），与场景无关——因为 `Blocked` 是全局键值。
  - 场景内归属 `plan_lazy` 结合 `types`/`exts`/`mode` 决定进哪个分组。
- **注册作用域自适应（`candidate_applies_to_scene`）**：候选 handler 的注册 scope 与当前 `SceneKind` 不符时（如 `Directory`/`Folder` 在非目录场景、`Directory\Background` 在非背景场景、`*`/`AllFilesystemObjects` 在背景场景），既不归入懒加载分组也不放入 `top_level_fallback`（Explorer 原生在该场景同样不会加载它）。Shift 同步补回同样按场景作用域过滤。
- **零丢失 `top_level_fallback`**：若某候选 handler 适用于当前场景、会被全局 `Blocked` 跳过（按名称命中了 `group`/`block` 规则），但在当前场景没有命中 `group` 规则（例如规则加了 `types`/`exts` 限制），则放入 `top_level_fallback` 在 `QueryContextMenu` 阶段同步加载并插入顶层（不静默丢失）。`action = "block"` 且命中当前场景的项才允许不显示（Shift 下仍恢复）。

### FR-3b 静态菜单项标题归类 `[[rules]]` 与首帧根整理
- `[[rules]]` 字段与校验复用 `RuleConfig`：`match`（匹配菜单显示文字，大小写不敏感，无 `*` 子串、含 `*` 通配、`|` 多模式）、`action`（`move` 默认 / `hide`）、`group`、`types`/`exts`/`ext_match`/`mode`；规则先命中先赢。
- 执行时机：会话钩子捕获根菜单第一次 `WM_INITMENUPOPUP` 时，在窗口过程处理消息之前（首帧绘制前，零闪烁）执行一次；Shift 模式完全不执行根整理。
- 移动实现：`RemoveMenu(root, pos, MF_BYPOSITION)` + `InsertMenuItemW(target_sub, end, ...)`，复制完整 `MENUITEMINFOW`（`fType`、`fState`、原 `wID`、`hSubMenu`、`hbmpChecked/Unchecked`、`hbmpItem`、`dwItemData` 及字符串缓冲区），**不改写命令 `wID`**，Explorer 点击后仍走原生命令分发。插入目标失败时兜底插回原位。
- 顺序与安全约束：正序处理并用已移除偏移量补偿，同组搬入项保持原先后顺序；带 `MG_GROUP_MAGIC` 的分组项自身与分隔线永不被 `[[rules]]` 搬动；`Hide` 项日常隐藏、Shift 下仍原生可见。
- 未命中显式 `entries` 与 `[[rules]]` 的顶层项在 `minimal.enabled = false` 且不受保护时保持原位；`minimal.enabled = true` 时按 §FR-2b 极简策略处理。根整理末尾执行**顶层块重排** `reorder_root_blocks`：保留在顶层的原生项（原相对顺序）→ 单条分隔线 → 所有存活分组（按 `cfg.groups` 顺序，`position="bottom"` 排分组段末尾），中间原有零散分隔线全部重建，分组绝不穿插在系统项之间。

### FR-2b 统一右键项模型、默认极简与显式归宿 `[entries]`（v1.0 核心）
- 所有可控制对象拥有稳定 `uid`：
  - 第三方 COM 扩展：`handler:{大写花括号CLSID}`（`handler_uid`）；
  - 系统内置项：`sys:open`/`sys:default_open`（`MFS_DEFAULT`）、`sys:83` 打开方式、`sys:25` 剪切、`sys:26` 复制、`sys:18` 删除、`sys:20` 属性为 `core_top`；`sys:17` 创建快捷方式、`sys:19` 重命名、`sys:27` 粘贴、`sys:29` 还原以前的版本、`sys:76/77` 发送到、`sys:78/79` 移动到文件夹、`sys:80` 复制到文件夹等为非核心系统项。
  - `system_uid_for` 先做 **wID + 标签双重吻合**（避免 `.lnk` 上 `wID=83` 实为「从任务栏取消固定」被误判成「打开方式」，也避免第三方扩展碰巧拿到小 `wID` 被误判），再按规范化标签精确匹配，最后 `MFS_DEFAULT` 兜底；无法识别的项用规范化标题 `title:{...}`（去 `&`、去末尾 `...` 与 `(O)` 加速键，不误删 `(x64)`）。
- 用户显式归宿 `Config.entries: BTreeMap<String, EntrySetting>`：`action` 为 `top`（顶层显示，对应 handler 不进 Blocked）/ `group`（进指定 `group` 分组）/ `hide`（日常隐藏，`RemoveMenu`，Shift 下仍原生可见）。校验规则：`group` 动作的分组 id 必须存在；`top`/`hide` 不得携带 `group`。
- `[minimal]` 配置：`enabled`（默认配置为 `true`；`serde` 缺省 `false` 兼容老配置）、`system_group`（默认 `"system"`）、`other_group`（默认 `"more"`）、`auto_classify`（默认 `true`）。`system_group`/`other_group` 必须指向存在的分组。
- 归宿优先级（COM handler 与根菜单原生项统一遵守）：
  1. `entries[uid]` 显式选择；
  2. 显式 `[[handlers]]` / `[[rules]]` 规则（命中即生效）；
  3. `minimal` 极简默认（若开启）：核心系统项 `Keep`；非核心 `sys:*` 项进 `system_group`；未 Blocked 的顶层 Keep handler 保护模式（`protect_pats`）命中的项 `Keep`；其余按 `auto_group_for_text` 关键字建议到语义分组，未命中进 `other_group`。
- `handler_block_policy` 统一供 `plan_lazy` 与 `desired_blocked_clsids` 调用，确保「加入 HKCU Blocked 的 CLSID 集合」与「懒加载进分组 / 同步补回顶层」严格一致。兼任 `ShellIconOverlayIdentifiers` 或 `CopyHookHandlers` 的共享壳组件 CLSID 预先从候选中排除（保持原生加载，不进分组也不重复补回）。

### FR-2c 图形设置中心（`menuglaze-settings.exe` / `cmenu settings`）（v1.0 新增）
- 形态：纯 Rust 原生桌面窗口（`eframe 0.33` + `glow` + `default_fonts`，关闭默认特性以零 C 编译），内嵌微软雅黑（`msyh.ttc` 经 `ab_glyph` 加载）显示中文；标题「MenuGlaze 设置中心」，初始 1180×780。
- 启动自动在后台线程扫描统一右键项目录：
  - 枚举全部注册第三方 `ContextMenuHandlers`（含已 Blocked 的，便于恢复）及合并菜单中的静态/系统项；
  - 对每个 handler 按其注册 scope 选择样本（`.lnk` 软件图标为主，文件夹、桌面背景目录），独立 `CoCreateInstance + IShellExtInit::Initialize + QueryContextMenu` 到临时 `HMENU`，取得真实标题（而非注册子键名）与递归子菜单中的 `hbmpItem` 图标；
  - 图标回退链：`hbmpItem`（经 GDI 读取、去除预乘 alpha；`GetDIBits` 丢失 alpha 时用 `AlphaBlend` 重绘恢复，绝不把透明像素误变纯黑块）→ 系统内置项 SDF 小图标 → 扩展关键字语义 SDF 图标；`GetDIBits` 句柄仅判 `is_null()` 与 `GetObjectW` 合法性（不得按数值 `<=256` 过滤，GDI 真实句柄可能小于 256）。
- 三个标签页功能：
  1. **右键项管理**：搜索框（名称/CLSID/来源）、归宿过滤器（全部/顶层/已归组/隐藏）、「重新扫描右键项」；卡片显示图标、可读名称、来源徽标（系统内置/系统扩展/第三方扩展/图标角标共享组件/菜单项）、出现场景标签与下拉选择框（顶层显示 / 分组：xxx / 不显示（Shift 找回））；共享壳组件行禁用下拉并附原因提示。
  2. **分组与布局**：编辑分组名称、图标下拉（7 款内置 SDF 图标实时预览）、上移/下移（调整分组顺序）、新增/删除分组（删除时把指向它的 `entries` 回落 `top` 并修正 `minimal` 引用）。
  3. **通用与生效**：`general.enabled`、`bypass_on_shift`、`minimal.enabled`、`auto_classify`、默认归宿分组选择；「套用默认极简分组」「完全恢复出厂」「创建桌面快捷方式」「停用整理并恢复原生菜单」「立即重启 Explorer」。
- 右侧常驻「首屏实时预览」：可切换深色菜单/浅色菜单，按当前工作副本（含未保存改动）计算各分组与顶层项，点击分组展开查看前 40 名成员；分组图标纹理按预览深/浅主题缓存。
- 「应用更改」流程：写 `menuglaze.toml.gui-bak` 备份 → 序列化工作 `Config` 写回 `menuglaze.toml` → 过滤共享组件后 `sync_managed_blocked` → 仅当 `Blocked` 集合有增删且开启自动重启时安全重启 Explorer（`taskkill` 重定向空句柄 + `CREATE_NO_WINDOW`，`explorer.exe` 以 `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` 独立启动，防管道卡死）。
- 启动时自动确保桌面快捷方式 `MenuGlaze 设置.lnk` 存在（桌面真实路径用 `SHGetSpecialFolderPathW(CSIDL_DESKTOPDIRECTORY)` 解析，兼容桌面重定向到非 C 盘的用户）。

### FR-4 悬停懒加载
- 纯懒加载分组子菜单（无 `[[rules]]` 静态归入项的组）在首屏 `QueryContextMenu` 结束后保持**空菜单**；含静态归入项的组在首帧整理后只含这些静态项，懒加载 COM 项在展开时追加在它们之后（若两段非空中间补一条分隔线，由分隔线精修去重）。
- 会话期 `WH_CALLWNDPROC` 钩子监听 `WM_INITMENUPOPUP`：当消息目标 `hMenu` 属于当前会话某个未加载分组子菜单时，**先置 `loaded = true` 防重入**，再依次 `CoCreateInstance` + `IShellExtInit::Initialize` + `IContextMenu::QueryContextMenu` 该分组的所有 handler，把返回的子项插入该分组 `HMENU`。
- 懒加载子菜单填充完成后清理其子菜单内的首、尾及连续冗余分隔线。
- 同一分组在同一次菜单会话中只填充一次；`IContextMenu` COM 引用在会话期间常驻保活，保证子菜单与命令执行有效。

### FR-5 命令 ID 预留与转发
- MenuGlaze `QueryContextMenu` 返回非零命令 ID 偏移 `reserved = 已分配槽位数 × per_span`，使 Explorer 把这段偏移区间内的命令路由给 MenuGlaze。
- 每个 handler 分配固定 `slot`，其命令区间对应传给它的 `idcmdfirst + slot*per_span` 起始 ID；`per_span` 在可用区间不足时自适应收缩（下限 128）。
- 收到 `InvokeCommand` 时：按 `lpVerb` 数值偏移（高字为 0 的数字 verb）定位 `slot` 和局部偏移 `local = offset % per_span`，复制 `CMINVOKECOMMANDINFO`、清除 `CMIC_MASK_UNICODE`，以 `lpVerb = local` 转发给对应 handler。
- `GetCommandString` 按同样规则转发；当解析出的 `slot` 超出 `live_handlers.len()`（例如分组自身非零 `wID` 落在 handler 段之后的分组区间）时，`invoke_command` 与 `get_command_string` 返回 `E_INVALIDARG`，不执行任何扩展。实现 `IContextMenu2::HandleMenuMsg` 与 `IContextMenu3::HandleMenuMsg2` 向当前已实例化的 handler 转发自绘消息。

### FR-6 Shift 全量还原
- `[general] bypass_on_shift`（默认 `true`）。物理 `Shift` 键按下（`GetKeyState(VK_SHIFT)` 高位）或 `uflags` 含 `CMF_EXTENDEDVERBS` 时进入 Shift 分支。
- Shift 分支同步加载 `desired_blocked_clsids` 中的所有 CLSID，从 `indexmenu` 起插入顶层 `hmenu`，预留对应命令区间并支持 `InvokeCommand` 转发。
- **已知语义差异（诚实记录）**：由于这些 CLSID 已被写入全局 `Blocked`，Explorer 自身不会加载它们，因此 Shift 下的条目由 MenuGlaze 代插到 `indexmenu` 位置（MenuGlaze 所在槽位），而非逐像素还原它们原先在原生列表中的槽位。菜单文字与功能保持一致。

### FR-7 Blocked 托管同步与 CLI 工作流
- `cmenu install`：注册 COM 与 `ContextMenuHandlers`（`HKCU\Software\Classes` 下 `*`、`Directory`、`Directory\Background`、`Drive` 及 CLSID `InProcServer32`），生成默认配置（若不存在），计算 `desired_blocked_clsids` 并差量同步到 HKCU `Blocked`。
- `cmenu sync [--config <路径>] [--restart-explorer]`：重新扫描配置与注册表，差量同步 `Blocked`。
- `cmenu uninstall [--restart-explorer]`：调用 `unregister()`，删除 MenuGlaze 自己的 `HKCU` CLSID 与 `ContextMenuHandlers` 键，并通过 `clear_managed_blocked()` 清除账本内的全部 `Blocked` 值与 `HKCU\Software\MenuGlaze` 下的账本值。
- `DllUnregisterServer` 复用 `registry::unregister()`，因此 `regsvr32 /u` 同样清理托管 `Blocked`。
- `cmenu status` 显示注册项状态、配置 `lazy.enabled` 及当前托管 `Blocked` CLSID 列表；`cmenu check` 校验 TOML 配置合法性；`cmenu settings` 拉起同目录下的 `menuglaze-settings.exe` 图形设置中心。`install` 若已有 `menuglaze.toml` 不覆盖用户配置。

### FR-8 配置加载与生效时机
- 配置文件查找顺序：`MENU_GLAZE_CONFIG` 环境变量 → 已注册 DLL 同目录 `menuglaze.toml`（或进程模块目录）→ `%APPDATA%\MenuGlaze\menuglaze.toml`。
- 基于 `mtime + size` 缓存 `Arc<Config>`，未修改时每次右键仅一次 `GetFileAttributesExW` 系统调用。配置解析/校验失败时返回 `None` 并缓存失败状态，本次菜单原生透传。
- `Blocked` 在 `shell32` 进程内缓存：凡导致 `desired_blocked_clsids` 集合变化的操作需重启 Explorer 生效；纯分组 `title`/`icon`/`position` 变化下次右键即生效。

## 5. 非功能需求（Non-Functional Requirements）

- **NFR-1 性能**：懒加载开启后首屏第三方被收纳扩展 `CoCreateInstance` 与 `QueryContextMenu` 零执行；热路径不解析 TOML。Release 开启 LTO 与符号剥离，DLL 体积目标 < 2 MB（实测约 1.8 MB）。
- **NFR-2 隔离与无副作用**：只整理通过我们自己的 `IContextMenu::QueryContextMenu` 登记过的顶层 `HMENU` 及自建分组子菜单。不触碰 Explorer 视图菜单、任务栏窗口，不与 DeskGlaze / Arke 冲突。所有 COM 与 Blocked 写入均在 `HKCU`，不碰 `HKLM`。
- **NFR-3 无注入新进程、无 C 依赖**：不向其他进程注入 DLL，不使用 C/C++ 库（不依赖 MSVC CRT），纯 Rust `windows` crate 静态链接编译。
- **NFR-4 资源与崩溃安全**：钩子必须配对释放（菜单关闭 `WM_MENUSELECT` lParam==0、180s 超时、下次 `QueryContextMenu` 三重清理）。钩子回调外层包 `catch_unwind`（release 保持 `panic="unwind"`）；外部 COM 调用一律在 `RefCell` 借用释放后执行。`HMENU` 删除/摘除严格遵循 `DestroyMenu` / `RemoveMenu` 所有权语义，零泄漏、零二次销毁。

## 6. 非目标（v1.0 明确不做）

1. ~~不做图形界面~~（v1.0 已实现原生 egui 设置中心；v1.0 暂不做拖拽画布，采用下拉归宿选择 + 分组排序按钮，更精准不易误触）。
2. 不做全量菜单 owner-draw 自绘皮肤、不改系统全局菜单字体、不用 `SetWindowRgn` 改 Win10 `#32768` 圆角（避免与第三方自绘项冲突或破坏系统兼容性）；Apple 风通过分组图标、简洁分组命名、干净分隔线与紧凑分组块体现。
3. 不接管 Arke 文件管理器内部自绘右键，不接管 DeskGlaze 顶栏/任务栏右键。
4. 不修改注册表静态 `shell\...` 动词定义本身（`[[rules]]` 只在内存菜单树里移动/隐藏项，不动注册表命令），也不调整第三方扩展内部二级子菜单的内部结构。

## 7. 验收标准（已在 v1.0 自动化测试中执行）

1. `cargo test --workspace` 与 `cargo clippy --workspace --all-targets -- -D warnings` 全绿（覆盖 `entries`/`minimal` 配置校验、`plan_root_decision` 优先级与显式覆盖、`handler_block_policy`、SDF 图标深浅双色像素与反预乘透明背景、根菜单 `reorder_root_blocks` 块重排与句柄保留、`.lnk` wID=83 不误判、GUI 内置分组图标 RGBA 转换双主题非空且含透明底）。
2. `scripts/real_menu_e2e.py`（真实 Shell `IContextMenu` + 本机 7-Zip/Bandizip/夸克/百度网盘/火绒等）：
   - Blocked 生效的新进程首屏菜单不含 7-Zip 顶层项；
   - 极简整理后顶层顺序严格为 `打开 / 打开方式 / 剪切 / 复制 / 删除 / 属性` → 分隔线 → 7 个连续分组，无相邻/首尾孤立分隔线；
   - 所有存活分组 `wID` 全非零且互不相同（实测 `27648..27654`）、`fState` 启用不灰、`hbmpItem` 非空；
   - 非核心系统项（创建快捷方式、发送到、复制/移动到文件夹等）保留原 `wID` 搬入「系统选项」子菜单，顶层无残留；
   - 展开压缩分组懒加载出 Bandizip 与 7-Zip，`GetCommandString` 取回 `SevenZipOpen` 等真实动词；分组自身 `wID` 的偏移调用 `GetCommandString` 返回失败（`E_INVALIDARG`）不误路由；
   - 软件图标 `.lnk` 右键同样满足分组非零 `wID` 不灰与核心项置顶；
   - 物理按住 Shift 时无分组、被跳过的扩展与隐藏项全部恢复顶层；
   - `cmenu uninstall` 后 `Blocked` 精确还原用户原有集合，再 `install` 恢复原集合且不改动 `menuglaze.toml`，进程退出码 0，输出 5 张真实菜单 PNG 截图目检分组黑字亮图标。
3. 3. `scripts/bench_first_screen.py`：给出懒加载开启与传统全量同步首屏耗时对比（v0.3 实测 335.6 → 263.5 ms，省 21.5%），且测试结束 `Blocked` 精确恢复。
