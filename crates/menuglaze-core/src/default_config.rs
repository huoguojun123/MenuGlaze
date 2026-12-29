/// `cmenu install` 与设置中心「恢复默认极简」生成的 v1.0 配置。
///
/// 设计原则（来自用户需求）：
/// - 默认最小化显示：核心系统项（打开、打开方式、剪切、复制、删除、属性）留顶层；
///   其余系统项（创建快捷方式、重命名、还原以前的版本、复制/移动到文件夹、发送到等）统一收进「系统选项」。
/// - 第三方扩展与静态动词统一管控，不按文件类型分配置：未在 `entries` 显式指定的 COM 扩展默认 Blocked
///   懒加载进自动建议分组或「更多工具」；未指定的静态项首帧前归入对应折叠分组。
/// - 所有归宿都可以在设置中心（menuglaze-settings.exe）逐项改成 `top`（顶层）/ `group`（分组）/ `hide`（隐藏），
///   写入 `[entries]` 表；按住 Shift 右键完全还原原生全量菜单。
pub const DEFAULT_CONFIG_TOML: &str = r##"# MenuGlaze 配置文件 (v1.0 统一管控 + 默认极简 + 原生设置中心)
# 推荐直接使用图形设置中心（menuglaze-settings.exe）调整右键项与分组，无需手改本文件。
# 优先级：entries 显式归宿 > handlers / rules 规则 > minimal 极简默认策略。
# 逃生舱：按住 Shift 右键完全绕过 MenuGlaze，恢复 Windows 原生全量菜单。

[general]
enabled = true
bypass_on_shift = true

[lazy]
enabled = true

[minimal]
enabled = true            # 默认最小化：只留核心系统项与干净折叠分组
system_group = "system"   # 非核心系统内置项（重命名/创建快捷方式/还原版本/发送到等）的归宿
other_group = "more"      # 未归类的第三方扩展与杂项的归宿
auto_classify = true      # 按名称自动建议分类到 压缩/网盘/分享/安全/工具，其余进 other_group

# ==================== 折叠分组定义 ====================
# 内置线性图标（自动适配系统深浅色主题）：archive(拉链文件)、cloud(云)、share(分享)、
# shield(盾牌)、tools(滑杆)、folder(文件夹)、more(四宫格)；也可用 "stock:N" 或 "C:\\a.ico"。
# 没有内容的分组会在首帧前自动裁剪，不显示空壳。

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
id = "tools"
title = "实用工具"
icon = "tools"
position = "after_open"

[[groups]]
id = "security"
title = "安全与解锁"
icon = "shield"
position = "after_open"

[[groups]]
id = "system"
title = "系统选项"
icon = "folder"
position = "after_open"

[[groups]]
id = "more"
title = "更多工具"
icon = "more"
position = "bottom"

# ==================== 已知第三方扩展自动归类（[[handlers]]） ====================
# action: "group"(懒加载收进分组) / "keep"(原生顶层保留) / "block"(日常隐藏)。
# 未列出的扩展在 minimal.enabled = true 时自动归类或收进「更多工具」。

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

# ==================== 统一右键项归宿（[entries]） ====================
# 由设置中心写入或手动指定，例如：
# [entries."handler:{AAAAAAAA-...}"]
# action = "top"            # 顶层显示
# [entries."sys:77"]        # 发送到
# action = "group"
# group = "system"
# [entries."sys:29"]        # 还原以前的版本
# action = "hide"           # 日常不显示（Shift 右键可见）
"##;
