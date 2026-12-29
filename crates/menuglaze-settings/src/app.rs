use crate::scan::{hbitmap_to_icon_rgba, CatalogItem, ScanOutput, SourceKind};
use eframe::egui::{self, Color32, TextureHandle};
use menuglaze_core::config::{
    parse_and_validate_toml, Config, EntryAction, EntrySetting, Position,
};
use menuglaze_core::context::SceneContext;
use menuglaze_core::default_config::DEFAULT_CONFIG_TOML;
use menuglaze_core::lazy_plan::{
    desired_blocked_clsids, normalize_clsid, plan_lazy, HandlerCandidate,
};
use menuglaze_core::unified::{
    handler_block_policy, plan_root_decision, top_handler_protect_patterns, HandlerBlockPolicy,
    RootDecision,
};
use menuglaze_shell::{config_store, icons as mg_icons, registry};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

const GITHUB_URL: &str = "https://github.com/huoguojun123/MenuGlaze";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Items,
    Groups,
    General,
}

struct PreviewGroupItem {
    id: String,
    title: String,
    icon_spec: String,
    members: Vec<String>,
    pos: Position,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterMode {
    All,
    Top,
    Grouped,
    Hidden,
}

impl FilterMode {
    fn label(self) -> &'static str {
        match self {
            Self::All => "全部归宿",
            Self::Top => "顶层显示",
            Self::Grouped => "收进分组",
            Self::Hidden => "不显示",
        }
    }
}

pub struct SettingsApp {
    cfg_path: PathBuf,
    working: Config,
    dirty: bool,
    tab: Tab,
    catalog: Vec<CatalogItem>,
    candidates: Vec<HandlerCandidate>,
    textures: HashMap<String, TextureHandle>,
    group_icon_cache: HashMap<String, TextureHandle>,
    scan_rx: Option<Receiver<ScanOutput>>,
    scanning: bool,
    search: String,
    filter: FilterMode,
    status_msg: String,
    status_error: bool,
    auto_restart: bool,
    preview_dark: bool,
    preview_selected_group: Option<String>,
    gui_dark: bool,
    confirm_reset_all: bool,
}

fn resolve_cfg_path() -> PathBuf {
    if let Some(p) = config_store::find_config_path() {
        return p;
    }
    if let Some(dll) = registry::registered_dll_path() {
        let clean = PathBuf::from(registry::strip_verbatim_prefix(&dll));
        if let Some(dir) = clean.parent() {
            return dir.join("menuglaze.toml");
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("menuglaze.toml")
}

fn load_cfg(path: &Path) -> (Config, String) {
    if path.exists() {
        if let Ok(txt) = std::fs::read_to_string(path) {
            if let Ok(cfg) = parse_and_validate_toml(&txt) {
                return (cfg, format!("已加载配置：{}", path.display()));
            }
        }
        return (
            default_config(),
            "现有配置无法解析，已在内存中载入默认极简预设（点击“应用更改”覆盖）".into(),
        );
    }
    (
        default_config(),
        format!(
            "未找到配置文件，已使用默认极简预设；保存位置：{}",
            path.display()
        ),
    )
}

fn default_config() -> Config {
    parse_and_validate_toml(DEFAULT_CONFIG_TOML).expect("内置默认配置应始终合法")
}

pub fn apply_ui_style(ctx: &egui::Context, dark: bool) {
    if dark {
        ctx.set_visuals(egui::Visuals::dark());
    } else {
        ctx.set_visuals(egui::Visuals::light());
    }
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 7.0);
        s.spacing.interact_size.y = 26.0;
    });
}

impl SettingsApp {
    pub fn new(cc: &eframe::CreationContext<'_>, dark_ui: bool, dark_preview: bool) -> Self {
        install_fonts(&cc.egui_ctx);
        apply_ui_style(&cc.egui_ctx, dark_ui);
        let cfg_path = resolve_cfg_path();
        let (working, msg) = load_cfg(&cfg_path);
        let mut app = Self {
            cfg_path,
            working,
            dirty: false,
            tab: Tab::Items,
            catalog: Vec::new(),
            candidates: Vec::new(),
            textures: HashMap::new(),
            group_icon_cache: HashMap::new(),
            scan_rx: None,
            scanning: false,
            search: String::new(),
            filter: FilterMode::All,
            status_msg: msg,
            status_error: false,
            auto_restart: true,
            preview_dark: dark_preview,
            preview_selected_group: None,
            gui_dark: dark_ui,
            confirm_reset_all: false,
        };
        app.start_scan();
        // 首次启动顺手确保桌面快捷方式存在，方便用户以后直接点开
        ensure_desktop_shortcut();
        app
    }

