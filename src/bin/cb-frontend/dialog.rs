pub fn pick_path(folder: bool) -> Option<String> {
    #[cfg(windows)]
    {
        pick_path_windows(folder)
    }
    #[cfg(not(windows))]
    {
        let _ = folder;
        None
    }
}

#[cfg(windows)]
fn pick_path_windows(folder: bool) -> Option<String> {
    use std::ffi::c_void;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, model: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            clsid: *const Guid,
            outer: *mut c_void,
            context: u32,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(ptr: *mut c_void);
    }

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    type Show = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
    type SetOptions = unsafe extern "system" fn(*mut c_void, u32) -> i32;
    type GetOptions = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
    type GetResult = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    type GetDisplayName = unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16) -> i32;

    #[repr(C)]
    struct UnknownVtbl {
        _query_interface: usize,
        _add_ref: usize,
        release: Release,
    }

    #[repr(C)]
    struct FileDialogVtbl {
        unknown: UnknownVtbl,
        show: Show,
        _set_file_types: usize,
        _set_file_type_index: usize,
        _get_file_type_index: usize,
        _advise: usize,
        _unadvise: usize,
        set_options: SetOptions,
        get_options: GetOptions,
        _set_default_folder: usize,
        _set_folder: usize,
        _get_folder: usize,
        _get_current_selection: usize,
        _set_file_name: usize,
        _get_file_name: usize,
        _set_title: usize,
        _set_ok_button_label: usize,
        _set_file_name_label: usize,
        get_result: GetResult,
    }

    #[repr(C)]
    struct ShellItemVtbl {
        unknown: UnknownVtbl,
        _bind_to_handler: usize,
        _get_parent: usize,
        get_display_name: GetDisplayName,
    }

    const FILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xDC1C_5A9C,
        data2: 0xE88A,
        data3: 0x4DDE,
        data4: [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7],
    };
    const IFILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xD57C_7288,
        data2: 0xD4AD,
        data3: 0x4768,
        data4: [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60],
    };
    const CLSCTX_INPROC_SERVER: u32 = 1;
    const COINIT_APARTMENTTHREADED: u32 = 2;
    const FOS_PICKFOLDERS: u32 = 0x20;
    const FOS_FORCEFILESYSTEM: u32 = 0x40;
    const FOS_PATHMUSTEXIST: u32 = 0x800;
    const FOS_FILEMUSTEXIST: u32 = 0x1000;
    const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

    struct ComInit(bool);
    impl Drop for ComInit {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: this balances a successful CoInitializeEx on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct ComPtr(*mut c_void);
    impl Drop for ComPtr {
        fn drop(&mut self) {
            if self.0.is_null() {
                return;
            }
            // SAFETY: the pointer is an IUnknown from this function and Release is slot 2.
            unsafe {
                let vtbl = &*(*(self.0 as *const *const UnknownVtbl));
                (vtbl.release)(self.0);
            }
        }
    }

    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;
    // SAFETY: reserved is null. A successful call is balanced by ComInit, including S_FALSE.
    let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
    let _init = ComInit(hr == 0 || hr == 1);
    if hr < 0 && hr != RPC_E_CHANGED_MODE {
        return None;
    }
    let mut dialog = std::ptr::null_mut();
    // SAFETY: both GUIDs are the system file-dialog identifiers, and `dialog` is a live out pointer.
    let hr = unsafe {
        CoCreateInstance(
            &FILE_OPEN_DIALOG,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IFILE_OPEN_DIALOG,
            &mut dialog,
        )
    };
    if hr < 0 || dialog.is_null() {
        return None;
    }
    let dialog = ComPtr(dialog);
    // SAFETY: `dialog` is an IFileOpenDialog created just above. The vtable layout matches that interface.
    let chosen = unsafe {
        let vtbl = &*(*(dialog.0 as *const *const FileDialogVtbl));
        let mut options = 0u32;
        if (vtbl.get_options)(dialog.0, &mut options) < 0 {
            return None;
        }
        let extra = FOS_FORCEFILESYSTEM
            | FOS_PATHMUSTEXIST
            | if folder {
                FOS_PICKFOLDERS
            } else {
                FOS_FILEMUSTEXIST
            };
        if (vtbl.set_options)(dialog.0, options | extra) < 0 {
            return None;
        }
        if (vtbl.show)(dialog.0, std::ptr::null_mut()) < 0 {
            return None;
        }
        let mut item = std::ptr::null_mut();
        if (vtbl.get_result)(dialog.0, &mut item) < 0 || item.is_null() {
            return None;
        }
        let item = ComPtr(item);
        let shell = &*(*(item.0 as *const *const ShellItemVtbl));
        let mut name = std::ptr::null_mut();
        if (shell.get_display_name)(item.0, SIGDN_FILESYSPATH, &mut name) < 0 || name.is_null() {
            return None;
        }
        let path = wide_to_string(name);
        CoTaskMemFree(name.cast());
        path
    };
    if chosen.is_empty() {
        None
    } else {
        Some(chosen)
    }
}

#[cfg(windows)]
fn wide_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // SAFETY: COM allocated this null-terminated UTF-16 string, and it stays alive until CoTaskMemFree.
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}
