//! Win32 clipboard helper for copying terminal selection and diagnostic snippets.

#[cfg(windows)]
mod platform {
    use anyhow::Result;
    use std::ffi::c_void;
    use std::iter;

    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(u_format: u32, h_mem: *mut c_void) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    /// Copies UTF-8 text onto the Windows clipboard as `CF_UNICODETEXT`.
    pub fn copy_text(text: &str) -> Result<()> {
        let wide: Vec<u16> = text.encode_utf16().chain(iter::once(0)).collect();
        let bytes = wide.len() * std::mem::size_of::<u16>();
        unsafe {
            anyhow::ensure!(OpenClipboard(std::ptr::null_mut()) != 0, "Không mở được clipboard");
            if EmptyClipboard() == 0 {
                CloseClipboard();
                anyhow::bail!("Không xoá được clipboard");
            }
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if handle.is_null() {
                CloseClipboard();
                anyhow::bail!("Không cấp phát được bộ nhớ clipboard");
            }
            let ptr = GlobalLock(handle) as *mut u16;
            if ptr.is_null() {
                GlobalFree(handle);
                CloseClipboard();
                anyhow::bail!("Không khoá được bộ nhớ clipboard");
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            GlobalUnlock(handle);
            let res = SetClipboardData(CF_UNICODETEXT, handle);
            CloseClipboard();
            if res.is_null() {
                GlobalFree(handle);
                anyhow::bail!("Không ghi được vào clipboard");
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use platform::copy_text;

#[cfg(not(windows))]
pub fn copy_text(_text: &str) -> anyhow::Result<()> {
    anyhow::bail!("OS clipboard chỉ hỗ trợ trên Windows")
}