    fn start_scan(&mut self) {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let out = crate::scan::run_scan();
            let _ = tx.send(out);
        });
        self.scan_rx = Some(rx);
        self.scanning = true;
    }

    fn ingest_scan(&mut self, out: ScanOutput, ctx: &egui::Context) {
        for it in &out.items {
            if let Some(ic) = &it.icon_rgba {
                let key = format!("item:{}", it.uid);
                self.textures.entry(key.clone()).or_insert_with(|| {
                    ctx.load_texture(
                        key,
                        egui::ColorImage::from_rgba_unmultiplied([ic.w, ic.h], &ic.rgba),
                        egui::TextureOptions::LINEAR,
                    )
                });
            }
        }
        self.catalog = out.items;
        self.candidates = out.candidates;
        self.scanning = false;
    }

    fn group_index(&self, gid: &str) -> Option<usize> {
        self.working.groups.iter().position(|g| g.id == gid)
    }

    /// 返回下拉框选中索引：0=顶层，1..=n=分组下标+1，n+1=隐藏。
    fn choice_for(&self, it: &CatalogItem) -> usize {
        let hide_idx = self.working.groups.len() + 1;
        if it.kind == SourceKind::Extension {
            if it.is_shared_component {
                return 0;
            }
            let (pol, _) = handler_block_policy(&it.handler_name, &it.clsid, &self.working);
            return match pol {
                HandlerBlockPolicy::NativeTop => 0,
                HandlerBlockPolicy::Blocked(None) => hide_idx,
                HandlerBlockPolicy::Blocked(Some(g)) => {
                    self.group_index(&g).map(|i| i + 1).unwrap_or(0)
                }
            };
        }
        let sc = SceneContext::file_single(".lnk");
        match plan_root_decision(
            it.w_id,
            it.is_default,
            &it.raw_title,
            &self.working,
            &sc,
            &[],
        ) {
            RootDecision::Keep => 0,
            RootDecision::Hide => hide_idx,
            RootDecision::MoveTo(g) => self.group_index(&g).map(|i| i + 1).unwrap_or(0),
        }
    }

    fn set_choice(&mut self, it: &CatalogItem, idx: usize) {
        let n = self.working.groups.len();
        let setting = if it.kind == SourceKind::Extension && it.is_shared_component {
            return;
        } else if idx == 0 {
            EntrySetting {
                action: EntryAction::Top,
                group: None,
            }
        } else if idx <= n {
            EntrySetting {
                action: EntryAction::Group,
                group: Some(self.working.groups[idx - 1].id.clone()),
            }
        } else {
            EntrySetting {
                action: EntryAction::Hide,
                group: None,
            }
        };
        self.working.entries.insert(it.uid.clone(), setting);
        self.dirty = true;
    }

    fn set_status(&mut self, msg: String, is_err: bool) {
        self.status_msg = msg;
        self.status_error = is_err;
    }

    fn apply_changes(&mut self) {
        if let Err(e) = self.working.validate() {
            self.set_status(format!("配置校验失败：{e}"), true);
            return;
        }
        let header =
            "# MenuGlaze 配置文件 — 由 MenuGlaze 设置中心（menuglaze-settings.exe）生成/维护\n\
                      # 也可手改；按住 Shift 右键始终恢复 Windows 原生全量菜单。\n";
        let body = match toml::to_string_pretty(&self.working) {
            Ok(b) => b,
            Err(e) => {
                self.set_status(format!("序列化配置失败：{e}"), true);
                return;
            }
        };
        if let Some(dir) = self.cfg_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(old) = std::fs::read_to_string(&self.cfg_path) {
            let _ = std::fs::write(self.cfg_path.with_extension("toml.gui-bak"), old);
        }
        if let Err(e) = std::fs::write(&self.cfg_path, format!("{header}{body}")) {
            self.set_status(format!("写入配置失败：{e}"), true);
            return;
        }

        // 直接同步 Blocked（与 cmenu sync 完全一致的共享组件过滤规则）
        let filtered_cands: Vec<HandlerCandidate> = self
            .candidates
            .iter()
            .filter(|c| !registry::clsid_is_shared_shell_component(&normalize_clsid(&c.clsid)))
            .cloned()
            .collect();
        let desired = desired_blocked_clsids(&filtered_cands, &self.working);
        let sync_res = registry::sync_managed_blocked(&desired);
        self.dirty = false;

        match sync_res {
            Ok((added, removed)) => {
                if (added > 0 || removed > 0) && self.auto_restart {
                    match restart_explorer_safe() {
                        Ok(()) => self.set_status(
                            format!(
                                "已应用！加速名单变更（+{added}/-{removed}），已重启资源管理器并生效。按住 Shift 右键可找回完整菜单。"
                            ),
                            false,
                        ),
                        Err(e) => self.set_status(
                            format!("配置与加速名单已保存，但重启资源管理器失败：{e}。请手动重启或注销重登。"),
                            true,
                        ),
                    }
                } else if added > 0 || removed > 0 {
                    self.set_status(
                        format!("已保存并同步加速名单（+{added}/-{removed}）。重启资源管理器后首屏加载变化生效（分组/静态项调整已立即生效）。"),
                        false,
                    );
                } else {
                    self.set_status(
                        "已应用并生效！分组归属与顶层显示调整下次右键立即生效（无需重启资源管理器）。".into(),
                        false,
                    );
                }
            }
            Err(e) => self.set_status(format!("配置已写入，但同步 Blocked 失败：{e}"), true),
        }
    }

    fn group_icon_texture(
        &mut self,
        ctx: &egui::Context,
        spec: &str,
        dark: bool,
    ) -> Option<TextureHandle> {
        let key = format!("{spec}|dark={dark}");
        if let Some(t) = self.group_icon_cache.get(&key) {
            return Some(t.clone());
        }
        let hbmp = mg_icons::menu_icon_for_theme(Some(spec), !dark)?;
        let rgba = unsafe { hbitmap_to_icon_rgba(hbmp) }?;
        let tex = ctx.load_texture(
            format!("gicon:{key}"),
            egui::ColorImage::from_rgba_unmultiplied([rgba.w, rgba.h], &rgba.rgba),
            egui::TextureOptions::LINEAR,
        );
        self.group_icon_cache.insert(key, tex.clone());
        Some(tex)
    }
}

fn install_fonts(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\Deng.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
    ];
    for p in candidates {
        if let Ok(bytes) = std::fs::read(p) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "cn_main".to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(fam)
                    .or_default()
                    .insert(0, "cn_main".to_owned());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
}

pub fn restart_explorer_safe() -> Result<(), String> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut tk = Command::new("taskkill");
    tk.args(["/IM", "explorer.exe", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    tk.creation_flags(CREATE_NO_WINDOW);
    let _ = tk.status();

    std::thread::sleep(Duration::from_millis(650));

    let mut ex = Command::new("explorer.exe");
    ex.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    ex.spawn()
        .map_err(|e| format!("启动 explorer.exe 失败：{e}"))?;
    Ok(())
}

fn create_shortcut_lnk(lnk_path: &Path, target_exe: &Path) -> Result<(), String> {
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("创建 IShellLinkW 失败：{e}"))?;
        let target_w: Vec<u16> = target_exe
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        link.SetPath(PCWSTR(target_w.as_ptr()))
            .map_err(|e| format!("SetPath 失败：{e}"))?;
        let icon_w = target_w.clone();
        link.SetIconLocation(PCWSTR(icon_w.as_ptr()), 0)
            .map_err(|e| format!("SetIconLocation 失败：{e}"))?;
        let pf: IPersistFile = link
            .cast()
            .map_err(|e| format!("获取 IPersistFile 失败：{e}"))?;
        let lnk_w: Vec<u16> = lnk_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        pf.Save(PCWSTR(lnk_w.as_ptr()), true)
            .map_err(|e| format!("保存快捷方式失败：{e}"))?;
    }
    Ok(())
}

