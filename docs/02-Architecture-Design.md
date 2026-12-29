# MenuGlaze 系统架构与详细设计（v0.3）

对应需求基线：`docs/01-Requirements-SRS.md` (v0.3)

## 1. v0.1 → v0.2 → v0.3 架构演进

| 维度 | v0.1（已废弃方案） | v0.2（懒加载代理） | v0.3（当前架构：自适应分类 + Apple 风图标） |
| --- | --- | --- | --- |
| 介入时机 | `WM_INITMENUPOPUP`（扩展已全部执行完） | `HKCU Blocked` 跳过 + QCM 占位 + 子菜单 `WM_INITMENUPOPUP` 懒加载 | 在 v0.2 基础上增加**根菜单首帧 `WM_INITMENUPOPUP` 前置整理**（静态归类 + 空组裁剪） |
| 首屏第三方 DLL 开销 | 100% 照常加载 | 被收纳 CLSID 的 DLL 首屏不加载 | 默认覆盖 15 个 CLSID（含压缩、网盘、QQ、火绒、LockHunter、格式工厂等） |
| 静态菜单项归类 | 支持但太晚 | 不做（`planner.rs` 闲置） | `[[rules]]` 复用 `planner::plan_menu` 按标题归类，保留原 `wID`/图标/子菜单 |
| 场景作用域自适应 | 无 | 仅 `types`/`exts`/`mode` | 增加 `candidate_applies_to_scene` 按注册 scope 过滤（`Directory`/`Background` 等） |
| 分组外观 | 纯文字、硬塞索引 0 | stock 图标 + `after_open` 成块 | 自绘 Apple SF Symbols 风 SDF 抗锯齿线性图标 + 空组自动裁剪 + 分隔线精修 |
| 命令执行 | 原生项未动 | 懒加载项按区间代理转发 | 懒加载项代理转发；静态搬入项 `wID` 不变由 Explorer 原生执行 |

## 2. 总体数据流

