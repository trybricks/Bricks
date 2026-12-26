//! Extracts the operating system's native file manager icon (Finder on macOS,
//! File Explorer on Windows) as a cached PNG `data:image/png;base64,...` URL.
//!
//! Returning `None` on unsupported platforms or extraction errors lets the UI
//! fall back cleanly to a `lucide-react` folder icon.

use std::sync::OnceLock;

static ICON_DATA_URL: OnceLock<Option<String>> = OnceLock::new();

/// Returns the cached icon data URL if it has already been extracted.
pub fn cached_icon_data_url() -> Option<Option<String>> {
    ICON_DATA_URL.get().cloned()
}

/// Extracts and caches the native file manager icon as a PNG data URL.
///
/// On macOS this reads Finder's icon via `NSWorkspace::iconForFile`, so call it
/// on the main thread when running inside the desktop app.
pub fn icon_data_url() -> Option<String> {
    ICON_DATA_URL.get_or_init(extract_icon_data_url).clone()
}

#[cfg(target_os = "macos")]
fn extract_icon_data_url() -> Option<String> {
    use base64::Engine;
    use objc2::AllocAnyThread;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace,
        NSGraphicsContext, NSWorkspace,
    };
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

    const SIZE: isize = 64;

    let finder_path = NSString::from_str("/System/Library/CoreServices/Finder.app");
    let workspace = NSWorkspace::sharedWorkspace();
    let icon = workspace.iconForFile(&finder_path);

    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            SIZE,
            SIZE,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }?;

    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    let dest = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(SIZE as f64, SIZE as f64),
    );
    icon.drawInRect_fromRect_operation_fraction(
        dest,
        NSRect::ZERO,
        NSCompositingOperation::Copy,
        1.0,
    );
    NSGraphicsContext::restoreGraphicsState_class();

    let props = NSDictionary::new();
    let png_data =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) }?;
    let bytes = png_data.to_vec();
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }

    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Some(format!("data:image/png;base64,{encoded}"))
}

#[cfg(target_os = "windows")]
fn extract_icon_data_url() -> Option<String> {
    use base64::Engine;
    use std::ffi::OsStr;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use windows_sys::Win32::UI::Shell::{
        ExtractIconExW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

    let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let explorer_path: PathBuf = PathBuf::from(windir).join("explorer.exe");
    let wide: Vec<u16> = OsStr::new(&explorer_path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut shfi: SHFILEINFOW = std::mem::zeroed();
        let res = SHGetFileInfoW(
            wide.as_ptr(),
            0,
            &mut shfi,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        let mut hicon: HICON = if res != 0 {
            shfi.hIcon
        } else {
            std::ptr::null_mut()
        };

        if hicon.is_null() {
            let mut large: HICON = std::ptr::null_mut();
            let extracted = ExtractIconExW(wide.as_ptr(), 0, &mut large, std::ptr::null_mut(), 1);
            if extracted > 0 {
                hicon = large;
            }
        }
        if hicon.is_null() {
            return None;
        }

        let result = hicon_to_png_bytes(hicon);
        DestroyIcon(hicon);
        let bytes = result?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        Some(format!("data:image/png;base64,{encoded}"))
    }
}

#[cfg(target_os = "windows")]
unsafe fn hicon_to_png_bytes(
    hicon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
) -> Option<Vec<u8>> {
    use std::mem::size_of;
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
        GetDIBits, GetObjectW, ReleaseDC,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

    struct IconInfoGuard(ICONINFO);
    impl Drop for IconInfoGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.0.hbmColor.is_null() {
                    DeleteObject(self.0.hbmColor);
                }
                if !self.0.hbmMask.is_null() {
                    DeleteObject(self.0.hbmMask);
                }
            }
        }
    }

    let mut raw_info: ICONINFO = unsafe { std::mem::zeroed() };
    if unsafe { GetIconInfo(hicon, &mut raw_info) } == 0 {
        return None;
    }
    let guard = IconInfoGuard(raw_info);
    let info = &guard.0;

    if info.hbmColor.is_null() {
        return None;
    }

    let mut bmp: BITMAP = unsafe { std::mem::zeroed() };
    if unsafe {
        GetObjectW(
            info.hbmColor,
            size_of::<BITMAP>() as i32,
            (&mut bmp as *mut BITMAP).cast(),
        )
    } == 0
    {
        return None;
    }

    let width = u32::try_from(bmp.bmWidth).ok()?;
    let height = u32::try_from(bmp.bmHeight).ok()?;
    if width == 0 || height == 0 || width > 512 || height > 512 {
        return None;
    }

    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return None;
    }

    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width as i32,
        biHeight: -(height as i32), // top-down DIB
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..unsafe { std::mem::zeroed() }
    };

    let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
    let lines = unsafe {
        GetDIBits(
            hdc,
            info.hbmColor,
            0,
            height,
            bgra.as_mut_ptr().cast(),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        unsafe { ReleaseDC(std::ptr::null_mut(), hdc) };
        return None;
    }

    let has_alpha = bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    let mut mask_rgba = Vec::new();
    if !has_alpha && !info.hbmMask.is_null() {
        mask_rgba.resize(bgra.len(), 0u8);
        let mask_lines = unsafe {
            GetDIBits(
                hdc,
                info.hbmMask,
                0,
                height,
                mask_rgba.as_mut_ptr().cast(),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        };
        if mask_lines == 0 {
            mask_rgba.clear();
        }
    }

    unsafe { ReleaseDC(std::ptr::null_mut(), hdc) };
    drop(guard);

    let mut rgba = vec![0u8; bgra.len()];
    for (idx, (src, dst)) in bgra
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
        .enumerate()
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = if has_alpha {
            src[3]
        } else if !mask_rgba.is_empty() && mask_rgba[idx * 4] != 0 {
            0
        } else {
            255
        };
    }

    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
    }
    Some(png_bytes)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn extract_icon_data_url() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_lookup_populates_cache() {
        let first = icon_data_url();
        assert_eq!(cached_icon_data_url(), Some(first.clone()));

        #[cfg(target_os = "macos")]
        {
            let url = first.expect("Finder icon data URL on macOS");
            assert!(url.starts_with("data:image/png;base64,"), "got: {url}");
            let b64 = url.strip_prefix("data:image/png;base64,").unwrap();
            let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64)
                .expect("valid base64");
            assert!(bytes.len() > 100, "PNG should be non-trivial");
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        assert!(first.is_none());
    }
}