fn real_desktop_dir() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{SHGetSpecialFolderPathW, CSIDL_DESKTOPDIRECTORY};
    let mut buf = [0u16; 260];
    let ok =
        unsafe { SHGetSpecialFolderPathW(None, &mut buf, CSIDL_DESKTOPDIRECTORY as i32, true) };
    if !ok.as_bool() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
}

pub fn ensure_desktop_shortcut() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(desktop) = real_desktop_dir() else {
        return;
    };
    let lnk = desktop.join("MenuGlaze 设置.lnk");
    if !lnk.exists() {
        let _ = create_shortcut_lnk(&lnk, &exe);
    }
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(rx) = &self.scan_rx {
            if let Ok(out) = rx.try_recv() {
                self.ingest_scan(out, ctx);
                self.scan_rx = None;
            }
        }

        // 顶栏
        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("MenuGlaze 设置中心")
                        .size(20.0)
                        .strong(),
                );
                ui.add_space(12.0);
                for (label, t) in [
                    ("  右键项管理  ", Tab::Items),
                    ("  分组与布局  ", Tab::Groups),
                    ("  通用与生效  ", Tab::General),
                ] {
                    if ui.selectable_label(self.tab == t, label).clicked() {
                        self.tab = t;
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let apply_label = if self.dirty {
                        "● 应用更改"
                    } else {
                        "应用更改"
                    };
                    let btn = egui::Button::new(
                        egui::RichText::new(apply_label)
                            .color(Color32::WHITE)
                            .strong(),
                    )
                    .fill(Color32::from_rgb(0, 122, 255))
                    .min_size(egui::vec2(108.0, 30.0));
                    if ui
                        .add(btn)
                        .on_hover_text("写入配置、同步懒加载加速名单并在需要时重启资源管理器")
                        .clicked()
                    {
                        self.apply_changes();
                    }
                    ui.add_space(8.0);
                    if ui
                        .button(if self.gui_dark {
                            "浅色界面"
                        } else {
                            "深色界面"
                        })
                        .clicked()
                    {
                        self.gui_dark = !self.gui_dark;
                        apply_ui_style(ctx, self.gui_dark);
                    }
                });
            });
            ui.add_space(4.0);
            ui.separator();
        });

        // 状态栏
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                let col = if self.status_error {
                    Color32::from_rgb(220, 50, 50)
                } else {
                    ui.visuals().weak_text_color()
                };
                ui.label(egui::RichText::new(&self.status_msg).size(12.0).color(col));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("开源仓库 ↗").clicked() {
                        let _ = open_in_shell(GITHUB_URL);
                    }
                    ui.label(
                        egui::RichText::new("按住 Shift + 右键 = 始终显示原生完整菜单").size(12.0),
                    );
                });
            });
        });

        match self.tab {
            Tab::Items => self.ui_items_tab(ctx),
            Tab::Groups => self.ui_groups_tab(ctx),
            Tab::General => self.ui_general_tab(ctx),
        }
    }
}

fn open_in_shell(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    let mut c = Command::new("rundll32");
    c.args(["url.dll,FileProtocolHandler", url]);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    c.spawn().map(|_| ()).map_err(|e| e.to_string())
}