```
┌──────────────────────────────────────────────────────────────────────────┐
│ 安装/同步阶段（cmenu.exe，普通用户权限，无需 UAC）                           │
│   cmenu install / cmenu sync                                              │
│     ├── registry::enumerate_context_handlers()  扫描 HKCU/HKLM 注册项       │
│     ├── desired_blocked_clsids(candidates, cfg) 先命中先赢，算 CLSID 集合    │
│     └── sync_managed_blocked(desired)                                       │
│           ├── 跳过兼任 ShellIconOverlay / CopyHook 的共享 CLSID              │
│           ├── 差量写 HKCU\...\Shell Extensions\Blocked（值名=CLSID，值="1"） │
│           └── 在 HKCU\Software\MenuGlaze\ManagedBlocked 记录账本            │
│   重启 Explorer → 新进程 shell32 读取 Blocked 缓存                          │
└──────────────────────────────────────────────────────────────────────────┘

┌──────────────────────────────────────────────────────────────────────────┐
│ Explorer.exe 右键热路径（UI STA 线程）                                     │
│                                                                          │
│   Explorer 枚举 ContextMenuHandlers                                       │
│     └── 命中 HKCU Blocked 的第三方 CLSID 被 Explorer 直接跳过（不加载 DLL） │
│                                                                          │
│   MenuGlaze COM 被调用：                                                   │
│   IShellExtInit::Initialize(pidlFolder, pdtobj, hkeyProgID)                │
│     ├── 计算 SceneContext（file/dir/back/drive、count、exts）              │
│     └── 保存 ILClone(pidlFolder)、克隆 IDataObject、借用 hkeyProgID         │
│          │                                                               │
│          ▼                                                               │
│   IContextMenu3::QueryContextMenu(hmenu, indexmenu, idCmdFirst, idCmdLast, uflags)│
│     ├── clear_session() 清理线程上次残留会话与钩子                         │
│     ├── remove_existing_mg_groups(hmenu)（按 MG_GROUP_MAGIC 去重）         │
│     ├── remove_previous_top_inserts(hmenu)（防多作用域重复补回）           │
│     ├── 分支 A：Shift 按下 & bypass_on_shift                             │
│     │     └── 同步 create_initialized_icm 加载全部 desired_blocked CLSID   │
│     │         插入顶层 indexmenu 起；分配槽位、记入 live_handlers；不装钩子 │
│     └── 分支 B：正常懒加载                                                │
│           ├── top_level_fallback 同步补回顶层（零丢失兜底）                 │
│           ├── 预建分组集合 = plan 存活组 ∪ [[rules]] Move 目标组（含祖先链） │
│           ├── 创建子 HMENU，分配每 handler 的 LazySlot(slot)               │
│           ├── 嵌套子分组挂父组；顶层分组按 position 成块插入                 │
│           │   （wID=0，SDF 自绘图标，MG_GROUP_MAGIC，上下分隔线）           │
│           └── 保存 LazySession（含 cfg/scene/group_submenus/root_arranged） │
│     返回 HRESULT(reserved)（reserved = next_slot * per_span）              │
│          │                                                               │
│          ▼                                                               │
│   根菜单首次 WM_INITMENUPOPUP（CallWndProc 先于窗口过程执行，零闪烁）       │
│     └── ensure_root_arranged → arrange_root_menu                           │
│           ├── plan_menu 按 [[rules]] 匹配根菜单顶层标题（跳过 MG_GROUP_MAGIC）│
│           ├── Move: RemoveMenu + InsertMenuItemW 原样搬入分组（保留 wID/图标）│
│           ├── Hide: RemoveMenu 移除（Shift 下不跑整理，天然仍可见）          │
│           ├── 自底向上多轮裁剪空组（无子项且 handlers 为空），DestroyMenu   │
│           └── tidy_submenu_separators(root) 折叠相邻/去首尾分隔线           │
│          │                                                               │
│          ▼                                                               │
│   用户悬停展开某分组子菜单 ──WM_INITMENUPOPUP──► 会话钩子（CallWndProc）    │
│     └── lazy::on_init_menu_popup(group_hmenu)                              │
│           ├── 确保根整理已完成；若组已因空被裁则 groups 查无此项直接返回     │
│           ├── 标记 loaded=true 防重入；若已有静态归入项且待加载非空则补分隔线│
│           ├── 循环：create_initialized_icm(clsid) → QueryContextMenu      │
│           │   （idcmdfirst + slot*per_span .. +per_span-1）               │
│           ├── 把 IContextMenu 引用写回 session.live_handlers[slot]         │
│           └── tidy_submenu_separators(group_hmenu)                         │
│          │                                                               │
│          ▼                                                               │
│   用户点击懒加载项（命令 wID 落在 [idCmdFirst, idCmdFirst+reserved) 区间）  │
│     Explorer 算出相对偏移 lpVerb = wID - idCmdFirst 并调用 MenuGlaze：      │
│       InvokeCommand(pici)                                                 │
│         ├── slot = offset / per_span, local = offset % per_span            │
│         ├── 克隆出对应 LiveHandler.icm 后释放 RefCell 借用                 │
│         └── 复制 pici（去 CMIC_MASK_UNICODE），lpVerb = local 转发执行！    │
│   自绘消息：HandleMenuMsg / HandleMenuMsg2 广播给当前已实例化的 handler     │
│          │                                                               │
│          ▼                                                               │
│   菜单关闭（WM_MENUSELECT 且 lParam==0）或 180s 超时 / 下次 QCM            │
│     └── clear_session()：卸载钩子，Drop LazySession（释放 COM 与 PIDL）     │
└──────────────────────────────────────────────────────────────────────────┘
```

## 3. Cargo Workspace 与模块划分

