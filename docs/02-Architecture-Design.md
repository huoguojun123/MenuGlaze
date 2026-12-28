# MenuGlaze 系统架构与详细设计

对应需求基线：`docs/01-Requirements-SRS.md` (v0.1)

## 1. 总体架构

采用 **「纯逻辑内核 + 极薄 Win32 适配层 + 独立安装 CLI」** 三层结构（Clean Architecture）：

```
┌─────────────────────────────────────────────────────────────────┐
│ Explorer.exe (64-bit, UI STA 线程)                                │
│                                                                 │
│   右键触发                                                       │
│      │                                                          │
│      ▼                                                          │
│   IShellExtInit::Initialize(pidlFolder, IDataObject, hkeyProgID)  │
│      └── 解析 SceneContext（文件/目录/背景/磁盘、数量、扩展名集合） │
│      ▼                                                          │
│   IContextMenu::QueryContextMenu(hMenu, ..., uFlags)              │
│      ├── config_store: 检查 menuglaze.toml mtime（未变零 I/O）    │
│      ├── 登记 hMenu 到线程局部 Cell（非 RefCell，防重入 panic）    │
│      └── SetWindowsHookExW(WH_CALLWNDPROC, 当前线程ID, NULL)      │
│          ※ 插入 0 个菜单项，返回 0 → 不占任何命令 ID！             │
│      ▼                                                          │
│   Explorer 显示菜单 ──SendMessage(WM_INITMENUPOPUP)──► 系统分发    │
│                          │                                      │
│                          ▼                                      │
│            CallWndProc 钩子回调                                  │
│              1. 校验 hMenu == 登记的 HMENU                       │
│              2. 立即 UnhookWindowsHookEx + 清空线程槽（防重入）    │
│              3. 若 Shift 按下 & bypass_on_shift → 直接放行原生    │
│              4. winmenu::apply_plan(hMenu, plan) 就地改 HMENU     │
│      ▼                                                          │
│   Explorer 继续调用原生 TrackPopupMenuEx(hMenu)                   │
│      └── 用户点击任意原有项 → Explorer 按原 command ID 自行执行！  │
└─────────────────────────────────────────────────────────────────┘
```

### 为什么选这条路线而不是重写 `IContextMenu` 或 `InvokeCommand`

| 方案 | 结果 |
| --- | --- |
| 自己收集所有注册表静态命令 + 枚举 COM Handler 重画菜单（Nilesoft 类路线） | 第三方 COM 动态菜单难兼容；命令执行参数、UAC、MSIX 激活易出 bug；无代码签名时排障困难。 |
| Hook `InvokeCommand` 或全面替换菜单窗口 | 需要维护完整命令路由和自绘消息转发，链路长、风险高。 |
| **方案 C（本设计）：`QueryContextMenu` 只占位 + `WM_INITMENUPOPUP` 就地重排原 `HMENU`** | `HMENU` 树由 Explorer 原生构建；命令 ID 不改；子菜单句柄原样挂回；点击后由 Explorer 原生执行。**我们只做「移动文件夹里的文件」，从不改写文件内容。** |

## 2. Cargo Workspace 结构

```
MenuGlaze/
├── Cargo.toml                  # workspace 定义、release profile (lto, strip, 保留 panic="unwind")
├── .cargo/config.toml          # 固定 x86_64-pc-windows-gnu + rust-lld 链接配置
├── crates/
│   ├── menuglaze-core/         # 纯 Rust 库，零 Win32 依赖，可跨平台 cargo test
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── config.rs       # TOML 结构体、默认值、配置校验（环检测/引用完整性）
│   │       ├── matcher.rs      # 轻量通配符匹配（* 与 |），大小写不敏感
│   │       ├── context.rs      # SceneContext、条件判定（types/exts/mode）
│   │       └── planner.rs      # 输入 MenuItemMeta 列表 → 输出 MenuPlan（纯函数）
│   ├── menuglaze-shell/        # cdylib：menuglaze-shell.dll
│   │   └── src/
│   │       ├── lib.rs          # DllMain、模块导出声明
│   │       ├── com.rs          # COM 类工厂、IShellExtInit / IContextMenu 实现
│   │       ├── hook.rs         # 线程局部 WH_CALLWNDPROC 钩子、防重入与超时自清理
│   │       ├── config_store.rs # RwLock 缓存 + mtime 检查 + 容错降级
│   │       ├── winmenu.rs      # 真实 HMENU 快照、MenuPlan 执行、分隔线清理
│   │       └── registry.rs     # HKCU COM 与 ContextMenuHandlers 注册/卸载（供 DLL 与 CLI 共用）
│   └── cmenu-cli/              # bin：cmenu.exe
│       └── src/
│           └── main.rs         # install / uninstall / status / check
└── docs/
    ├── 01-Requirements-SRS.md
    └── 02-Architecture-Design.md
```