impl SettingsApp {
    fn ui_items_tab(&mut self, ctx: &egui::Context) {
        // 右侧实时预览栏
        egui::SidePanel::right("preview_panel")
            .resizable(false)
            .default_width(312.0)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                self.ui_preview_panel(ctx, ui);
            });

        // 左侧筛选工具栏
        egui::TopBottomPanel::top("items_toolbar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("搜索：");
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("输入名称 / CLSID / 来源…")
                        .desired_width(230.0),
                );
                ui.separator();
                egui::ComboBox::from_id_salt("filter_cb")
                    .selected_text(self.filter.label())
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.filter, FilterMode::All, "全部归宿");
                        ui.selectable_value(&mut self.filter, FilterMode::Top, "顶层显示");
                        ui.selectable_value(&mut self.filter, FilterMode::Grouped, "收进分组");
                        ui.selectable_value(&mut self.filter, FilterMode::Hidden, "不显示");
                    });
                if ui.button("重新扫描右键项").clicked() {
                    self.start_scan();
                }
                if self.scanning {
                    ui.spinner();
                    ui.label("正在后台扫描本机右键扩展与样本菜单…");
                } else {
                    ui.label(format!(
                        "共 {} 项（统一管控，跨文件/软件通用）",
                        self.catalog.len()
                    ));
                }
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.catalog.is_empty() && self.scanning {
                ui.centered_and_justified(|ui| {
                    ui.label("正在扫描本机右键菜单项与图标，请稍候（约 3~10 秒）…");
                });
                return;
            }

            let search_lc = self.search.trim().to_lowercase();
            let n = self.working.groups.len();
            let hide_idx = n + 1;
            let group_names: Vec<String> = self.working.groups.iter().map(|g| g.title.clone()).collect();
            let mut changes: Vec<(CatalogItem, usize)> = Vec::new();

            let text_main = ui.visuals().strong_text_color();
            let text_weak = ui.visuals().weak_text_color();
            let card_bg = if self.gui_dark {
                Color32::from_rgb(38, 38, 42)
            } else {
                Color32::from_rgb(255, 255, 255)
            };
            let page_bg = if self.gui_dark {
                Color32::from_rgb(28, 28, 30)
            } else {
                Color32::from_rgb(245, 245, 247)
            };
            ui.painter()
                .rect_filled(ui.max_rect(), 0.0, page_bg);

            egui::ScrollArea::vertical().show(ui, |ui| {
                for it in &self.catalog {
                    let choice = self.choice_for(it);
                    if self.filter != FilterMode::All {
                        let ok = match self.filter {
                            FilterMode::Top => choice == 0,
                            FilterMode::Grouped => choice > 0 && choice <= n,
                            FilterMode::Hidden => choice == hide_idx,
                            FilterMode::All => true,
                        };
                        if !ok {
                            continue;
                        }
                    }
                    if !search_lc.is_empty() {
                        let hay = format!(
                            "{} {} {} {}",
                            it.label.to_lowercase(),
                            it.uid.to_lowercase(),
                            it.handler_name.to_lowercase(),
                            it.scenes.join(" ").to_lowercase()
                        );
                        if !hay.contains(&search_lc) {
                            continue;
                        }
                    }

                    egui::Frame::default()
                        .fill(card_bg)
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            if self.gui_dark {
                                Color32::from_rgb(58, 58, 64)
                            } else {
                                Color32::from_rgb(230, 230, 235)
                            },
                        ))
                        .corner_radius(8.0_f32)
                        .inner_margin(egui::Margin::same(9))
                        .show(ui, |ui| {
                            ui.set_min_height(34.0);
                            ui.horizontal(|ui| {
                                // 图标
                                let key = format!("item:{}", it.uid);
                                if let Some(tex) = self.textures.get(&key) {
                                    ui.image((tex.id(), egui::vec2(22.0, 22.0)));
                                } else {
                                    let (r, _) = ui.allocate_exact_size(
                                        egui::vec2(22.0, 22.0),
                                        egui::Sense::hover(),
                                    );
                                    let col = match it.kind {
                                        SourceKind::System => Color32::from_rgb(90, 140, 200),
                                        SourceKind::Extension => Color32::from_rgb(52, 199, 89),
                                        SourceKind::StaticVerb => Color32::from_rgb(160, 150, 130),
                                    };
                                    ui.painter().circle_filled(r.center(), 8.0, col);
                                }
                                ui.add_space(4.0);

                                // 名称与徽标
                                ui.vertical(|ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            egui::RichText::new(&it.label)
                                                .size(14.0)
                                                .strong()
                                                .color(text_main),
                                        );
                                        let (badge, bcol) = match it.kind {
                                            SourceKind::Extension => {
                                                if it.is_shared_component {
                                                    ("图标角标共享组件", Color32::from_rgb(200, 130, 20))
                                                } else if is_windows_builtin_handler(&it.handler_name) {
                                                    ("系统扩展", Color32::from_rgb(0, 115, 200))
                                                } else {
                                                    ("第三方扩展", Color32::from_rgb(52, 140, 90))
                                                }
                                            }
                                            SourceKind::System => {
                                                ("系统内置", Color32::from_rgb(0, 115, 200))
                                            }
                                            SourceKind::StaticVerb => {
                                                ("菜单项", Color32::from_rgb(130, 120, 150))
                                            }
                                        };
                                        ui.label(
                                            egui::RichText::new(badge).size(11.0).color(bcol),
                                        );
                                        if !it.scenes.is_empty() {
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "出现于：{}",
                                                    it.scenes.join(" / ")
                                                ))
                                                .size(11.0)
                                                .color(text_weak),
                                            );
                                        }
                                    });
                                    let sub = if it.kind == SourceKind::Extension {
                                        format!("作用域 {} · CLSID {}", it.scope, short_clsid(&it.clsid))
                                    } else {
                                        it.uid.clone()
                                    };
                                    ui.label(egui::RichText::new(sub).size(11.0).color(text_weak));
                                });

                                // 右侧归宿下拉框
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let cur_text = if choice == 0 {
                                            "顶层显示".to_string()
                                        } else if choice <= n {
                                            format!("分组：{}", group_names[choice - 1])
                                        } else {
                                            "不显示（Shift 找回）".to_string()
                                        };
                                        if it.is_shared_component {
                                            ui.label(
                                                egui::RichText::new(cur_text).size(12.0).color(
                                                    ui.visuals().weak_text_color(),
                                                ),
                                            )
                                            .on_hover_text(
                                                "该项兼任图标角标/拷贝钩子，系统需原生加载以保持功能完整；可在下方按标题项单独隐藏不需要的菜单文字。",
                                            );
                                        } else {
                                            let mut selected = choice;
                                            let cb = egui::ComboBox::from_id_salt(format!(
                                                "choice_{}",
                                                it.uid
                                            ))
                                            .selected_text(cur_text)
                                            .width(176.0);
                                            cb.show_ui(ui, |ui| {
                                                ui.selectable_value(&mut selected, 0, "顶层显示");
                                                for (gi, gt) in group_names.iter().enumerate() {
                                                    ui.selectable_value(
                                                        &mut selected,
                                                        gi + 1,
                                                        format!("分组：{gt}"),
                                                    );
                                                }
                                                ui.selectable_value(
                                                    &mut selected,
                                                    hide_idx,
                                                    "不显示（Shift 找回）",
                                                );
                                            });
                                            if selected != choice {
                                                changes.push((it.clone(), selected));
                                            }
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(2.0);
                }
            });

            for (it, idx) in changes {
                self.set_choice(&it, idx);
            }
        });
    }

    fn ui_preview_panel(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("首屏实时预览").size(15.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button(if self.preview_dark {
                        "深色菜单"
                    } else {
                        "浅色菜单"
                    })
                    .clicked()
                {
                    self.preview_dark = !self.preview_dark;
                }
            });
        });
        ui.label(
            egui::RichText::new("随左侧选择实时变化；点击分组查看将收进去的内容")
                .size(11.0)
                .color(ui.visuals().weak_text_color()),
        );
        ui.add_space(6.0);

        let dark = self.preview_dark;
        let bg = if dark {
            Color32::from_rgb(31, 31, 31)
        } else {
            Color32::from_rgb(249, 249, 251)
        };
        let fg = if dark {
            Color32::from_rgb(242, 242, 247)
        } else {
            Color32::from_rgb(28, 28, 30)
        };
        let weak_fg = if dark {
            Color32::from_rgb(158, 158, 166)
        } else {
            Color32::from_rgb(120, 120, 128)
        };
        let stroke_col = if dark {
            Color32::from_rgb(62, 62, 66)
        } else {
            Color32::from_rgb(220, 220, 225)
        };

        // 计算预览内容
        let filtered_cands: Vec<HandlerCandidate> = self
            .candidates
            .iter()
            .filter(|c| !registry::clsid_is_shared_shell_component(&normalize_clsid(&c.clsid)))
            .cloned()
            .collect();
        let scene = SceneContext::file_single(".lnk");
        let lp = plan_lazy(&filtered_cands, &self.working, &scene);

        let mut lazy_by_group: HashMap<String, Vec<String>> = HashMap::new();
        for (pg, handlers) in lp.groups.iter().zip(lp.group_handlers.iter()) {
            let names: Vec<String> = handlers
                .iter()
                .map(|h| {
                    let key = format!("handler:{}", normalize_clsid(&h.clsid));
                    self.catalog
                        .iter()
                        .find(|it| it.uid == key)
                        .map(|it| it.label.clone())
                        .unwrap_or_else(|| h.name.trim().to_string())
                })
                .collect();
            lazy_by_group.insert(pg.id.clone(), names);
        }

        let protect_pats = top_handler_protect_patterns(&filtered_cands, &self.working);
        let mut top_items: Vec<(String, Option<TextureHandle>)> = Vec::new();
        let mut top_labels_lc: Vec<String> = Vec::new();
        let mut static_by_group: HashMap<String, Vec<String>> = HashMap::new();

        // 扩展项里 NativeTop 的原生顶层项（避免与扫描到的同名静态文本重复）
        for it in self
            .catalog
            .iter()
            .filter(|i| i.kind == SourceKind::Extension)
        {
            if it.is_shared_component {
                continue;
            }
            let (pol, _) = handler_block_policy(&it.handler_name, &it.clsid, &self.working);
            if pol == HandlerBlockPolicy::NativeTop {
                let lc = it.label.to_lowercase();
                if !top_labels_lc
                    .iter()
                    .any(|x| x == &lc || x.contains(&lc) || lc.contains(x))
                {
                    top_labels_lc.push(lc);
                    let tex = self.textures.get(&format!("item:{}", it.uid)).cloned();
                    top_items.push((it.label.clone(), tex));
                }
            }
        }

        for it in self
            .catalog
            .iter()
            .filter(|i| i.kind != SourceKind::Extension)
        {
            match plan_root_decision(
                it.w_id,
                it.is_default,
                &it.raw_title,
                &self.working,
                &scene,
                &protect_pats,
            ) {
                RootDecision::Keep => {
                    let lc = it.label.to_lowercase();
                    if !top_labels_lc.contains(&lc) {
                        top_labels_lc.push(lc);
                        let tex = self.textures.get(&format!("item:{}", it.uid)).cloned();
                        top_items.push((it.label.clone(), tex));
                    }
                }
                RootDecision::Hide => {}
                RootDecision::MoveTo(gid) => {
                    let arr = static_by_group.entry(gid).or_default();
                    if !arr.iter().any(|x| x.eq_ignore_ascii_case(&it.label)) {
                        arr.push(it.label.clone());
                    }
                }
            }
        }

        // 稳定排序顶层项：把 打开 / 打开方式 / 剪切 / 复制 / 删除 / 属性 排前面，其余随后
        let rank_of = |s: &str| -> u8 {
            let lc = s.to_lowercase();
            if lc == "打开" || lc == "open" || lc.starts_with("打开(") {
                0
            } else if lc.contains("打开方式") || lc.contains("open with") {
                1
            } else if lc == "剪切" || lc == "cut" {
                2
            } else if lc == "复制" || lc == "copy" {
                3
            } else if lc == "删除" || lc == "delete" {
                4
            } else if lc == "属性" || lc == "properties" {
                5
            } else {
                6
            }
        };
        top_items.sort_by_key(|(s, _)| rank_of(s));

        // 组装可见分组（有懒加载项或归入静态项的组存活）
        let mut gviews: Vec<PreviewGroupItem> = Vec::new();
        for g in &self.working.groups {
            let mut members = static_by_group.remove(&g.id).unwrap_or_default();
            if let Some(lz) = lazy_by_group.get(&g.id) {
                for l in lz {
                    if !members.iter().any(|m| m.eq_ignore_ascii_case(l)) {
                        members.push(l.clone());
                    }
                }
            }
            if !members.is_empty() {
                gviews.push(PreviewGroupItem {
                    id: g.id.clone(),
                    title: g.title.clone(),
                    icon_spec: g.icon.clone().unwrap_or_else(|| "folder".into()),
                    members,
                    pos: g.position,
                });
            }
        }

        egui::Frame::default()
            .fill(bg)
            .stroke(egui::Stroke::new(1.0_f32, stroke_col))
            .corner_radius(10.0_f32)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(ui.available_height() - 40.0)
                    .show(ui, |ui| {
                        // 顶层核心项
                        let core_top: Vec<_> =
                            top_items.iter().filter(|(s, _)| rank_of(s) < 6).collect();
                        let other_top: Vec<_> =
                            top_items.iter().filter(|(s, _)| rank_of(s) >= 6).collect();

                        for (label, tex) in &core_top {
                            preview_item_row(ui, label, tex.as_ref(), fg, false, "");
                        }
                        let sep = |ui: &mut egui::Ui| {
                            let rect = ui
                                .allocate_exact_size(
                                    egui::vec2(ui.available_width(), 5.0),
                                    egui::Sense::hover(),
                                )
                                .0;
                            ui.painter().line_segment(
                                [
                                    egui::pos2(rect.left() + 8.0, rect.center().y),
                                    egui::pos2(rect.right() - 8.0, rect.center().y),
                                ],
                                egui::Stroke::new(1.0_f32, stroke_col),
                            );
                        };

                        // after_open / top 分组块
                        let after_groups: Vec<&PreviewGroupItem> = gviews
                            .iter()
                            .filter(|g| g.pos != Position::Bottom)
                            .collect();
                        if !after_groups.is_empty()
                            && (!core_top.is_empty() || !after_groups.is_empty())
                        {
                            sep(ui);
                            for gv in &after_groups {
                                self.preview_group_row(ui, gv, (bg, fg, weak_fg, dark), ctx);
                            }
                        }

                        if !other_top.is_empty() {
                            sep(ui);
                            for (label, tex) in &other_top {
                                preview_item_row(ui, label, tex.as_ref(), fg, false, "");
                            }
                        }

                        let bottom_groups: Vec<&PreviewGroupItem> = gviews
                            .iter()
                            .filter(|g| g.pos == Position::Bottom)
                            .collect();
                        if !bottom_groups.is_empty() {
                            sep(ui);
                            for gv in &bottom_groups {
                                self.preview_group_row(ui, gv, (bg, fg, weak_fg, dark), ctx);
                            }
                        }

                        if core_top.is_empty()
                            && after_groups.is_empty()
                            && other_top.is_empty()
                            && bottom_groups.is_empty()
                        {
                            ui.label(
                                egui::RichText::new("首屏为空（所有项都已隐藏或归类）")
                                    .color(weak_fg),
                            );
                        }
                    });
            });

        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(
                "未显示的日常隐藏项在按住 Shift 右键时全部恢复；第三方扩展在展开分组时才加载。",
            )
            .size(11.0)
            .color(ui.visuals().weak_text_color()),
        );
    }

    fn preview_group_row(
        &mut self,
        ui: &mut egui::Ui,
        gv: &PreviewGroupItem,
        pal: (Color32, Color32, Color32, bool),
        ctx: &egui::Context,
    ) {
        let (bg, fg, weak_fg, dark) = pal;
        let expanded = self.preview_selected_group.as_deref() == Some(gv.id.as_str());
        let row_bg = if expanded {
            if dark {
                Color32::from_rgb(52, 54, 60)
            } else {
                Color32::from_rgb(232, 238, 248)
            }
        } else {
            bg
        };
        egui::Frame::default()
            .fill(row_bg)
            .corner_radius(6.0_f32)
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(tex) = self.group_icon_texture(ctx, &gv.icon_spec, dark) {
                        ui.image((tex.id(), egui::vec2(18.0, 18.0)));
                    } else {
                        ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                    }
                    let resp = ui
                        .add(
                            egui::Label::new(
                                egui::RichText::new(gv.title.as_str()).size(13.5).color(fg),
                            )
                            .sense(egui::Sense::click()),
                        )
                        .on_hover_text("点击展开/收起预览分组内容");
                    if resp.clicked() {
                        if expanded {
                            self.preview_selected_group = None;
                        } else {
                            self.preview_selected_group = Some(gv.id.clone());
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{}  {}",
                                gv.members.len(),
                                if expanded { "v" } else { ">" }
                            ))
                            .size(11.5)
                            .color(weak_fg),
                        );
                    });
                });
            });
        if expanded {
            for m in gv.members.iter().take(40) {
                ui.horizontal(|ui| {
                    ui.add_space(28.0);
                    ui.label(egui::RichText::new(m).size(11.5).color(weak_fg));
                });
            }
            if gv.members.len() > 40 {
                ui.horizontal(|ui| {
                    ui.add_space(28.0);
                    ui.label(
                        egui::RichText::new(format!("… 其余 {} 项", gv.members.len() - 40))
                            .size(11.0)
                            .color(weak_fg),
                    );
                });
            }
            ui.separator();
        }
    }
}

