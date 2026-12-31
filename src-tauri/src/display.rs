use std::cell::RefCell;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Environment12, ICoreWebView2SharedBuffer, ICoreWebView2_17,
    COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY,
};
use windows::core::{Interface, PCWSTR};

// WebView2 COM objects must remain on the owning UI thread.
thread_local! {
    static PIXELS: RefCell<Option<ICoreWebView2SharedBuffer>> = const { RefCell::new(None) };
}
const CAPACITY: usize = 1280 * 2160 * 4;

#[tauri::command]
pub fn share_pixels(window: tauri::WebviewWindow) -> Result<(), String> {
    window
        .with_webview(|view| {
            // Older runtimes fall back to the regular binary IPC response.
            let _ = create(view);
        })
        .map_err(|e| e.to_string())
}

fn create(view: tauri::webview::PlatformWebview) -> windows::core::Result<()> {
    unsafe {
        let env = view.environment().cast::<ICoreWebView2Environment12>()?;
        let web = view
            .controller()
            .CoreWebView2()?
            .cast::<ICoreWebView2_17>()?;
        let buffer = env.CreateSharedBuffer(CAPACITY as u64)?;
        web.PostSharedBufferToScript(
            &buffer,
            COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY,
            PCWSTR::null(),
        )?;
        PIXELS.with(|slot| slot.replace(Some(buffer)));
    }
    Ok(())
}

// Only the single outstanding frame request can write pixels. The next request
// is issued after putImageData finishes. The decoder never writes this mapping.
pub fn publish(pixels: &[u8]) -> bool {
    if pixels.len() > CAPACITY {
        return false;
    }
    PIXELS.with(|slot| {
        let slot = slot.borrow();
        let Some(buffer) = slot.as_ref() else {
            return false;
        };
        let mut dst = std::ptr::null_mut();
        unsafe {
            if buffer.Buffer(&mut dst).is_err() || dst.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), dst, pixels.len());
        }
        true
    })
}
