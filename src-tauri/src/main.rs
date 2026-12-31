#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod engine;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};

#[tauri::command]
fn display_count() -> i32 {
    // SAFETY: SM_CMONITORS is a valid Win32 index and requires no pointers.
    unsafe { GetSystemMetrics(SM_CMONITORS) }
}

fn main() {
    tauri::Builder::default()
        .manage(engine::Session::default())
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
            engine::start,
            engine::stop,
            engine::status,
            engine::submit_pin,
            engine::addresses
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