```
MenuGlaze/
├── Cargo.toml                  # workspace v0.2.0，release lto+strip，panic="unwind"
├── .cargo/config.toml          # x86_64-pc-windows-gnu + rust-lld
├── crates/
│   ├── menuglaze-core/         # 纯逻辑、零 Win32 依赖
│   │   └── src/
│   │       ├── config.rs       # Config / LazyConfig / GroupConfig(icon,position) / RuleConfig / HandlerRuleConfig
│   │       ├── lazy_plan.rs    # HandlerCandidate、candidate_applies_to_scene、plan_lazy、desired_blocked_clsids
│   │       ├── context.rs      # SceneContext / SceneKind
│   │       ├── matcher.rs      # * 通配与 | 多模式匹配
│   │       └── planner.rs      # CompiledConfig / plan_menu：标题规则匹配引擎（v0.3 复用于根菜单首帧静态归类）
│   ├── menuglaze-shell/        # cdylib：menuglaze_shell.dll
│   │   └── src/
│   │       ├── lib.rs          # DllMain、DllGetClassObject、DllCanUnloadNow、DllRegister/UnregisterServer
│   │       ├── com.rs          # #[implement(IShellExtInit, IContextMenu3)] 实现与类工厂
│   │       ├── lazy.rs         # LazySession、分组布局、arrange_root_menu 首帧整理、懒加载填充、命令/自绘转发
│   │       ├── hook.rs         # 会话期 WH_CALLWNDPROC 钩子（WM_INITMENUPOPUP / WM_MENUSELECT）
│   │       ├── icons.rs        # 纯 Rust SDF 矢量图标渲染器（8x8 超采样预乘 BGRA）+ stock/外部图标回退缓存
│   │       ├── config_store.rs # 返回 Arc<Config>，按 mtime/size 缓存与坏配置降级
│   │       └── registry.rs     # HKCU COM 注册、handlers 枚举、CLSID 解析、托管 Blocked 账本同步
│   └── cmenu-cli/              # bin：cmenu.exe（install/uninstall/sync/status/check/restart-explorer）
└── scripts/
    ├── com_smoke.py            # COM + 合成 HMENU 冒烟
    ├── real_menu_e2e.py        # 真实 Shell 菜单端到端（懒加载/转发/Shift/Blocked 卸载还原）
    ├── bench_coldstart.py      # 逐 handler 独立冷进程耗时排行
    └── bench_first_screen.py   # Blocked 开/关首屏 QueryContextMenu 中位数对比基准
```

## 4. 关键设计细节

### 4.1 命令 ID 区间数学与 `InvokeCommand` 契约
Windows Shell 的 `CDefContextMenu` 调度规则：
- Explorer 给每个 handler 传入相对偏移 `idCmdFirst`，handler 插入的命令项 `wID = idCmdFirst + 局部偏移`，并返回消耗的偏移数量 `count`。
- 用户点击 `wID` 时，Explorer 找到 `count` 覆盖该区间的 handler，调用其 `InvokeCommand`，并传 `lpVerb = (数值)(wID - 该 handler 的 idCmdFirst)`。

MenuGlaze 作为聚合代理严格遵循该契约：
1. MenuGlaze 收到 Explorer 的 `idcmdfirst`（记作 `B`），为槽位 `slot` 的 handler 调用 `QueryContextMenu` 时传入 `idcmdfirst = B + slot*per_span`。
2. 该 handler 的菜单项因此带 `wID = B + slot*per_span + local`。Explorer 计算出 `lpVerb = wID - B = slot*per_span + local` 传给 MenuGlaze。
3. MenuGlaze 计算 `slot = lpVerb / per_span`、`local = lpVerb % per_span`，转发 `lpVerb = local` 给槽位 `slot` 的 `icm->InvokeCommand`——正好等于该 handler 期望的局部偏移。
4. 同理，传给 handler 的 `idcmdfirst` 也是真实菜单 `wID` 的基准，因此 handler 内部用 `itemID - m_idCmdFirst` 处理 `WM_DRAWITEM` 自绘也能对上；MenuGlaze 同时实现 `IContextMenu2`/`IContextMenu3` 转发消息链。

