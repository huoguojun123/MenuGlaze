/// `cmenu install` 默认生成的懒加载 + 自适应分类配置。
///
/// 设计要点：
/// - `[[handlers]]` 管 COM `ContextMenuHandlers`：写 HKCU Blocked 跳过首屏 DLL 加载，悬停分组时懒加载。
/// - `[[rules]]` 管根菜单上的静态顶层项（如 `上传到夸克网盘` 这类静态 shell 动词）：按显示标题匹配，
///   在菜单首帧弹出前原样移入分组（完整保留原命令 ID、图标与子菜单），Explorer 仍按原逻辑执行。
/// - 自适应分类：按当前右键场景（文件/文件夹/盘符/背景、扩展名、单多选）自动匹配作用域与规则；
///   空分组（既无懒加载项也无归入项/子分组）在首帧弹出前自动裁剪消失，不留空壳。
/// - 视觉：分组带 Apple SF Symbols 风格单色线性矢量图标，统一 `after_open` 成块插入、分隔线干净。
pub const DEFAULT_CONFIG_TOML: &str = r##"# MenuGlaze 配置文件 (懒加载 + 自适应分类 + Apple 风分组)
# 两层规则分工：
#   [[handlers]]：管 COM 右键扩展（ContextMenuHandlers），跳过首屏加载、展开分组时才加载（省冷启）。
#   [[rules]]   ：管根菜单上的静态菜单文字（如 Quark.upload 这类注册表静态动词），首帧前按标题归类进分组。
# 安全逃生舱：按住 Shift 右键不建分组、不搬动静态项，并把被跳过的扩展同步加载回顶层。

[general]
enabled = true          # 总开关：false 时完全透传原生菜单
bypass_on_shift = true  # 按住 Shift 右键时完全还原原生布局

[lazy]
enabled = true

# ==================== 分组定义 ====================
# position: "after_open"（紧跟默认打开项成块）/ "top" / "bottom"；parent 可填父分组 id 做嵌套。
# icon（内置 SF Symbols 线性矢量图标，自绘抗锯齿）：
#   "archive"（归档盒·蓝）、"cloud"（云朵·蓝）、"share"（分享箭头·蓝）、
#   "shield"（盾牌对勾·绿）、"tools"（三滑杆·石板灰）；
#   也兼容 "stock:数字"（系统图标编号）或外部图标路径 "C:\\icons\\a.ico"。
# 分组若最终没有任何内容会自动隐藏，不必为不同文件类型手动开关分组。

[[groups]]
id = "compress"
title = "压缩与解压"
icon = "archive"
position = "after_open"

[[groups]]
id = "cloud"
title = "网盘与同步"
icon = "cloud"
position = "after_open"

[[groups]]
id = "share"
title = "分享与互传"
icon = "share"
position = "after_open"

[[groups]]
id = "security"
title = "安全与解锁"
icon = "shield"
position = "after_open"

[[groups]]
id = "tools"
title = "实用工具"
icon = "tools"
position = "after_open"

# 多级嵌套示例：在 [[groups]] 中给子组加 parent = "cloud" 即可，父组无自身内容但有子组时也会保留。
# [[groups]]
# id = "cloud_upload"
# title = "上传"
# parent = "cloud"
# icon = "cloud"

# ==================== COM 扩展懒加载收纳（[[handlers]]） ====================
# match 匹配 ContextMenuHandlers 注册子键名或 CLSID（大小写不敏感，支持 | 多模式和 * 通配）。
# action: "group"（默认，需写 group）| "keep"（原生首屏保留）| "block"（日常彻底隐藏，Shift 可见）。
# 可选场景限制：types = ["file"|"dir"|"back"|"drive"]，exts = [".zip", ".rar"]，mode = "single"|"multiple"|"any"。
# 若 handler 只在 Directory 注册，文件场景会自动忽略它，不会误塞进文件分组。

[[handlers]]
match = "7-Zip|WinRAR|Bandizip|AABdzCtx|好压|360压缩|PeaZip|WinZip"
group = "compress"
action = "group"

[[handlers]]
match = "YunShellExt|Quark*|qingshellext|qkdesktopshellext|FileSyncEx|OneDrive*"
group = "cloud"
action = "group"

[[handlers]]
match = "NTQQShellExt|MiDropExtMenu"
group = "share"
action = "group"

[[handlers]]
match = "HRShell|HRShredShell|LockHunterShellExt"
group = "security"
action = "group"

[[handlers]]
match = "FormatFactoryShell|Copy To|Move To"
group = "tools"
action = "group"

# ==================== 静态菜单文字自适应归类（[[rules]]） ====================
# match 匹配菜单项显示标题（大小写不敏感，含 * 走通配，不含 * 走子串包含）。
# action: "move"（默认，需写 group，保留原命令 ID/图标/子菜单）| "hide"（日常隐藏，Shift 仍显示）。
# 同样支持 types / exts / ext_match / mode 按场景过滤；规则先命中先赢，系统核心项不匹配即原样不动。

[[rules]]
match = "*上传到*网盘*|*上传至*网盘*"
action = "move"
group = "cloud"

[[rules]]
match = "*ToDesk*|*隔空传送*|*通过QQ发送*|*发送到QQ*"
action = "move"
group = "share"

# 规则只移动命中的项，未命中项完全留在原生位置不动；Shift 右键时所有规则不生效。
# 想把 Codex / Sublime Text / Cursor 等开发工具入口归成一组？自行添加：
# [[groups]]
# id = "dev"
# title = "开发工具"
# icon = "tools"
# [[rules]]
# match = "*Sublime Text*|*Cursor*|*ChatGPT*|*Code*"
# action = "move"
# group = "dev"
"##;
