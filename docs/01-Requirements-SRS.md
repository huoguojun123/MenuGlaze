# MenuGlaze 需求规格说明书（SRS）

- **版本**：v0.1（MVP）
- **状态**：已评审（基线）
- **目标平台**：Windows 10 22H2 x64（首选验证平台），Windows 11 经典右键链路兼容设计
- **代码仓库**：https://github.com/huoguojun123/MenuGlaze

## 1. 背景与产品定位

Windows 原生右键菜单随着软件安装不断膨胀：第三方厂商随意在一级菜单塞入入口，形成冗长的扁平列表；不同软件的场景规则各自为政；每次右键都触发大量 Shell Extension 初始化，导致菜单弹出卡顿。

MenuGlaze 的定位**不是重造右键菜单，而是做原生右键菜单的「整理器与加速器」**。

### 1.1 核心设计铁律

1. **原生条目零丢失、行为零篡改**：除非用户显式写入 `hide` 规则，否则任何原有菜单项（含第三方 COM 扩展子菜单、「打开方式」等）都保留。原有项的命令 ID（`wID`）、子菜单句柄、自绘数据（`dwItemData`）原样保留，最终点击后仍由 Explorer 自己执行。
2. **随时回到 100% 原生**：按住 `Shift` 右键（Windows 原生的「扩展菜单」快捷键）默认完全绕过 MenuGlaze，即使配置了隐藏项也能在此模式下找到。
3. **右键热路径零重活**：右键弹出瞬间不读配置内容、不解析 TOML、不联网、不新建线程。配置仅在文件被修改后重载一次并常驻内存。
4. **免管理员、零残留卸载**：所有 COM 与右键注册写入 `HKCU\Software\Classes`（当前用户作用域），不写 `HKLM`，不需要 UAC 提权，不写 C 盘系统目录。卸载仅删除自己的键值。

## 2. 用户与典型场景

- **场景 A（普通文件右键）**：用户右键一个 `.zip` 文件，原本挤在一级的 7-Zip、Bandizip、压缩分享项被自动收进「压缩解压」子菜单；网盘、聊天工具分享项收进「分享与网盘」；系统核心项（打开、复制、属性等）位置不动。
- **场景 B（临时找被收纳项）**：用户按住 `Shift` 再右键，看到未经改动的完整原生菜单（含扩展动词），点完即走。
- **场景 C（多场景自适应）**：整理规则只在自己配置的上下文中生效。例如「解压到当前目录」类收纳规则只对文件生效（`types = ["file"]`），在文件夹空白处右键时不创建空的「压缩解压」分组。
- **场景 D（多选文件）**：用户一次选中 5 张图片，通过 `mode = "multiple"` 的规则将其归入「批量处理」分组；单选时不显示该分组（分组无匹配项则自动裁剪，不出现空壳菜单）。

## 3. 功能需求（Functional Requirements）

### FR-1 总开关与默认保守策略
- 配置项 `[general] enabled: bool`（默认 `true`）。为 `false` 时行为与未安装完全一致。
- 未命中任何规则的原有项**保持原位、保持原相对顺序**（`Keep`），绝不默认全部塞进「其他」。

### FR-2 分组与多级嵌套
- 通过 `[[groups]]` 定义分组：
  - `id: string`：唯一标识（非空，全局不重复）。
  - `title: string`：菜单上显示的标题。
  - `parent: Option<string>`：可选，父分组的 `id`，支持多级嵌套。
  - `position: "top" | "bottom"`：顶层分组相对原生项的位置（默认 `"top"`；嵌套子分组始终在父分组内部按配置顺序排列）。
- 分组为空裁剪：若某分组（含其所有后代分组）最终没有任何菜单项，则不创建该分组及其祖先空壳，菜单上不留空子菜单。
- 组内排序：移入同一分组的菜单项**保持它们在原菜单中的相对先后顺序**（稳定排序）。

### FR-3 收纳与隐藏规则
- 通过 `[[rules]]` 定义规则，按配置数组顺序应用；一个原有菜单项命中多条规则时，**以第一条命中的规则为准**（先命中先赢，简单可预期）。
- 规则字段：
  - `match: string`：匹配表达式。多个模式用 `|` 分隔（OR 关系）；模式内支持 `*` 通配任意长度字符；匹配大小写不敏感（按 Unicode `to_lowercase` 比较）。
  - `action: "move" | "hide"`：默认 `"move"`。
  - `group: string`：`action = "move"` 时必填，必须引用已存在的 `groups.id`。
  - 场景条件（均可省略，省略即不限制）：
    - `types: Vec<String>`：子集 of `["file", "dir", "back", "drive"]`。
    - `exts: Vec<String>`：扩展名列表（如 `[".zip", ".7z"]`，自动补 `.` 前缀并转小写）。多选时默认**只要存在任一选中文件扩展名命中即视为匹配**（`ext_match = "any"`，可选 `"all"`）。
    - `mode: "any" | "single" | "multiple"`：选中数量限制，默认 `"any"`。