### 4.2 重入安全与 COM 生命周期
- 第三方 `QueryContextMenu` 可能触发嵌套消息（例如它自己创建/查询菜单）。因此：
  - `on_init_menu_popup` 在调外部 COM **之前**就把分组 `loaded = true`，并设置线程 `BUSY` 标志；
  - 所有外部 COM 调用都在 `SESSION` `RefCell` 的 `borrow`/`borrow_mut` **释放后**执行；
  - 需要跨外部调用保持的数据（`pidl_folder` 用独立 `ILClone` 副本、`pdtobj` 克隆接口指针）先取到局部变量，用完再短暂借入写回结果；
  - 外部 COM 调用期间会话若已被清空（例如菜单提前关闭），写回时检测到 `session` 为 `None` 则直接安全丢弃本次克隆的 COM 引用，不 panic、不写野指针。
- `Drop for LazySession`：先 `live_handlers.clear()`（在 PIDL 与 `IDataObject` 仍存活时释放第三方 COM 对象），不调用 `DestroyMenu` 销毁分组子菜单句柄——子菜单属于根菜单 `HMENU` 树，由根菜单所有者销毁，避免双释放。仅在幂等移除旧分组（`remove_existing_mg_groups`）时，先 `RemoveMenu` 摘除再显式 `DestroyMenu` 被摘下的 `hSubMenu`，防止孤立子菜单泄漏。

### 4.3 多次 `QueryContextMenu` 与多作用域重复调用
MenuGlaze 注册了 `*`、`Directory`、`Directory\Background`、`Drive` 四个作用域：
- 文件右键只匹配 `*`；文件夹右键同时匹配 `*` 和 `Directory`，Explorer 会在同一个根 `hmenu` 上调用两次 MenuGlaze 实例的 `QueryContextMenu`。
- 防重复机制：
  - 分组项带 `dwItemData = MG_GROUP_MAGIC`：每次 `QueryContextMenu` 开头扫描顶层倒序移除旧分组项并 `DestroyMenu` 其子菜单。
  - 顶层同步补回项不能改第三方条目的 `dwItemData`，因此用线程局部 `LAST_TOP_INSERTS: (root_hmenu_ptr, Vec<wID>)` 记录上一次同步补回/Shift 插入的叶子命令 `wID`，下次调用仅移除同一根菜单上仍存在的匹配 `wID` 的叶子项，再插入新一批，幂等且不碰原生项。

### 4.4 `Blocked` 同步账本与保护规则
- 存储位置：`HKCU\Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked`，`REG_SZ` 值名 = 规范化大写 `{CLSID}`，数据 `"1"`。
- 账本：`HKCU\Software\MenuGlaze` 下 `ManagedBlocked`（`REG_SZ`，分号分隔 CLSID 列表）。
- 差量算法 `sync_managed_blocked(desired)`：
  1. 规范化并校验 `desired`，剔除 MenuGlaze 自身 CLSID 与共享壳组件 CLSID。
  2. 与注册表当前 `Blocked` 值名集合（同时兼容带/不带花括号写法）对比，缺的写入；与上次账本 `prev` 对比，`prev - target` 且当前存在的值删除；保留其他一切用户原有值。
  3. 写回新账本（为空则删除账本值）。
- 共享壳组件保护 `clsid_is_shared_shell_component`：扫描 `ShellIconOverlayIdentifiers`（子键默认值）、目录/文件夹 `CopyHookHandlers` 的值与默认值，若 CLSID 在其中出现则不加入 `Blocked`。确保云同步状态角标和文件夹拷贝钩子不被连带禁用。

