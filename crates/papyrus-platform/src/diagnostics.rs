//! Native startup diagnostics and user-facing error dialogs for Windows GUI builds.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphicsPreflight {
    /// Hardware Direct3D 11 device creation succeeded.
    Hardware,
    /// Hardware D3D11 unavailable, but Windows WARP software renderer succeeded.
    WarpFallback,
    /// Neither hardware D3D11 nor WARP could be initialized.
    Unavailable(String),
}

#[cfg(windows)]
mod win {
    use super::GraphicsPreflight;
    use std::ffi::c_void;

    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;
    const MB_ICONINFORMATION: u32 = 0x0000_0040;
    const MB_SETFOREGROUND: u32 = 0x0001_0000;

    const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
    const D3D_DRIVER_TYPE_WARP: u32 = 5;
    const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
    const D3D11_SDK_VERSION: u32 = 7;
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
        fn GetProcAddress(module: *mut c_void, name: *const std::ffi::c_char) -> *const c_void;
    }

    struct LibraryGuard(*mut c_void);

    impl Drop for LibraryGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an exclusively owned HMODULE returned by `LoadLibraryExW`
                // and all COM interfaces created from this module have already been released.
                unsafe {
                    FreeLibrary(self.0);
                }
            }
        }
    }

    type D3D11CreateDeviceFn = unsafe extern "system" fn(
        adapter: *mut c_void,
        driver_type: u32,
        software: *mut c_void,
        flags: u32,
        feature_levels: *const u32,
        feature_levels_len: u32,
        sdk_version: u32,
        device_out: *mut *mut c_void,
        feature_level_out: *mut u32,
        immediate_context_out: *mut *mut c_void,
    ) -> i32;

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn show_error_dialog(title: &str, message: &str) {
        let title_w = to_wide_null(title);
        let msg_w = to_wide_null(message);
        // SAFETY: both pointers are valid NUL-terminated UTF-16 buffers for the duration of the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                msg_w.as_ptr(),
                title_w.as_ptr(),
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
            );
        }
    }

    pub fn show_info_dialog(title: &str, message: &str) {
        let title_w = to_wide_null(title);
        let msg_w = to_wide_null(message);
        // SAFETY: both pointers are valid NUL-terminated UTF-16 buffers for the duration of the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                msg_w.as_ptr(),
                title_w.as_ptr(),
                MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
            );
        }
    }

    /// Release an IUnknown COM interface pointer via slot 2 of its vtable.
    ///
    /// # Safety
    /// `ptr` must be either null or a live COM `IUnknown`-derived interface pointer
    /// owned by the caller with at least one outstanding reference count.
    unsafe fn com_release(ptr: *mut c_void) {
        if ptr.is_null() {
            return;
        }
        // SAFETY: Caller guarantees `ptr` points to a valid COM object whose first field
        // is an IUnknown vtable where index 2 is `ULONG STDMETHODCALLTYPE Release(IUnknown*)`.
        unsafe {
            let vtable = *(ptr as *const *const *const c_void);
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vtable.add(2));
            release(ptr);
        }
    }

    /// RAII wrapper ensuring a COM interface pointer is released on every exit path.
    struct ComPtr(*mut c_void);

    impl Drop for ComPtr {
        fn drop(&mut self) {
            // SAFETY: `self.0` was populated by `D3D11CreateDevice` (or remains null) and
            // is exclusively owned by this guard.
            unsafe {
                com_release(self.0);
            }
        }
    }

    /// # Safety
    /// `create_fn` must point to a loaded `d3d11.dll!D3D11CreateDevice` export whose module
    /// stays loaded for the entire duration of this call.
    unsafe fn try_d3d11_driver(
        create_fn: D3D11CreateDeviceFn,
        driver_type: u32,
    ) -> Result<(), i32> {
        // Declared so `context` drops before `device` (reverse declaration order).
        let mut device = ComPtr(std::ptr::null_mut());
        let mut context = ComPtr(std::ptr::null_mut());
        let mut level: u32 = 0;
        // SAFETY: output pointers are valid stack locations and null optional parameters are permitted.
        let hr = unsafe {
            create_fn(
                std::ptr::null_mut(),
                driver_type,
                std::ptr::null_mut(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut device.0,
                &mut level,
                &mut context.0,
            )
        };
        if hr >= 0 { Ok(()) } else { Err(hr) }
    }

    pub fn preflight_graphics() -> GraphicsPreflight {
        let dll_name = to_wide_null("d3d11.dll");
        // SAFETY: valid NUL-terminated UTF-16 DLL name; `LOAD_LIBRARY_SEARCH_SYSTEM32`
        // restricts loading to the system directory to avoid DLL search-order hijacking.
        let module = unsafe {
            LoadLibraryExW(
                dll_name.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return GraphicsPreflight::Unavailable(
                "未找到 Direct3D 11 系统组件 (d3d11.dll)".to_string(),
            );
        }
        let module = LibraryGuard(module);
        // SAFETY: `module.0` is live for this scope and the export name is a static C string.
        let proc_ptr = unsafe { GetProcAddress(module.0, c"D3D11CreateDevice".as_ptr()) };
        if proc_ptr.is_null() {
            return GraphicsPreflight::Unavailable(
                "d3d11.dll 中缺少 D3D11CreateDevice 入口".to_string(),
            );
        }
        // SAFETY: `D3D11CreateDevice` matches the documented Win32 stdcall signature.
        let create_fn: D3D11CreateDeviceFn = unsafe { std::mem::transmute(proc_ptr) };

        // SAFETY: Both driver probes run while `module` is loaded, and each probe
        // releases its device and context via `ComPtr` before returning.
        let probe = |driver| unsafe { try_d3d11_driver(create_fn, driver) };
        match probe(D3D_DRIVER_TYPE_HARDWARE) {
            Ok(()) => GraphicsPreflight::Hardware,
            Err(hw_hr) => match probe(D3D_DRIVER_TYPE_WARP) {
                Ok(()) => GraphicsPreflight::WarpFallback,
                Err(warp_hr) => GraphicsPreflight::Unavailable(format!(
                    "Direct3D 11 硬件初始化失败 (0x{:08X})，软件渲染回退也失败 (0x{:08X})",
                    hw_hr as u32, warp_hr as u32
                )),
            },
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::GraphicsPreflight;

    pub fn show_error_dialog(title: &str, message: &str) {
        eprintln!("[{title}] {message}");
    }

    pub fn show_info_dialog(title: &str, message: &str) {
        println!("[{title}] {message}");
    }

    pub fn preflight_graphics() -> GraphicsPreflight {
        GraphicsPreflight::Hardware
    }
}

pub fn show_error_dialog(title: &str, message: &str) {
    win::show_error_dialog(title, message);
}

pub fn show_info_dialog(title: &str, message: &str) {
    win::show_info_dialog(title, message);
}

pub fn preflight_graphics() -> GraphicsPreflight {
    win::preflight_graphics()
}