- 分隔线特殊处理：原有分隔线不作为独立规则目标；当隐藏/移动造成相邻分隔线、菜单开头或末尾出现分隔线时，自动清理多余分隔线。

### FR-4 Shift 原生直通
- `[general] bypass_on_shift: bool`（默认 `true`）。
- 在 `WM_INITMENUPOPUP` 即将绘制菜单的瞬间读取物理 Shift 键状态（`GetKeyState(VK_SHIFT)` 高位为 1）。若按下，则不执行任何分组、移动或隐藏操作。

### FR-5 配置加载、查找与热更新
- 配置文件为 TOML 格式，查找顺序（找到第一个存在的文件）：
  1. 环境变量 `MENU_GLAZE_CONFIG` 指定的完整路径；
  2. `menuglaze-shell.dll` 所在目录下的 `menuglaze.toml`（便携模式首选）；
  3. `%APPDATA%\MenuGlaze\menuglaze.toml`。
- 热更新：每次 `QueryContextMenu` 只做一次 `GetFileAttributesExW` 获取最后修改时间（FILETIME，单 syscall）；mtime 与缓存一致则直接使用内存中 `Arc` 引用。
- 容错降级：若配置文件语法错误或校验不通过，**保留并使用上一份有效配置**（若无历史有效配置则跳过整理），绝不导致右键菜单崩溃或空白。

### FR-6 命令行安装、卸载与管理工具 `cmenu.exe`
子命令：
- `cmenu install [--dir <目录>]`：
  - 将 `menuglaze-shell.dll` 复制到目标目录（默认当前 exe 所在目录，便携模式：配置也放这里）。
  - 写入 `HKCU\Software\Classes\CLSID\{CLSID}`（含 `InProcServer32`、`ThreadingModel="Apartment"`）。
  - 挂载到 `*`, `Directory`, `Directory\Background`, `Drive` 四个 `shellex\ContextMenuHandlers\MenuGlaze` 子键。
  - 目标目录没有 `menuglaze.toml` 时，写入一份带详细中文注释的默认配置。
- `cmenu uninstall [--restart-explorer]`：精确删除 MenuGlaze 写入的所有注册表子键（不触碰其他厂商项）。默认提示用户重启资源管理器以释放 DLL；显式加 `--restart-explorer` 才重启 Explorer。
- `cmenu status`：检查 CLSID 和四个挂载点的注册状态，以及当前生效的配置文件路径。
- `cmenu check [路径]`：校验指定（或默认）配置文件，输出分组数量、规则数量或具体中文报错（含循环 `parent`、引用不存在的分组等）。

## 4. 非功能需求（Non-Functional Requirements）

- **NFR-1 性能**：整理规划算法（100 个菜单项 + 50 条规则）耗时 < 2ms；热路径仅增加 1 次 `GetFileAttributesExW` 与若干内存操作。Release 开启 LTO 与符号剥离，DLL 体积目标 < 2MB。
- **NFR-2 隔离与无副作用**：只整理通过我们自己的 `IContextMenu::QueryContextMenu` 登记过的顶层 `HMENU`。不拦截 Explorer 的视图菜单、排序菜单等其他菜单，不触碰任务栏窗口，不与 DeskGlaze 冲突。
- **NFR-3 无注入新进程、无 C 依赖**：不修改其他进程内存，不使用 C/C++ 库（不依赖 MSVC CRT），纯 Rust `windows` crate + 静态链接编译。
- **NFR-4 资源安全**：线程消息钩子必须 100% 配对释放（处理完成立即卸载；未弹出菜单时设超时自清理与下次调用清理双保险）；`HMENU` 删除/移动严格遵循 `DeleteMenu` 与 `RemoveMenu` 所有权语义，零泄漏、零二次销毁。

## 5. 非目标（v0.1 明确不做）

1. 不新增外部自定义命令项（保持 `QueryContextMenu` 返回 `0` 偏移，不占命令 ID 空间；列入 v0.2 规划）。
2. 不做图形界面（GUI）拖拽编辑器（列入 v0.3 规划，届时复用 `menuglaze-core` 规则引擎）。
3. 不自绘皮肤、不强制修改菜单颜色或圆角（保持原生视觉一致性）。
4. 不接管 Arke 文件管理器内部自绘右键，不接管 DeskGlaze 顶栏/任务栏右键。
5. 不处理第三方 COM 项**内部**的二级子菜单内容（只把第三方项连同其子菜单整体移动分组）。