fn preview_item_row(
    ui: &mut egui::Ui,
    label: &str,
    tex: Option<&TextureHandle>,
    fg: Color32,
    default_bold: bool,
    extra: &str,
) {
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        if let Some(t) = tex {
            ui.image((t.id(), egui::vec2(18.0, 18.0)));
        } else {
            ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
        }
        ui.add_space(4.0);
        let mut rt = egui::RichText::new(label).size(13.0).color(fg);
        if default_bold {
            rt = rt.strong();
        }
        ui.label(rt);
        if !extra.is_empty() {
            ui.label(egui::RichText::new(extra).size(11.0));
        }
    });
}

impl SettingsApp {
    fn ui_groups_tab(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("groups_preview")
            .resizable(false)
            .default_width(312.0)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                self.ui_preview_panel(ctx, ui);
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("分组与布局").size(17.0).strong());
                ui.label(
                    egui::RichText::new("调整分组名称、图标与顺序；无内容的分组会自动隐藏")
                        .color(ui.visuals().weak_text_color()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("＋ 新增分组").clicked() {
                        let mut idx = self.working.groups.len() + 1;
                        loop {
                            let id = format!("group_{idx}");
                            if self.group_index(&id).is_none() {
                                self.working
                                    .groups
                                    .push(menuglaze_core::config::GroupConfig {
                                        id,
                                        title: "新分组".into(),
                                        parent: None,
                                        position: Position::AfterOpen,
                                        icon: Some("folder".into()),
                                    });
                                break;
                            }
                            idx += 1;
                        }
                        self.dirty = true;
                    }
                });
            });
            ui.add_space(8.0);

            let icon_options = [
                ("archive", "压缩包（拉链）"),
                ("cloud", "云朵"),
                ("share", "分享箭头"),
                ("shield", "安全盾牌"),
                ("tools", "工具滑杆"),
                ("folder", "文件夹"),
                ("more", "更多四宫格"),
            ];

            // 预取图标纹理，避免闭包内同时借用 &mut self 与 self.working.groups
            let icon_specs: Vec<String> = self
                .working
                .groups
                .iter()
                .map(|g| g.icon.clone().unwrap_or_else(|| "folder".into()))
                .collect();
            let group_texs: Vec<Option<TextureHandle>> = icon_specs
                .iter()
                .map(|spec| self.group_icon_texture(ctx, spec, self.gui_dark))
                .collect();

            let mut delete_idx: Option<usize> = None;
            let mut move_op: Option<(usize, bool)> = None;
            let mut dirty_touch = false;

            egui::ScrollArea::vertical().show(ui, |ui| {
                for i in 0..self.working.groups.len() {
                    egui::Frame::group(ui.style())
                        .corner_radius(8.0_f32)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if let Some(tex) = &group_texs[i] {
                                    ui.image((tex.id(), egui::vec2(24.0, 24.0)));
                                }
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label("名称：");
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(
                                                    &mut self.working.groups[i].title,
                                                )
                                                .desired_width(140.0),
                                            )
                                            .changed()
                                        {
                                            dirty_touch = true;
                                        }
                                        ui.label("图标：");
                                        let cur_icon = self.working.groups[i]
                                            .icon
                                            .clone()
                                            .unwrap_or_else(|| "folder".into());
                                        let cur_label = icon_options
                                            .iter()
                                            .find(|(k, _)| *k == cur_icon)
                                            .map(|(_, l)| *l)
                                            .unwrap_or("系统/外部图标");
                                        let mut sel_key = cur_icon.clone();
                                        egui::ComboBox::from_id_salt(format!("gicon_{i}"))
                                            .selected_text(cur_label)
                                            .width(140.0)
                                            .show_ui(ui, |ui| {
                                                for (key, label) in icon_options {
                                                    ui.selectable_value(
                                                        &mut sel_key,
                                                        key.to_string(),
                                                        label,
                                                    );
                                                }
                                            });
                                        if sel_key != cur_icon {
                                            self.working.groups[i].icon = Some(sel_key);
                                            dirty_touch = true;
                                        }
                                    });
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "id: {}  ·  归宿该组的项在「右键项管理」下拉框中指定",
                                            self.working.groups[i].id
                                        ))
                                        .size(11.0)
                                        .color(ui.visuals().weak_text_color()),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.button("删除分组").clicked() {
                                            delete_idx = Some(i);
                                        }
                                        if ui
                                            .add_enabled(
                                                i + 1 < self.working.groups.len(),
                                                egui::Button::new("下移"),
                                            )
                                            .clicked()
                                        {
                                            move_op = Some((i, false));
                                        }
                                        if ui
                                            .add_enabled(i > 0, egui::Button::new("上移"))
                                            .clicked()
                                        {
                                            move_op = Some((i, true));
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(4.0);
                }
            });

            if dirty_touch {
                self.dirty = true;
            }
            if let Some((i, up)) = move_op {
                if up && i > 0 {
                    self.working.groups.swap(i, i - 1);
                } else if !up && i + 1 < self.working.groups.len() {
                    self.working.groups.swap(i, i + 1);
                }
                self.dirty = true;
            }

            if let Some(i) = delete_idx {
                let removed_id = self.working.groups[i].id.clone();
                self.working.groups.remove(i);
                for s in self.working.entries.values_mut() {
                    if s.action == EntryAction::Group && s.group.as_deref() == Some(&removed_id) {
                        s.action = EntryAction::Top;
                        s.group = None;
                    }
                }
                if self.working.minimal.system_group == removed_id {
                    self.working.minimal.system_group = self
                        .working
                        .groups
                        .first()
                        .map(|g| g.id.clone())
                        .unwrap_or_default();
                }
                if self.working.minimal.other_group == removed_id {
                    self.working.minimal.other_group = self
                        .working
                        .groups
                        .first()
                        .map(|g| g.id.clone())
                        .unwrap_or_default();
                }
                self.dirty = true;
            }
        });
    }

    fn ui_general_tab(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(egui::RichText::new("通用与生效设置").size(18.0).strong());
                ui.add_space(8.0);

                egui::Frame::group(ui.style())
                    .corner_radius(8.0_f32)
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width());
                        if ui
                            .checkbox(
                                &mut self.working.general.enabled,
                                "启用 MenuGlaze 右键整理（关闭后完全透传 Windows 原生菜单）",
                            )
                            .changed()
                        {
                            self.dirty = true;
                        }
                        if ui
                            .checkbox(
                                &mut self.working.general.bypass_on_shift,
                                "按住 Shift 右键时完全绕过整理（推荐始终开启，方便找回隐藏项）",
                            )
                            .changed()
                        {
                            self.dirty = true;
                        }
                        ui.separator();
                        if ui
                            .checkbox(
                                &mut self.working.minimal.enabled,
                                "默认最小化显示：核心系统项留顶层，非核心系统项收进「系统选项」，其余收进分组",
                            )
                            .changed()
                        {
                            self.dirty = true;
                        }
                        if ui
                            .checkbox(
                                &mut self.working.minimal.auto_classify,
                                "自动分类建议：未手动指定的项按名称归入 压缩/网盘/分享/安全/工具，其余进「更多工具」",
                            )
                            .changed()
                        {
                            self.dirty = true;
                        }
                        if ui
                            .checkbox(
                                &mut self.auto_restart,
                                "点击“应用更改”时，若加速 Blocked 名单变化则自动重启资源管理器立即生效",
                            )
                            .changed()
                        {
                            // 本地偏好，不需要 dirty
                        }
                    });

                ui.add_space(12.0);
                ui.label(egui::RichText::new("默认归宿分组").size(15.0).strong());
                ui.horizontal(|ui| {
                    ui.label("非核心系统项归宿：");
                    let cur_sys = self.working.minimal.system_group.clone();
                    let mut chosen_sys = cur_sys.clone();
                    egui::ComboBox::from_id_salt("min_sys_group")
                        .selected_text(group_title_of(&self.working, &cur_sys))
                        .show_ui(ui, |ui| {
                            for g in &self.working.groups {
                                ui.selectable_value(&mut chosen_sys, g.id.clone(), &g.title);
                            }
                        });
                    if chosen_sys != cur_sys {
                        self.working.minimal.system_group = chosen_sys;
                        self.dirty = true;
                    }

                    ui.add_space(20.0);
                    ui.label("其他未归类项归宿：");
                    let cur_other = self.working.minimal.other_group.clone();
                    let mut chosen_other = cur_other.clone();
                    egui::ComboBox::from_id_salt("min_other_group")
                        .selected_text(group_title_of(&self.working, &cur_other))
                        .show_ui(ui, |ui| {
                            for g in &self.working.groups {
                                ui.selectable_value(&mut chosen_other, g.id.clone(), &g.title);
                            }
                        });
                    if chosen_other != cur_other {
                        self.working.minimal.other_group = chosen_other;
                        self.dirty = true;
                    }
                });

                ui.add_space(12.0);
                ui.label(egui::RichText::new("预设与恢复").size(15.0).strong());
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button("套用默认极简分组（保留我的单项归宿设置）")
                        .clicked()
                    {
                        let def = default_config();
                        self.working.groups = def.groups;
                        self.working.minimal = def.minimal;
                        self.working.handlers = def.handlers;
                        self.working.rules = def.rules;
                        self.working.lazy.enabled = true;
                        self.working.general.enabled = true;
                        self.dirty = true;
                        self.set_status("已载入默认极简分组到内存，点击右上角“应用更改”生效。".into(), false);
                    }
                    if ui.button("完全恢复出厂默认配置").clicked() {
                        self.confirm_reset_all = true;
                    }
                    if ui
                        .button("在桌面创建设置中心快捷方式")
                        .clicked()
                    {
                        match std::env::current_exe() {
                            Ok(exe) => {
                                if let Some(desk) = real_desktop_dir()
                                {
                                    let lnk = desk.join("MenuGlaze 设置.lnk");
                                    match create_shortcut_lnk(&lnk, &exe) {
                                        Ok(()) => self.set_status(
                                            format!("已创建桌面快捷方式：{}", lnk.display()),
                                            false,
                                        ),
                                        Err(e) => self.set_status(e, true),
                                    }
                                }
                            }
                            Err(e) => self.set_status(format!("获取程序路径失败：{e}"), true),
                        }
                    }
                });

                ui.add_space(16.0);
                egui::Frame::group(ui.style())
                    .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(220, 120, 60)))
                    .corner_radius(8.0_f32)
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("原生菜单与卸载逃生").size(14.0).strong());
                        ui.label("一键清空 MenuGlaze 写入的加速 Blocked 并停用整理，立即回到 Windows 原生右键菜单；随时可重新开启。");
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("停用整理并恢复原生菜单").clicked() {
                                self.working.general.enabled = false;
                                self.working.lazy.enabled = false;
                                match registry::clear_managed_blocked() {
                                    Ok(n) => {
                                        let _ = std::fs::write(
                                            &self.cfg_path,
                                            toml::to_string_pretty(&self.working).unwrap_or_default(),
                                        );
                                        self.dirty = false;
                                        let restart_ok = restart_explorer_safe();
                                        self.set_status(
                                            format!(
                                                "已清除 {} 个加速跳过项并停用整理。{}",
                                                n,
                                                if restart_ok.is_ok() {
                                                    "已重启资源管理器，当前为原生菜单。"
                                                } else {
                                                    "重启资源管理器失败，请手动重启。"
                                                }
                                            ),
                                            false,
                                        );
                                    }
                                    Err(e) => self.set_status(format!("清理 Blocked 失败：{e}"), true),
                                }
                            }
                            if ui.button("立即重启资源管理器").clicked() {
                                match restart_explorer_safe() {
                                    Ok(()) => {
                                        self.set_status("已重启资源管理器。".into(), false);
                                    }
                                    Err(e) => self.set_status(e, true),
                                }
                            }
                        });
                    });

                ui.add_space(12.0);
                ui.label(
                    egui::RichText::new(format!("配置文件路径：{}", self.cfg_path.display()))
                        .size(11.5)
                        .color(ui.visuals().weak_text_color()),
                );
            });
        });

        if self.confirm_reset_all {
            let mut open = true;
            egui::Window::new("确认恢复出厂默认？")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(
                        "这会重置全部分组、规则以及所有单项右键项归宿（你在界面里的勾选将清空）。",
                    );
                    ui.horizontal(|ui| {
                        if ui.button("确认重置").clicked() {
                            self.working = default_config();
                            self.dirty = true;
                            self.confirm_reset_all = false;
                        }
                        if ui.button("取消").clicked() {
                            self.confirm_reset_all = false;
                        }
                    });
                });
            if !open {
                self.confirm_reset_all = false;
            }
        }
    }
}