> **关于 panic 安全**：release profile 保持默认 `panic = "unwind"`，以便在 `CallWndProc` 等跨 FFI 边界入口内部使用 `std::panic::catch_unwind(AssertUnwindSafe(...))` 捕获所有内部 panic——确保任何代码 bug 都只会退化为「本次不整理，弹出原菜单」，绝不会把 panic 抛进 Windows 消息循环导致 Explorer 崩溃。

## 3. 核心数据结构（menuglaze-core）

### 3.1 场景上下文 `SceneContext`
- `kinds: BTreeSet<SceneKind>` 或由 `primary_kind()` 表达（`File`, `Dir`, `Back`, `Drive`）。
  - 判定来源：`IShellExtInit::Initialize`：
    - `pDataObj` 中 `CF_HDROP` 文件数 = 0（或为空）→ `Back`（文件夹空白处/桌面）。
    - 所有选中项均为目录 → `Dir`；若全部为盘符根目录（路径形如 `C:\` 且 `GetDriveTypeW` 非远程）→ `Drive`；否则 `File`。
  - 记录 `count: usize`、`exts: Vec<String>`（小写、含点号、去重前保留样本；统计时按规则 `any`/`all` 判断）。
- `mode` 判定：`count <= 1` 匹配 `single`，`count >= 2` 匹配 `multiple`。

### 3.2 规则编译与匹配
- `CompiledConfig` 在 TOML 加载后一次性预编译：
  - `title` 匹配表达式拆成 `Vec<String>`（按 `|` split、trim、转小写、过滤空段）。规则为空 `match` 视为永不命中（防误伤全表）。
  - 通配符匹配算法 `wildcard_match(pattern, text)`：经典双指针贪心回溯（无需正则、O(m*n) 最坏、无栈溢出风险）。模式无 `*` 时直接用 `contains` 快路径。
- 分隔线（`is_separator`）不参与 `move`/`hide` 规则，仅在最后阶段清理多余分隔线。

### 3.3 纯函数规划器 `plan_menu(items, cfg, scene) -> MenuPlan`
输入 `&[MenuItemMeta]`（含 `source_pos: usize` 原始位置、`command_id: u32`、`title: String`、`is_separator: bool`、`has_submenu: bool`）：

1. **创建分组占位映射**：为每个 `group` 分配索引 `0..G`；递归收集 `parent` 关系（`config::validate` 已保证 `parent` 存在且无环）。
2. **逐项决策**：
   - 分隔线 → `Placement::Keep`（稍后清理多余项）。
   - 顺序扫描 `rules`：若 `rule.matches(item, scene)`：
     - `hide` → `Placement::Hide`；
     - `move` → 查 `group_index_map[group_id]` → `Placement::MoveTo(idx)`；
     - 命中即停止扫描该 item 的规则。
   - 未命中 → `Placement::Keep`。
3. **空分组裁剪（自底向上标记存活）**：
   - 若某 `MoveTo(g)` 存在，则分组 `g` 存活；递归将其所有祖先 `parent` 标记为存活。
   - 只把存活的 group 放进最终输出的 `groups`（重映射新索引），并保留配置原始顺序与父子嵌套树。
4. **保持相对顺序**：`MenuPlan` 中所有 `Keep` 项保留原始顺序，每个存活分组内的项列表同样按原 `source_pos` 升序排列。

**核心正确性不变量（单元测试强制断言）**：
- 输出的所有非分隔线保留项的 `command_id` 多重集合 ⊆ 输入非隐藏项集合；若规则无 `hide`，则完全相等。
- 同一个 `command_id` 不会被复制或消失（每条原项恰好落入 `Keep` 或某一个存活分组的子项列表）。
- 任意合法 TOML 配置都不会产生环状分组。

## 4. Win32 `HMENU` 就地执行算法（winmenu.rs）

严格遵循 Win32 菜单所有权规则：
- **`DeleteMenu(hMenu, pos, MF_BYPOSITION)`**：移除并销毁该菜单项（若有子菜单会一并递归销毁其 `HMENU`）。用于「要隐藏的项」与「多余分隔线」。
- **`RemoveMenu(hMenu, pos, MF_BYPOSITION)`**：仅将项从父菜单**摘下**，不销毁该项及其子菜单 `HMENU`。用于「要移动的项」。
- **`InsertMenuItemW`**：把摘下的项插到目标父菜单；字符串内容在调用时被系统复制（`MIIM_STRING`），`hSubMenu` 句柄原样转移所有权给新父菜单，`dwItemData` 与 `hbmpItem`/`hbmpChecked`/`hbmpUnchecked` 原样复制。

### 执行步骤（全程同步，在同一 Explorer UI 线程内）
1. `GetMenuItemCount(hMenu)` 获取 N。倒序遍历一遍读取所有项的完整快照（存到 `Vec<ItemSnapshot>`，其中 `MENUITEMINFOW` 的 `cbSize` 设置正确，`fMask` 为各有效字段按位或）。
2. 把 `ItemSnapshot` 转为 `MenuItemMeta` 调 `plan_menu` 得到计划。
3. **执行隐藏（按原始位置倒序）**：对所有 `Hide` 的 `source_pos` 调 `DeleteMenu(hMenu, pos, MF_BYPOSITION)`。倒序删除保证尚未处理的原始索引不失效。
4. **执行移动项摘除（按剩余位置倒序）**：对每个要移动的项在当前 `hMenu` 中的位置（通过原始位置减去在它之前被 Hide 的数量计算，或直接在当前句柄按位置读取时倒序遍历）调 `RemoveMenu`，同时从快照重建 `MENUITEMINFOW`（`dwTypeData` 指向我们自己的 `Vec<u16>` 宽字符串缓冲区，保证非空 NUL 结尾；该缓冲区活到所有 `InsertMenuItemW` 完成）。
5. **构建存活分组 `HMENU` 树**：
   - 按拓扑序（先叶子后根，或直接递归先创建所有 `CreatePopupMenu` 再挂到父节点）创建 `group_menus: Vec<HMENU>`。
   - 子分组通过 `MIIM_SUBMENU` + `wID = 0` 插入父分组末尾；顶层分组暂时记下挂载顺序与 `top/bottom` 偏好。
   - 把各分组的移动项按顺序 `InsertMenuItemW` 到对应 `group_menus[g]`。
6. **放回顶层菜单 `hMenu`**：
   - 先按原顺序把剩余未移动的 `Keep` 项插回 `hMenu`（此时 `hMenu` 中只剩未移动项？注意：第 4 步只摘除了「MoveTo」项，「Keep」项从头到尾**没被摘下**，一直留在 `hMenu` 原处！因此第 6 步**只需把顶层分组插入 `hMenu`**，Keep 项根本不用动！）。
   - **优化简化（关键）**：第 4 步只 `RemoveMenu` 移动项，所以 Keep 项（含系统核心项）完全没动过，连它们的字符串指针和自绘数据都零风险！只需在 `hMenu` 的索引 `0`（`top`）或末尾（`bottom`）用 `InsertMenuItemW` 插入存活顶层分组即可。
7. **清理多余分隔线**：对顶层 `hMenu` 以及每个我们创建的分组 `HMENU`（不递归进入原生第三方子菜单内部，只清理我们改过的层级）：
   - 扫描所有 `MFT_SEPARATOR`：若连续出现多个、或位于菜单首/尾，倒序用 `DeleteMenu` 删除。
   - 注意：只删除我们整理后产生的冗余分隔线——判断保守起见，对从未被移动过的原生相邻分隔线也按此标准清理是视觉优化且安全（分隔线无 `wID` 命令）。若 `bypass_on_shift` 触发则整段不执行，原生一个像素都不动。

> **空菜单保护**：若执行完整理后 `hMenu` 顶层项数为 0（例如规则把背景菜单全藏了），则不创建任何空菜单，直接放行原逻辑。另外若极端情况下误删了所有非隐藏项？`plan_menu` 单元测试保证只删显式 `hide` 的项。

## 5. 线程钩子与生命周期安全（hook.rs）

- 存储结构：纯 `thread_local!` + `Cell`（非 `RefCell`，因为回调可能嵌套在当前调用内触发）：
  - `PENDING_HMENU: Cell<isize>`：目标菜单句柄，0 表示无。
  - `HOOK_HANDLE: Cell<isize>`：`SetWindowsHookExW` 返回的句柄（isize）。
  - `HOOK_INSTALLED_AT: Cell<u32>`：安装时的 `GetTickCount()`。
- 安装：在 `QueryContextMenu` 中调用。若已有旧钩子（上次菜单异常未弹出残留），先 `UnhookWindowsHookEx` 旧句柄，再安装新钩子。
- 回调 `extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT`：
  - `code < 0` 或非目标消息：直接 `CallNextHookEx`。
  - 防超时自清：若 `GetTickCount().wrapping_sub(INSTALLED_AT) > 5000` → 卸载钩子、清空状态，走 `CallNextHookEx`。
  - 若 `code == HC_ACTION` 且 `msg.message == WM_INITMENUPOPUP` 且 `msg.wParam.0 == PENDING_HMENU.get()`：
    - **先卸载钩子并清零 `PENDING_HMENU`**（保证重入安全：即使清理菜单分隔线过程内部触发了什么消息，我们的钩子也已经不在了）。
    - 执行整理（外层包 `std::panic::catch_unwind` 防御任何意外 panic，出错时放弃本次整理，菜单原样弹出）。
  - 返回 `CallNextHookEx(HHOOK(null), code, wparam, lparam)`。
- `DllCanUnloadNow`：标准引用计数（`AtomicI32` 统计存活的 COM 对象与类工厂实例数），为 0 且当前无活跃钩子句柄时返回 `S_OK`，否则返回 `S_FALSE`。

## 6. COM 与注册表设计

- **CLSID**：`{49356C7A-23F9-4E77-B27C-549D7830AA46}`（本项目专用，与所有主流右键工具无冲突）。
- 实现接口：`IShellExtInit`、`IContextMenu`（经典接口，Explorer 会自动把 `QueryContextMenu` 聚合调用）。
- `QueryContextMenu` 参数处理：必须使用传入的 `hmenu` 参数登记钩子，返回 `0`（我们不添加自己的命令项，故偏移量为 0）。
- `GetCommandString` / `InvokeCommand`：返回 `E_INVALIDARG`（按 COM 契约，Explorer 不会把属于其他 handler 的命令路由给我们，因为我们返回 0 个命令偏移）。
- 注册路径（全部 `HKCU\Software\Classes`，无需管理员）：
  - `CLSID\{49356C7A-23F9-4E77-B27C-549D7830AA46}` → 默认值 `"MenuGlaze Context Menu"`，`InProcServer32` → DLL 绝对路径，`ThreadingModel` = `"Apartment"`。
  - `*\shellex\ContextMenuHandlers\MenuGlaze` → 默认值 `{CLSID}`
  - `Directory\shellex\ContextMenuHandlers\MenuGlaze` → 默认值 `{CLSID}`
  - `Directory\Background\shellex\ContextMenuHandlers\MenuGlaze` → 默认值 `{CLSID}`
  - `Drive\shellex\ContextMenuHandlers\MenuGlaze` → 默认值 `{CLSID}`
- DLL 导出同时支持 `regsvr32` 标准接口 `DllRegisterServer` / `DllUnregisterServer`，与 `cmenu.exe install/uninstall` 共用 `registry.rs` 代码，保证行为一致。

## 7. 工具链、构建与配置查找

### 7.1 编译与 GNU 链接链（免 Visual Studio）
- 编译目标：`x86_64-pc-windows-gnu`，链接器 `rust-lld`（仓库 `.cargo/config.toml` 仅写 `linker = "rust-lld"`，由 rustc 自动推断 GNU LLD flavor；不手动指定不稳定的 `-C linker-flavor=gnu-lld`）。
- **`dlltool` / `as` 依赖**：`windows` crate 的 `raw-dylib` 在 GNU target 下需要 `dlltool.exe` 生成导入库，而 `dlltool.exe` 内部会调用 GNU 汇编器 `as.exe` 并依赖 `libintl-8.dll` / `libiconv-2.dll` / `libz-1.dll` / `libzstd.dll` 运行时库。
  - 本机（农场主环境）全部装在 `D:\Apps\Code_tools` 下：工具链环境变量 `CARGO_HOME=D:\Apps\Code_tools\cargo`、`RUSTUP_HOME=D:\Apps\Code_tools\rustup`；MSYS2 `binutils` 及其运行时库解压到 `D:\Apps\Code_tools\mingw-binutils` 并加入用户 `PATH`。DLL 最终导入表仅包含 Windows 系统 DLL，分发时不携带任何 MSYS2 运行时。
- 纯 Rust 依赖：`windows` (0.62) + `windows-core` (0.62，供 `#[implement]` 宏展开引用)、`serde`、`toml`。
- 体积基线（Release LTO + strip）：`menuglaze_shell.dll` 约 **1.7 MB**，`cmenu.exe` 约 **739 KB**（满足 NFR DLL < 2MB）。
- crates.io 镜像仅配置在用户全局 `D:\Apps\Code_tools\cargo\config.toml`，不污染开源仓库。