### 4.5 钩子清理时机
- 会话钩子在非 Shift 模式且存在分组时安装，监听整个菜单生命周期：
  - `WM_INITMENUPOPUP`：调 `lazy::on_init_menu_popup(HMENU(msg.wParam.0))`（内部按是否属于会话分组子菜单及 `loaded` 标志过滤，无需维护根 HMENU 匹配）。
  - `WM_MENUSELECT` 且 `lParam == 0`（菜单关闭/取消）：调 `lazy::clear_session()` 卸载钩子并释放会话。
  - `GetTickCount` 超过 180 秒：兜底清理，防止异常未关闭路径残留。
- 注意 Shift 模式不安装会话钩子（同步补回不需要监听展开），但 `Shift` 下 `InvokeCommand` 依赖 `SESSION` 中 `live_handlers`——会话保留在 TLS 中直到下次 `QueryContextMenu` 开头 `clear_session()` 清理，期间 `live_handlers` 保持 COM 对象存活可供点击。

### 4.6 自绘线性图标与位图缓存（icons.rs）
- 内置 SF 风图标（`BuiltinIcon`：`Archive` / `Cloud` / `Share` / `Shield` / `Tools`）在 0..100 逻辑坐标系定义 `stroke_sdf`：基于线段/折线距离、圆角矩形 SDF、圆环距离以及平滑并集 `smin`/交集 `smax`（云朵轮廓圆平滑连接 + 平底切割），笔画端点与转角自然呈圆头。
- 渲染分辨率 `N = size * 8`（`size = clamp(SM_CXMENUCHECK, 16, 32)`），逐子像素计算距离得到 1 子像素宽的平滑覆盖率，8×8 box filter 降采样得到每输出像素 64 级 alpha；颜色为预乘 RGB（`channel * coverage`），打包为 `u32` 小端 BGRA 直接 `memcpy` 进 `CreateDIBSection(None, ...)` 的 `biHeight = -size` 32bpp 缓冲，无需 DC/`DrawIconEx` 转换，透明区域零黑边。
- 非内置图标（`stock:N`、外部路径、`folder` 等 stock 别名）仍走 `SHGetStockIconInfo` / `ExtractIconExW` → `DrawIconEx` 画入 DIB 路径。
- 生成的 `HBITMAP` 统一存于进程级 `Mutex<HashMap<String, isize>>` 缓存（存整数地址避免 `Send` 限制），菜单项引用缓存句柄；菜单销毁不会销毁 `hbmpItem`，进程内复用零 GDI 泄漏。

### 4.7 根菜单首帧整理的所有权与生命周期安全（arrange_root_menu）
- `WH_CALLWNDPROC` 在窗口过程收到 `WM_INITMENUPOPUP` **之前**运行，因此在根菜单首次绘制前完成所有搬动、裁剪和分隔线清理，用户不会看到条目跳动或空组闪现。
- 搬动 `hSubMenu` 的项只能用 `RemoveMenu`（仅分离菜单项，不销毁子菜单句柄），严禁 `DeleteMenu`（会连带销毁子菜单）。重插入时 `fMask` 显式包含 `MIIM_FTYPE|MIIM_STATE|MIIM_ID|MIIM_SUBMENU|MIIM_CHECKMARKS|MIIM_DATA|MIIM_BITMAP`（非 owner-draw 项再加 `MIIM_STRING`），保证原生命令 ID 与外观零丢失。
- 裁剪空组时通过「扫描父菜单项 `hSubMenu` 句柄值匹配」定位父菜单中的索引（不依赖可能已因兄弟项移除而变化的缓存索引），`RemoveMenu` 后 `DestroyMenu` 孤立子菜单，并同步从 `session.groups` / `group_parents` / `group_submenus` 移除，避免后续对该句柄触发懒加载或二次销毁。
- 配置与场景缓存于 `LazySession.cfg` / `session.scene`（QCM 时 `Arc<Config>` 克隆），根整理过程不读取注册表、不做文件 IO、不调用外部 COM（全程 `BUSY=true` 保护），毫秒级完成。

## 5. 工具链、构建与配置查找

