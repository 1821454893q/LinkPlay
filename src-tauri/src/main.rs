#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod capture;
mod congestion;
mod display;
mod duplication;
mod hardware;
mod input;
mod protocol;
mod session;
mod target;
mod transport;
mod udp;
mod video;

use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};

#[tauri::command]
fn display_count() -> i32 {
    // SAFETY: SM_CMONITORS is a valid Win32 index and requires no pointers.
    unsafe { GetSystemMetrics(SM_CMONITORS) }
}

fn main() {
    tauri::Builder::default()
        .manage(session::Session::default())
        .setup(|app| {
            let window =
                tauri::WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?;
            #[cfg(debug_assertions)]
            let window =
                window.data_directory(std::env::current_exe()?.with_file_name("webview-data"));
            window.build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            display_count,
            session::start_host,
            session::moonlight_pin,
            session::connect,
            session::stop,
            session::status,
            session::frame,
            display::share_pixels,
            session::input,
            session::addresses
        ])
        .run(tauri::generate_context!())
        .expect("LinkPlay could not start");
}

#[test]
fn detects_active_displays() {
    let count = display_count();
    println!("Active displays: {count}");
    assert!(count > 0);
}
