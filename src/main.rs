#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(deprecated)]

mod alert;
#[cfg(windows)]
mod app;
mod chrome;
mod damage;
mod drops;
mod glass;
#[cfg(all(windows, feature = "gpu"))]
mod gpu;
mod i18n;
mod icon;
mod menu;
mod platform;
mod raster;
mod theme;
mod timer;
mod toast;
mod ui;
mod widgets;

fn main() {
    // Second launch: wake the running instance and leave.
    let Ok(show_handle) = platform::single_instance() else {
        return;
    };
    let start_hidden = std::env::args().any(|a| a == "--tray");
    #[cfg(windows)]
    app::run(show_handle, start_hidden);
    #[cfg(not(windows))]
    let _ = (show_handle, start_hidden);
}