### 5.1 编译与 GNU 链接链（免 Visual Studio）
- 编译目标 `x86_64-pc-windows-gnu`，链接器 `rust-lld`。
- `dlltool.exe` 与 `as.exe` 依赖 MSYS2 `mingw-w64-binutils` 及其运行时库。本机工具链全部位于 `D:\Apps\Code_tools`（`CARGO_HOME` / `RUSTUP_HOME` 均指向此处），不安装到 C 盘。
- crates.io 镜像仅在用户全局 `D:\Apps\Code_tools\cargo\config.toml` 配置，不污染开源仓库。

### 5.2 配置文件查找顺序（config_store.rs）
1. `MENU_GLAZE_CONFIG` 环境变量（测试/多配置切换）。
2. `dll_file_path()` 同目录 `menuglaze.toml`；查询注册表 `InProcServer32` 实际注册 DLL 同目录 `menuglaze.toml`。
3. `%APPDATA%\MenuGlaze\menuglaze.toml`。

路径规范：`strip_verbatim_prefix` 剥离 `\\?\` 与 `\\?\UNC\` 前缀，避免 Shell 加载器对 verbatim 路径处理不一致。

## 6. 验证体系（分层自动化测试）

| 层级 | 载体 | 覆盖点 |
| --- | --- | --- |
| Rust 单元与集成测试 | `cargo test --workspace` | 配置校验、通配符、`plan_lazy`（含 `candidate_applies_to_scene` 多作用域过滤、文件/文件夹/背景真实候选集规划）、SDF 图标不透明/半透明像素校验、`arrange_root_menu` 原 `wID`/子菜单保留与空组裁剪、命令区间路由与分隔线幂等清理 |
| 静态检查 | `cargo clippy --workspace --all-targets -- -D warnings` | 零警告门禁 |
| COM 冒烟 | `python scripts/com_smoke.py` | 合成菜单 `QueryContextMenu` 插分组、原命令 ID 保留、真实弹出关闭 |
| 真实 Shell 端到端 | `python scripts/real_menu_e2e.py` | 真实第三方扩展首屏跳过、5 个 SF 风图标分组齐全、`wID` 保留搬入静态项、纯懒加载组空子菜单与展开追加、`GetCommandString` 路由、Shift 原生还原、`uninstall`/`install` 托管 Blocked 精确差量、退出码 0 + PNG 截屏 |
| 性能基准 | `bench_coldstart.py` / `bench_first_screen.py` | 独立进程扩展冷启排行；Blocked 开/关 10 进程首屏 QCM 中位数对比（`finally` 精确恢复 Blocked） |

> 兼容性排障记录：若系统安装了 Arke 且开启 `open_folders_in_arke`（接管 `HKCU\Software\Classes\Folder\shell\open\command`），直接拉起独立 `explorer.exe` 文件夹窗口会被 Arke 接管。因此 E2E 测试直接通过 `SHCreateItemFromParsingName` + `IShellItem::BindToHandler(BHID_SFUIObject)` 获取真实 Shell `IContextMenu`/`IDataObject` 验证，不干扰桌面软件。

## 7. 已知边界与后续可扩展点

- `Blocked` 是 CLSID 粒度的全局壳扩展开关，因此「仅文件场景收纳、目录场景同步补回顶层」的目录场景仍需在 `QueryContextMenu` 同步加载一次补回项；追求极致首屏速度的用户可给规则去掉 `types` 限制使其全场景进懒加载分组。
- 静态 `shell\...` 注册表菜单项（非 COM `ContextMenuHandlers`）不走 `Blocked`；它们首屏不需要加载扩展 DLL，速度本身较快，v0.3 通过 `[[rules]]` 在内存菜单首帧前按标题归类（不写注册表、不改原 `wID`），未命中规则的原生静态项保留原位。
- `HandleMenuMsg2` 目前对已实例化 handler 做广播转发，若后续个别自绘扩展有特殊性能要求，可按 `WM_DRAWITEM`/`WM_MEASUREITEM` 的 `itemID` 区间精确分发。
