/// `cmenu install` 默认生成的保守配置：只做分组移动，零 hide 隐藏。
pub const DEFAULT_CONFIG_TOML: &str = r#"# MenuGlaze 配置文件
# 修改保存后，下次右键自动生效（无需重启资源管理器）。
# 安全逃生舱：按住 Shift 右键可随时查看 100% 未改动的原生菜单（含隐藏项）。

[general]
enabled = true          # 总开关：false 时完全恢复原生行为
bypass_on_shift = true  # 按住 Shift 右键时跳过一切整理

# ==================== 分组定义 ====================
# id：唯一英文/拼音标识；title：菜单上显示的文字
# parent：可选，填父分组的 id 实现多级嵌套
# position："top"（放在原生项上方）或 "bottom"（放在原生项下方）

[[groups]]
id = "compress"
title = "压缩与解压"
position = "top"

[[groups]]
id = "cloud"
title = "网盘与分享"
position = "top"

# 二级分组示例（需要时可去掉开头的注释并给子规则使用）
# [[groups]]
# id = "cloud_upload"
# title = "上传到网盘"
# parent = "cloud"
# position = "top"

# ==================== 收纳规则 ====================
# 先命中先赢：上面的规则优先级高于下面的规则。
# match 支持 `|` 分隔多个关键词（大小写不敏感）和 `*` 通配符。
# 可选条件：types = ["file"|"dir"|"back"|"drive"]，mode = "single"|"multiple"|"any"

[[rules]]
match = "7-Zip|WinRAR|Bandizip|好压|360压缩|压缩|解压|Extract|Compress"
group = "compress"
action = "move"
types = ["file"]

[[rules]]
match = "百度网盘|夸克网盘|阿里云盘|115网盘|天翼云盘|OneDrive|坚果云"
group = "cloud"
action = "move"

# 隐藏项示例（默认不启用任何隐藏，想用时复制并去掉注释）：
# [[rules]]
# match = " unwanted app * "
# action = "hide"
"#;
