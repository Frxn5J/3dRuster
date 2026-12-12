#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod bed;
mod editor;
mod keychain;
mod orca;
mod threemf;
mod transfer;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("3dRUSTER")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([360.0, 480.0]),
        ..Default::default()
    };

    eframe::run_native(
        "3dRUSTER",
        options,
        Box::new(|context| Ok(Box::new(app::Ruster::new(context)))),
    )
}
