/// `cmenu install` 默认生成的 v0.2 懒加载配置。
///
/// 设计要点：
/// - 默认收纳压缩类与网盘类第三方扩展（均匹配 ContextMenuHandlers 子键名，跨电脑更通用）。
/// - 分组带图标，默认位置 `after_open`（紧跟「打开」项下方，独立成块，不抢「打开」位置）。
/// - 被收纳项写入 HKCU Shell Extensions\Blocked（全部在 HKCU，免管理员、可逆），
///   改动涉及名单时执行 `cmenu sync --restart-explorer` 生效；分组文字/图标/位置改动保存即生效。
pub const DEFAULT_CONFIG_TOML: &str = r#"# MenuGlaze 配置文件 (v0.2 懒加载模式)
# 核心机制：把选中的第三方右键扩展交给 HKCU Blocked 跳过首屏加载（冷启秒弹），
# 收纳进带图标的分组子菜单，鼠标悬停展开时现场加载执行。
# 安全逃生舱：按住 Shift 右键会把所有被跳过的扩展同步全量加载回来，一个不藏。

[general]
enabled = true          # 总开关：false 时完全透传原生菜单
bypass_on_shift = true  # 按住 Shift 右键时跳过收纳、全量还原被跳过的扩展项

[lazy]
enabled = true          # false 时 MenuGlaze 不插入任何分组、不干预菜单

# ==================== 分组定义 ====================
# position 取值：
#   "after_open"（默认）：放在「打开」下面一小块区域，上下用干净的分隔线隔开
#   "top"              ：放在菜单最顶端
#   "bottom"           ：放在菜单最底端
# parent：可选，填父分组 id 实现多级嵌套分组。
# icon：可选。内置图标名 "archive" / "cloud" / "folder" / "link" / "tools" / "internet"，
#       或 "stock:数字"（系统 SHSTOCKICONID 编号），或图标文件路径如 "C:\\icons\\zip.ico"。

[[groups]]
id = "compress"
title = "压缩与解压"
icon = "archive"
position = "after_open"

[[groups]]
id = "cloud"
title = "网盘与分享"
icon = "cloud"
position = "after_open"

# 多级嵌套分组示例（取消注释并给规则指定 group = "cloud_upload"）：
# [[groups]]
# id = "cloud_upload"
# title = "上传到网盘"
# parent = "cloud"
# icon = "cloud"
# position = "after_open"

# ==================== 扩展收纳规则 ====================
# match 匹配 ContextMenuHandlers 的注册子键名或 CLSID（大小写不敏感，支持 | 多模式和 * 通配）。
# 常见注册子键名参考：7-Zip、AABdzCtx（Bandizip）、YunShellExt（百度网盘）、
# Quark.ContextMenuExt / QuarkAI.ContextMenu（夸克）、FileSyncEx（OneDrive）等。
# action 可选值：
#   "group"（默认，需写 group）：收纳进指定分组，首屏跳过其 DLL 加载
#   "keep"                     ：保持原生同步加载，不进分组（放最上面优先保留常用项）
#   "block"                    ：日常彻底隐藏（Shift 右键仍可看到）
# 可选场景限制：types = ["file"|"dir"|"back"|"drive"]，exts = [".zip", ".rar"]，mode = "single"|"multiple"|"any"
# 注意：若某扩展因 types 限制在别的场景未进分组，MenuGlaze 会在该场景把它同步补回顶层，绝不会弄丢。

[[handlers]]
match = "7-Zip|WinRAR|Bandizip|AABdzCtx|好压|360压缩"
group = "compress"
action = "group"
types = ["file"]

[[handlers]]
match = "YunShellExt|Quark*|qingshellext|FileSyncEx|OneDrive|网盘|百度网盘"
group = "cloud"
action = "group"

# 常用项想保留在顶层原位、不参与懒加载？在上方规则之前加一条 action = "keep"：
# [[handlers]]
# match = "7-Zip"
# action = "keep"
"#;