### 7.2 配置文件查找顺序（config_store.rs）
依次探测，命中即停：
1. 环境变量 `MENU_GLAZE_CONFIG` 指定的完整路径（方便测试或高级用户多配置切换）；
2. 当前进程模块同目录下的 `menuglaze.toml`（当进程为 `explorer.exe` 时即 `%SystemRoot%\menuglaze.toml`，通常无写权限也不放这里）；
3. **注册表 `HKCU\Software\Classes\CLSID\{49356C7A-23F9-4E77-B27C-549D7830AA46}\InProcServer32` 指向的 DLL 所在目录**——关键回退：保证从 `cmenu.exe`（rlib 内嵌调用）或任意工作目录检查时，都能找到部署在 DLL 旁边的配置；
4. `%APPDATA%\MenuGlaze\menuglaze.toml`。

> 路径规范化注意：`std::fs::canonicalize` 在 Windows 上返回 `\\?\D:\...` verbatim 路径，写入 `InProcServer32` 或查找文件前必须通过 `registry::strip_verbatim_prefix` / `clean_abs_path` 剥离前缀，否则部分 Shell 加载器对 `\\?\` 路径处理不一致。

## 8. 验证体系（分层自动化测试）

| 层级 | 载体 | 覆盖点 |
| --- | --- | --- |
| 纯逻辑单测/集成测试 | `cargo test --workspace`（共 17 个测试，含伪随机 fuzz） | 规则优先级、分组祖先裁剪、任意 TOML 顺序映射、循环引用/重复 id 拒绝、通配符边界、命令 ID 多重集合零丢失、真实 Win32 `HMENU` 就地改组与幂等 |
| COM + 钩子 + 菜单冒烟 | `python scripts/com_smoke.py` | 从 HKCU 注册表 `CoCreateInstance` 加载已部署 DLL，`QueryContextMenu` 插 0 项返回 0，真实 `TrackPopupMenuEx` 触发 `WM_INITMENUPOPUP` 钩子完成分组 |
| 真实 Shell 菜单端到端 | `python scripts/real_menu_e2e.py` | 用 `SHCreateItemFromParsingName` + `IShellItem::BindToHandler(BHID_SFUIObject)` 取出目标文件**真实的 `IContextMenu` / `IDataObject`**（含本机 7-Zip、Bandizip、百度网盘、夸克网盘等全部第三方扩展），真实弹出菜单并截屏：普通模式顶层出现收纳分组且所有非零命令 ID 多重集合零丢失；物理按住 Shift 时 100% 透传（顶层标题顺序与基线逐项一致） |

> 兼容性排障记录：若被测系统安装了 Arke 且开启 `open_folders_in_arke`（或 `HKCU\Software\Classes\Folder\shell\open\command` 被第三方接管），直接拉起 `explorer.exe <path>` 的 `CabinetWClass` 窗口会被第三方文件管理器拦截关闭/重定向。因此仓库提供 `scripts/real_menu_e2e.py` 作为不干扰第三方桌面软件与桌面进程的原生菜单端到端验证方式。
