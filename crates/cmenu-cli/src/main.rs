use menuglaze_core::config::{parse_and_validate_toml, Config};
use menuglaze_core::default_config::DEFAULT_CONFIG_TOML;
use menuglaze_core::lazy_plan::desired_blocked_clsids;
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

            // v0.2：同步懒加载 Blocked 列表
            if let Ok(text) = std::fs::read_to_string(&cfg_path) {
                match parse_and_validate_toml(&text) {
                    Ok(cfg) => sync_blocked_with_config(&cfg),
                    Err(e) => eprintln!("配置解析失败，未同步 Blocked：{e}"),
                }
            }

            println!("\n注意：Blocked 名单变化需要重启 Windows 资源管理器后生效。");
            println!("可执行：cmenu.exe restart-explorer（或加 --restart-explorer 自动重启）");
            println!("恢复原生：按住 Shift 右键，或执行 cmenu.exe uninstall");
            if args.iter().any(|a| a == "--restart-explorer") {
                restart_explorer();
            }
            0
        }
        Err(e) => {
            eprintln!("注册失败：{e}");
            1
        }
    }
}

fn sync_blocked_with_config(cfg: &Config) {
    let candidates: Vec<_> = registry::enumerate_context_handlers()
        .into_iter()
        .filter(|c| {
            !registry::clsid_is_shared_shell_component(&menuglaze_core::lazy_plan::normalize_clsid(
                &c.clsid,
            ))
        })
        .collect();
    let desired = desired_blocked_clsids(&candidates, cfg);
    match registry::sync_managed_blocked(&desired) {
        Ok((added, removed)) => {
            let managed_now = registry::managed_blocked_clsids();
            println!(
                "懒加载首屏加速：同步 HKCU Blocked 完成（本次新增 {added}，移除 {removed}，当前托管共 {} 项）。",
                managed_now.len()
            );
            if !managed_now.is_empty() {
                for c in &managed_now {
                    println!("  - {c}");
                }
            }
        }
        Err(e) => eprintln!("同步 Blocked 失败：{e}"),
    }
}

fn cmd_sync(args: &[String]) -> i32 {
    let path = arg_value(args, "--config")
        .map(PathBuf::from)
        .or_else(config_store::find_config_path);
    let Some(path) = path else {
        eprintln!("未找到配置文件 menuglaze.toml，请先运行 cmenu install 或用 --config 指定路径。");
        return 1;
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("读取配置失败 {}: {e}", path.display());
            return 1;
        }
    };
    match parse_and_validate_toml(&text) {
        Ok(cfg) => {
            println!("按配置同步懒加载 Blocked：{}", path.display());
            sync_blocked_with_config(&cfg);
            if args.iter().any(|a| a == "--restart-explorer") {
                restart_explorer();
            } else {
                println!("提示：Blocked 变更需重启 Explorer 后对新菜单生效（cmenu sync --restart-explorer）。");
            }
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn cmd_uninstall(args: &[String]) -> i32 {
    match registry::unregister() {
        Ok(()) => {
            println!("已移除 MenuGlaze 的全部右键菜单注册项（HKCU）。");
            println!(
                "已清理 MenuGlaze 自己写入的全部 HKCU Blocked 值（用户原有 Blocked 项不受影响）。"
            );
            if args.iter().any(|a| a == "--restart-explorer") {
                restart_explorer();
            } else {
                println!("当前已加载的 DLL 与 Blocked 缓存将在下次资源管理器重启后释放。");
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
    if let Some(cfg) = config_store::get_active_config() {
        println!(
            "配置：general.enabled = {}，lazy.enabled = {}，分组 {} 个，handler 规则 {} 条",
            cfg.general.enabled,
            cfg.lazy.enabled,
            cfg.groups.len(),
            cfg.handlers.len()
        );
    }
    let managed = registry::managed_blocked_clsids();
    println!("MenuGlaze 托管的 HKCU Blocked 项（{} 个）：", managed.len());
    for c in &managed {
        println!("  - {c}");
    }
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
                    "  分组 {} 个，移动规则 {} 条，懒加载 handler 规则 {} 条",
                    cfg.groups.len(),
                    cfg.rules.len(),
                    cfg.handlers.len()
                );
                println!(
                    "  general.enabled = {}，lazy.enabled = {}",
                    cfg.general.enabled, cfg.lazy.enabled
                );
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

fn print_help() {
    println!("MenuGlaze 命令行工具 (cmenu)");
    println!("用法：");
    println!("  cmenu install [--dir <目录>] [--dll <dll路径>] [--restart-explorer]");
    println!("                                                安装并注册右键扩展，自动同步懒加载 Blocked");
    println!("  cmenu uninstall [--restart-explorer]          卸载并清理注册表与 MenuGlaze 托管的 Blocked");
    println!(
        "  cmenu sync [--config <路径>] [--restart-explorer]  按当前配置差量同步 HKCU Blocked"
    );
    println!("  cmenu status                                查看注册、配置与托管 Blocked 状态");
    println!("  cmenu check [配置文件路径]                  校验 TOML 配置合法性");
    println!(
        "  cmenu restart-explorer                      重启资源管理器（Blocked 变更需重启生效）"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(|s| s.as_str()) {
        Some("install") => cmd_install(&args[1..]),
        Some("uninstall") => cmd_uninstall(&args[1..]),
        Some("sync") => cmd_sync(&args[1..]),
        Some("status") => cmd_status(),
        Some("check") => cmd_check(&args[1..]),
        Some("restart-explorer") => {
            restart_explorer();
            0
        }
        Some("settings") => {
            let exe = exe_dir().join("menuglaze-settings.exe");
            if !exe.exists() {
                eprintln!("未找到设置中心程序：{}", exe.display());
                1
            } else {
                match Command::new(&exe).spawn() {
                    Ok(_) => 0,
                    Err(e) => {
                        eprintln!("启动设置中心失败：{e}");
                        1
                    }
                }
            }
        }
        Some("help") | Some("--help") | Some("-h") | None => {
            print_help();
            0
        }
        _ => {
            print_help();
            if !args.is_empty() {
                1
            } else {
                0
            }
        }
    };
    std::process::exit(code);
}