fn is_windows_builtin_handler(name: &str) -> bool {
    let n = name.trim();
    matches!(
        n,
        "Open With"
            | "Copy To"
            | "Move To"
            | "SendTo"
            | "New"
            | "Sharing"
            | "PintoStartScreen"
            | "Library Location"
            | "EnhancedStorageShell"
            | "WorkFolders"
            | "Open With EncryptionMenu"
            | "CopyAsPathMenu"
    ) || n.eq_ignore_ascii_case("{90AA3A4E-1CBA-4233-B8BB-535773D48449}")
        || n.eq_ignore_ascii_case("{A2A9545D-A0C2-42B4-9708-A0B2BADD77C8}")
        || n.eq_ignore_ascii_case("{596AB062-B4D2-4215-9F74-E9109B0A8153}")
}

fn short_clsid(c: &str) -> String {
    if c.len() > 14 {
        format!("{}…{}", &c[..9], &c[c.len() - 5..])
    } else {
        c.to_string()
    }
}

fn group_title_of(cfg: &Config, gid: &str) -> String {
    cfg.groups
        .iter()
        .find(|g| g.id == gid)
        .map(|g| g.title.clone())
        .unwrap_or_else(|| gid.to_string())
}

#[cfg(test)]
mod icon_bitmap_tests {
    #[test]
    fn group_icon_bitmaps_all_convert_to_rgba_for_both_themes() {
        for is_light in [true, false] {
            for spec in [
                "archive", "cloud", "share", "shield", "tools", "folder", "more",
            ] {
                let hbmp = menuglaze_shell::icons::menu_icon_for_theme(Some(spec), is_light);
                let converted = hbmp.and_then(|h| unsafe { crate::scan::hbitmap_to_icon_rgba(h) });
                let c = converted.expect("icon should convert");
                let painted = c.rgba.chunks(4).filter(|p| p[3] > 10).count();
                let transparent = c.rgba.chunks(4).filter(|p| p[3] == 0).count();
                assert!(
                    painted > 40,
                    "{spec} is_light={is_light} painted={painted} transparent={transparent}"
                );
                assert!(
                    transparent > 20,
                    "{spec} is_light={is_light} lacks transparent bg"
                );
            }
        }
    }
}
