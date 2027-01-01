#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(deprecated)]

mod alert;
#[cfg(any(windows, target_os = "macos"))]
mod app;
mod chrome;
mod damage;
mod drops;
mod glass;
mod halo;
#[cfg(all(windows, feature = "gpu"))]
mod gpu;
mod i18n;
mod icon;
mod menu;
mod nudge;
mod platform;
mod raster;
mod sizing;
mod theme;
mod timer;
mod toast;
mod ui;
#[cfg(any(windows, target_os = "macos"))]
mod update;
mod widgets;

fn main() {
    #[cfg(any(windows, target_os = "macos"))]
    update::after_update();
    // Second launch: wake the running instance and leave.
    let Ok(show_handle) = platform::single_instance() else {
        return;
    };
    let start_hidden = std::env::args().any(|a| a == "--tray");
    #[cfg(any(windows, target_os = "macos"))]
    app::run(show_handle, start_hidden);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (show_handle, start_hidden);
}
