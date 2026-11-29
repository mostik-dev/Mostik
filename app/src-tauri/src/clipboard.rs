//! The system clipboard, written by Mostik itself rather than by the page: the page may write it
//! only while its window has the focus, and a click in the call window leaves the focus there
//! (#76).

use tauri::AppHandle;

/// Puts `text` in the clipboard. GTK takes it on the main thread, which this waits for.
#[cfg(target_os = "linux")]
pub async fn write_text(app: &AppHandle, text: &str) -> Result<(), String> {
    let (done, wait) = tokio::sync::oneshot::channel();
    let text = text.to_owned();
    app.run_on_main_thread(move || {
        gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).set_text(&text);
        let _ = done.send(());
    })
    .map_err(|e| e.to_string())?;
    wait.await.map_err(|e| e.to_string())
}

/// Puts `text` in the clipboard, as UTF-16 text, owned by the main window: with no owner some
/// clipboard tools (UltraVNC) make `SetClipboardData` fail after the clipboard was emptied.
#[cfg(target_os = "windows")]
pub async fn write_text(app: &AppHandle, text: &str) -> Result<(), String> {
    use tauri::Manager;
    let window = app.get_webview_window("main").ok_or("no main window")?;
    let owner = window.hwnd().map_err(|e| e.to_string())?;
    windows_clipboard(windows::Win32::Foundation::HWND(owner.0), text).map_err(|e| e.to_string())
}

/// Elsewhere (macOS) the meeting page opens in the browser and never asks for this.
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub async fn write_text(_app: &AppHandle, _text: &str) -> Result<(), String> {
    Err("no clipboard of the app here".into())
}

#[cfg(target_os = "windows")]
fn windows_clipboard(owner: windows::Win32::Foundation::HWND, text: &str) -> windows::core::Result<()> {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

    /// `CF_UNICODETEXT` of `Win32::System::Ole`, which is not worth its feature.
    const CF_UNICODETEXT: u32 = 13;

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the memory is `wide.len()` UTF-16 units, written only while it is locked; once
    // `SetClipboardData` takes it, it is the system's and is not freed here.
    unsafe {
        OpenClipboard(Some(owner))?;
        let put = (|| {
            EmptyClipboard()?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * size_of::<u16>())?;
            let target = GlobalLock(memory).cast::<u16>();
            if target.is_null() {
                let _ = GlobalFree(Some(memory));
                return Err(windows::core::Error::from_thread());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
            // Reports an error even when it unlocks: nothing to check.
            let _ = GlobalUnlock(memory);
            if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(e);
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        put
    }
}
