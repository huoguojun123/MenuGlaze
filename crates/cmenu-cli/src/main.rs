use menuglaze_core::config::parse_and_validate_toml;
use menuglaze_core::default_config::DEFAULT_CONFIG_TOML;
use menuglaze_shell::{config_store, registry};
use std::path::{Path, PathBuf};
use std::process::Command;

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn clean_abs_path(p: &Path) -> PathBuf {
    let abs = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    PathBuf::from(registry::strip_verbatim_prefix(&abs.to_string_lossy()))
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn find_source_dll(explicit: Option<String>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Ok(clean_abs_path(&pb));
        }
        return Err(format!("指定的 DLL 不存在：{}", pb.display()));
    }
    let dir = exe_dir();
    for name in ["menuglaze-shell.dll", "menuglaze_shell.dll"] {
        let cand = dir.join(name);
        if cand.exists() {
            return Ok(clean_abs_path(&cand));
        }
    }
    Err(format!(
        "未在 {} 找到 menuglaze-shell.dll 或 menuglaze_shell.dll，请用 --dll <路径> 指定",
        dir.display()
    ))
}

fn cmd_install(args: &[String]) -> i32 {
    let dir = arg_value(args, "--dir")
        .map(PathBuf::from)
        .unwrap_or_else(exe_dir);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("创建目录失败 {}: {e}", dir.display());
        return 1;
    }
    let dir = clean_abs_path(&dir);
    let src = match find_source_dll(arg_value(args, "--dll")) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let dest = dir.join("menuglaze-shell.dll");
    if clean_abs_path(&src) != clean_abs_path(&dest) {
        if let Err(e) = std::fs::copy(&src, &dest) {
            eprintln!(
                "复制 DLL 失败 ({} -> {}): {e}",
                src.display(),
                dest.display()
            );
            eprintln!(
                "提示：若旧 DLL 正被资源管理器占用，请先执行 cmenu uninstall --restart-explorer"
            );
            return 1;
        }
    }

    let cfg_path = dir.join("menuglaze.toml");
    if !cfg_path.exists() {
        if let Err(e) = std::fs::write(&cfg_path, DEFAULT_CONFIG_TOML) {
            eprintln!("写入默认配置失败 {}: {e}", cfg_path.display());
            return 1;
        }
        println!("已生成默认配置：{}", cfg_path.display());
    } else {
        println!("保留现有配置：{}", cfg_path.display());
    }

    match registry::register(&dest) {
        Ok(()) => {
            println!("安装成功！DLL 路径：{}", dest.display());
            println!("已写入当前用户注册表（HKCU，无需管理员）：");
            for (name, ok) in registry::registration_status() {
                println!("  [{}] {}", if ok { "OK" } else { "--" }, name);
            }
            println!("\n注意：需要重启 Windows 资源管理器后新扩展才会被加载。");
            println!("可执行：cmenu.exe restart-explorer");
            println!("恢复原生：按住 Shift 右键，或执行 cmenu.exe uninstall");
            0
        }
        Err(e) => {
            eprintln!("注册失败：{e}");
            1
        }
    }
}

fn cmd_uninstall(args: &[String]) -> i32 {
    match registry::unregister() {
        Ok(()) => {
            println!("已移除 MenuGlaze 的全部右键菜单注册项（HKCU）。");
            if args.iter().any(|a| a == "--restart-explorer") {
                restart_explorer();
            } else {
                println!("当前已加载的 DLL 将在下次资源管理器重启后释放。");
            }
            0
        }
        Err(e) => {
            eprintln!("卸载失败：{e}");
            1
        }
    }
}

fn restart_explorer() {
    println!("正在重启资源管理器…");
    let _ = Command::new("taskkill")
        .args(["/IM", "explorer.exe", "/F"])
        .status();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let _ = Command::new("explorer.exe").spawn();
    println!("已重新启动 explorer.exe。");
}

fn cmd_status() -> i32 {
    println!("MenuGlaze 注册状态：");
    for (name, ok) in registry::registration_status() {
        println!("  [{}] {}", if ok { "已注册" } else { "未注册" }, name);
    }
    println!(
        "当前生效配置文件：{}",
        config_store::find_config_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "未找到（使用默认原生菜单）".into())
    );
    0
}

fn cmd_check(args: &[String]) -> i32 {
    let path = args
        .first()
        .map(PathBuf::from)
        .or_else(config_store::find_config_path);
    let Some(path) = path else {
        eprintln!("未指定配置文件路径，且未找到默认配置文件。");
        return 1;
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => match parse_and_validate_toml(&text) {
            Ok(cfg) => {
                println!("配置校验通过：{}", path.display());
                println!(
                    "  分组 {} 个，规则 {} 条",
                    cfg.groups.len(),
                    cfg.rules.len()
                );
                println!("  enabled = {}", cfg.general.enabled);
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        Err(e) => {
            eprintln!("读取配置失败 {}: {e}", path.display());
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(|s| s.as_str()) {
        Some("install") => cmd_install(&args[1..]),
        Some("uninstall") => cmd_uninstall(&args[1..]),
        Some("status") => cmd_status(),
        Some("check") => cmd_check(&args[1..]),
        Some("restart-explorer") => {
            restart_explorer();
            0
        }
        Some("help") | Some("--help") | Some("-h") | None => {
            println!("MenuGlaze 命令行工具 (cmenu)");
            println!("用法：");
            println!("  cmenu install [--dir <目录>] [--dll <dll路径>]  安装并注册右键扩展（HKCU，免管理员）");
            println!("  cmenu uninstall [--restart-explorer]            卸载并清理注册表");
            println!("  cmenu status                                  查看注册与配置状态");
            println!("  cmenu check [配置文件路径]                    校验 TOML 配置合法性");
            println!("  cmenu restart-explorer                        重启资源管理器");
            0
        }
        _ => {
            println!("MenuGlaze 命令行工具 (cmenu)");
            println!("用法：");
            println!("  cmenu install [--dir <目录>] [--dll <dll路径>]  安装并注册右键扩展（HKCU，免管理员）");
            println!("  cmenu uninstall [--restart-explorer]            卸载并清理注册表");
            println!("  cmenu status                                  查看注册与配置状态");
            println!("  cmenu check [配置文件路径]                    校验 TOML 配置合法性");
            println!("  cmenu restart-explorer                        重启资源管理器");
            if !args.is_empty() {
                1
            } else {
                0
            }
        }
    };
    std::process::exit(code);
}
