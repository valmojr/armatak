//! Diagnostic enumeration and single-frame GPU texture readback.
#[cfg(windows)]
mod windows {
    use std::ffi::{c_char, c_void, CStr};
    use std::sync::Mutex;
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };

    type Callback = unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        u32,
        u32,
        u32,
        *const c_char,
    );
    type GetTextures = unsafe extern "system" fn(*const c_char, Callback);

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleA(name: *const c_char) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    static PROBE_LOCK: Mutex<()> = Mutex::new(());
    static TEXTURES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    type CapturedFrame = (u32, u32, u32, Vec<u8>);
    static CAPTURE: Mutex<Option<Result<CapturedFrame, String>>> = Mutex::new(None);

    struct GraphicsGuard(*mut c_void);
    impl Drop for GraphicsGuard {
        fn drop(&mut self) {
            unsafe {
                let vtable = *(self.0 as *const *const *const c_void);
                let release: unsafe extern "system" fn(*mut c_void) = std::mem::transmute(*vtable);
                release(self.0);
            }
        }
    }

    unsafe extern "system" fn capture_texture(
        raw: *mut c_void,
        _srv: *mut c_void,
        _rtv: *mut c_void,
        _width: u32,
        _height: u32,
        frame: u32,
        _name: *const c_char,
    ) {
        let result = std::panic::catch_unwind(|| {
            read_texture(raw).map(|(w, h, pixels)| (w, h, frame, pixels))
        })
        .unwrap_or_else(|_| Err("CAPTURE_PANIC".into()));
        if let Ok(mut result_slot) = CAPTURE.lock() {
            *result_slot = Some(result);
        }
    }

    unsafe fn read_texture(raw: *mut c_void) -> Result<(u32, u32, Vec<u8>), String> {
        let texture = ID3D11Texture2D::from_raw_borrowed(&raw).ok_or("NULL_TEXTURE")?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        if desc.Width == 0
            || desc.Height == 0
            || desc.Width > 4096
            || desc.Height > 4096
            || desc.SampleDesc.Count != 1
        {
            return Err("UNSUPPORTED_TEXTURE_SIZE_OR_SAMPLES".into());
        }
        // R8G8B8A8_TYPELESS has the same byte layout as its UNORM views.
        if !matches!(desc.Format.0, 27 | 28 | 29 | 87 | 90 | 91) {
            return Err(format!("UNSUPPORTED_DXGI_FORMAT_{}", desc.Format.0));
        }
        let rgba = matches!(desc.Format.0, 27 | 28 | 29);
        let device = texture.GetDevice().map_err(|_| "GET_DEVICE_FAILED")?;
        let context = device
            .GetImmediateContext()
            .map_err(|_| "GET_CONTEXT_FAILED")?;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut staging = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .map_err(|_| "CREATE_STAGING_FAILED")?;
        let staging = staging.ok_or("CREATE_STAGING_NULL")?;
        context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|_| "MAP_FAILED")?;
        let row_bytes = desc.Width as usize * 4;
        if mapped.pData.is_null() || (mapped.RowPitch as usize) < row_bytes {
            context.Unmap(&staging, 0);
            return Err("INVALID_MAPPED_DATA".into());
        }
        let mut pixels = Vec::with_capacity(row_bytes * desc.Height as usize);
        for row in 0..desc.Height as usize {
            let ptr = (mapped.pData as *const u8).add(row * mapped.RowPitch as usize);
            pixels.extend_from_slice(std::slice::from_raw_parts(ptr, row_bytes));
        }
        context.Unmap(&staging, 0);
        if rgba {
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
        }
        Ok((desc.Width, desc.Height, pixels))
    }

    pub fn capture(name: String) -> String {
        if name.is_empty()
            || name.len() > 128
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return "INVALID_TEXTURE_NAME".into();
        }
        let Ok(_probe) = PROBE_LOCK.lock() else {
            return "PROBE_LOCK_ERROR".into();
        };
        let Ok(name) = std::ffi::CString::new(name) else {
            return "INVALID_TEXTURE_NAME".into();
        };
        unsafe {
            let module = GetModuleHandleA(std::ptr::null());
            let get = GetProcAddress(module, b"RVExtensionGGetR2TTexture\0".as_ptr().cast());
            let lock = GetProcAddress(module, b"RVExtensionGLock\0".as_ptr().cast());
            if get.is_null() || lock.is_null() {
                return "R2T_API_UNAVAILABLE".into();
            }
            let lock: unsafe extern "system" fn() -> *mut c_void = std::mem::transmute(lock);
            let guard = lock();
            if guard.is_null() {
                return "GRAPHICS_LOCK_FAILED".into();
            }
            let _guard = GraphicsGuard(guard);
            if let Ok(mut slot) = CAPTURE.lock() {
                *slot = None;
            } else {
                return "PROBE_LOCK_ERROR".into();
            }
            let get: GetTextures = std::mem::transmute(get);
            get(name.as_ptr(), capture_texture);
        }
        let result = match CAPTURE.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => return "PROBE_LOCK_ERROR".into(),
        };
        match result {
            None => "TEXTURE_NOT_FOUND".into(),
            Some(Err(error)) => error,
            Some(Ok((width, height, frame, pixels))) => {
                let nonblack = pixels
                    .chunks_exact(4)
                    .filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0)
                    .count();
                let path = std::env::temp_dir()
                    .join(format!("armatak-r2t-{}.bmp", name.to_string_lossy()));
                match write_bmp(&path, width, height, &pixels) {
                    Ok(()) => format!(
                        "SAVED {} frame={} nonblack={}/{}",
                        path.display(),
                        frame,
                        nonblack,
                        width as u64 * height as u64
                    ),
                    Err(_) => "WRITE_FAILED".into(),
                }
            }
        }
    }

    fn write_bmp(
        path: &std::path::Path,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::File::create(path)?;
        let size = 54u32 + pixels.len() as u32;
        file.write_all(b"BM")?;
        file.write_all(&size.to_le_bytes())?;
        file.write_all(&[0; 4])?;
        file.write_all(&54u32.to_le_bytes())?;
        file.write_all(&40u32.to_le_bytes())?;
        file.write_all(&(width as i32).to_le_bytes())?;
        file.write_all(&(-(height as i32)).to_le_bytes())?;
        file.write_all(&1u16.to_le_bytes())?;
        file.write_all(&32u16.to_le_bytes())?;
        file.write_all(&[0; 24])?;
        file.write_all(pixels)
    }

    unsafe extern "system" fn texture(
        _texture: *mut c_void,
        _srv: *mut c_void,
        _rtv: *mut c_void,
        width: u32,
        height: u32,
        frame: u32,
        name: *const c_char,
    ) {
        let name = if name.is_null() {
            "<null>".into()
        } else {
            CStr::from_ptr(name).to_string_lossy().into_owned()
        };
        if let Ok(mut textures) = TEXTURES.lock() {
            if textures.len() < 100 {
                textures.push(format!("{name} {width}x{height} frame={frame}"));
            }
        }
    }

    pub fn list() -> String {
        let Ok(_guard) = PROBE_LOCK.lock() else {
            return "PROBE_LOCK_ERROR".into();
        };
        unsafe {
            let ptr = GetProcAddress(
                GetModuleHandleA(std::ptr::null()),
                b"RVExtensionGGetR2TTexture\0".as_ptr().cast(),
            );
            if ptr.is_null() {
                return "R2T_API_UNAVAILABLE".into();
            }
            let Ok(mut textures) = TEXTURES.lock() else {
                return "PROBE_LOCK_ERROR".into();
            };
            textures.clear();
            drop(textures);
            let get: GetTextures = std::mem::transmute(ptr);
            get(std::ptr::null(), texture);
        }
        match TEXTURES.lock() {
            Ok(textures) if textures.is_empty() => "NO_R2T_TEXTURES".into(),
            Ok(textures) => textures.join(" | "),
            Err(_) => "PROBE_LOCK_ERROR".into(),
        }
    }
}

pub fn capture_render_texture(name: String) -> String {
    #[cfg(windows)]
    {
        windows::capture(name)
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        "R2T_UNSUPPORTED_PLATFORM".into()
    }
}

pub fn list_render_textures() -> String {
    #[cfg(windows)]
    {
        windows::list()
    }
    #[cfg(not(windows))]
    {
        "R2T_UNSUPPORTED_PLATFORM".into()
    }
}
