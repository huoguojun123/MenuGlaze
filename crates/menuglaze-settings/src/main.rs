#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod scan;
mod sys_icons;

fn main() -> eframe::Result<()> {
    let is_light_system = menuglaze_shell::icons::apps_use_light_theme();
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_title("MenuGlaze 设置中心")
        .with_inner_size([1180.0, 780.0])
        .with_min_inner_size([960.0, 640.0]);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "MenuGlaze 设置中心",
        options,
        Box::new(move |cc| Ok(Box::new(app::SettingsApp::new(cc, false, !is_light_system)))),
    )
}
