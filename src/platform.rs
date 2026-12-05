#[cfg(windows)]
pub fn window_handle(window: &slint::Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = window.window_handle();
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as _),
        _ => None,
    }
}

/// Match the native caption to the reader theme on Windows versions supporting caption colors.
#[cfg(windows)]
pub fn set_caption_theme(window: &slint::Window, dark: bool) {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    };
    let Some(hwnd) = window_handle(window) else {
        return;
    };
    let values = [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark)),
        // COLORREF stores RGB bytes in reverse order.
        (
            DWMWA_CAPTION_COLOR,
            if dark { 0x0028201c } else { 0x00f8f6f3 },
        ),
        (DWMWA_TEXT_COLOR, if dark { 0x00f7f3ef } else { 0x002d231b }),
    ];
    for (attribute, value) in values {
        // Older Windows versions ignore unsupported caption attributes.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute as u32,
                (&raw const value).cast(),
                size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(windows)]
pub fn open_default_apps() -> Result<(), String> {
    use std::ptr::null;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let uri: Vec<u16> = "ms-settings:defaultapps"
        .encode_utf16()
        .chain([0])
        .collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            null(),
            uri.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if result <= 32 {
        return Err(format!(
            "Windows could not open Default apps (code {result})."
        ));
    }
    Ok(())
}
pub fn animate_scroll() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
        };
        let mut enabled = 0;
        let status = unsafe {
            SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0)
        };
        status != 0 && enabled != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}
