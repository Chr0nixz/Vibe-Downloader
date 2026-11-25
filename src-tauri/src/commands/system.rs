use crate::platform;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::Path;
use tauri::{AppHandle, Manager, State};

use crate::{db, events::emit_settings_changed, AppState};

#[derive(Debug, Clone, Copy, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CloseRequestAction {
    Tray,
    PauseExit,
    Cancel,
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DesktopStatusUpdate {
    /// Already-localized tooltip text assembled by the frontend.
    pub tooltip: String,
    pub progress: Option<u32>,
    pub has_error: bool,
}

fn close_request_state_reset(state: &State<'_, AppState>) {
    state
        .close_request_pending
        .store(false, std::sync::atomic::Ordering::SeqCst);
}

async fn persist_close_to_tray(
    app: &AppHandle,
    state: &State<'_, AppState>,
    close_to_tray: bool,
) -> Result<(), String> {
    let default_dir = super::settings::default_download_dir(app)?;
    let mut settings = db::get_settings(&state.pool, default_dir).await?;
    settings.close_to_tray = close_to_tray;
    db::upsert_settings(&state.pool, &settings).await?;
    emit_settings_changed(app);
    Ok(())
}

/// Resolve a close request emitted by the native window event handler.
/// The pause-and-exit branch uses the same global action as the command
/// palette, so it covers tasks outside the currently loaded page and leaves
/// manually paused tasks untouched on the next startup.
#[tauri::command]
#[specta::specta]
pub async fn resolve_close_request(
    app: AppHandle,
    state: State<'_, AppState>,
    action: CloseRequestAction,
    remember: bool,
) -> Result<(), String> {
    match action {
        CloseRequestAction::Cancel => {
            close_request_state_reset(&state);
        }
        CloseRequestAction::Tray => {
            if remember {
                persist_close_to_tray(&app, &state, true).await?;
            }
            close_request_state_reset(&state);
            if let Some(window) = app.get_webview_window("main") {
                window.hide().map_err(|error| error.to_string())?;
            }
        }
        CloseRequestAction::PauseExit => {
            if remember {
                persist_close_to_tray(&app, &state, false).await?;
            }
            // Keep the close request claimed while pausing. A second native
            // close event must not start a competing drain before this one.
            super::tasks::bulk_task_action_global(app.clone(), state.clone(), "pause".to_string())
                .await?;
            close_request_state_reset(&state);
            crate::request_graceful_exit(app);
        }
    }
    Ok(())
}

/// Update the native shell affordances from a localized frontend snapshot.
/// The taskbar API is desktop-only; the command remains callable on mobile so
/// the generated IPC contract stays stable across targets.
#[tauri::command]
#[specta::specta]
pub async fn update_desktop_status(
    app: AppHandle,
    input: DesktopStatusUpdate,
) -> Result<(), String> {
    let tooltip = input.tooltip.trim();
    if tooltip.is_empty() || tooltip.len() > 256 {
        return Err("Desktop status tooltip must contain 1-256 characters.".to_string());
    }
    if let Some(tray) = app.tray_by_id("main-tray") {
        tray.set_tooltip(Some(tooltip))
            .map_err(|error| error.to_string())?;
    }

    #[cfg(desktop)]
    if let Some(window) = app.get_webview_window("main") {
        use tauri::window::{ProgressBarState, ProgressBarStatus};
        let status = if input.has_error {
            ProgressBarStatus::Error
        } else if input.progress.is_some() {
            ProgressBarStatus::Normal
        } else {
            ProgressBarStatus::None
        };
        window
            .set_progress_bar(ProgressBarState {
                status: Some(status),
                progress: input.progress.map(u64::from),
            })
            .map_err(|error| error.to_string())?;
    }

    Ok(())
}

#[derive(Debug, Serialize, specta::Type)]
pub struct DiskSpaceInfo {
    pub path: String,
    // Stored as String to avoid Specta's BigInt restriction on u64. The
    // frontend parses with Number() for arithmetic and display.
    pub total_bytes: String,
    pub available_bytes: String,
}

#[derive(Debug, Serialize, specta::Type)]
pub struct SystemFileIcon {
    /// PNG-encoded icon as a base64 data URL (`data:image/png;base64,...`).
    /// `None` when the OS has no associated icon for the extension.
    pub data_url: Option<String>,
    /// Best-effort MIME-type hint for the extension (e.g. `video/mp4`).
    /// Useful as a fallback label when no icon is available.
    pub mime_hint: Option<String>,
}

/// Query total and available disk space for the volume that contains `path`.
/// Returns a clear error string when the path does not exist or the underlying
/// OS call fails, so the frontend can render a helpful toast.
#[tauri::command]
#[specta::specta]
pub async fn query_disk_space(path: String) -> Result<DiskSpaceInfo, String> {
    let path = Path::new(&path);
    // Walk up to the first existing ancestor so a not-yet-created save dir
    // still yields a meaningful volume reading instead of an error.
    let mut probe = path;
    while !probe.exists() {
        match probe.parent() {
            Some(parent) => probe = parent,
            None => return Err("path does not exist and has no parent".to_string()),
        }
    }

    let total = fs4::free_space(probe).map_err(|e| format!("failed to read disk space: {e}"))?;
    let available =
        fs4::available_space(probe).map_err(|e| format!("failed to read available space: {e}"))?;

    Ok(DiskSpaceInfo {
        path: probe.to_string_lossy().to_string(),
        total_bytes: total.to_string(),
        available_bytes: available.to_string(),
    })
}

/// Re-checks, at execution time, that the batch a completion action was
/// emitted for is still finished.
///
/// ARC-69: the completion dialog counts down before shutdown, sleep and
/// hibernate. A download that started or resumed from an automatic retry
/// during the countdown must not be cut off by an irreversible system action.
async fn ensure_completion_action_still_due(state: &AppState) -> Result<(), String> {
    if crate::scheduler::should_emit_completion_action(&state.downloads, &state.pool).await {
        return Ok(());
    }
    Err(crate::models::AppErrorPayload::new(
        "completion_action_superseded",
        "Downloads are active again, so the completion action was canceled.",
        false,
        Vec::new(),
    )
    .command_error())
}

#[tauri::command]
#[specta::specta]
pub async fn request_system_shutdown(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    ensure_completion_action_still_due(state.inner()).await?;
    crate::prepare_app_relaunch(&app).await?;
    let result = platform::shutdown_now();
    if result.is_err() {
        crate::cancel_prepared_app_relaunch(&app).await?;
    }
    result
}

#[tauri::command]
#[specta::specta]
pub async fn request_system_sleep(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    ensure_completion_action_still_due(state.inner()).await?;
    crate::prepare_app_relaunch(&app).await?;
    let result = platform::sleep_now();
    crate::cancel_prepared_app_relaunch(&app).await?;
    result
}

#[tauri::command]
#[specta::specta]
pub async fn request_system_hibernate(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    ensure_completion_action_still_due(state.inner()).await?;
    crate::prepare_app_relaunch(&app).await?;
    let result = platform::hibernate_now();
    crate::cancel_prepared_app_relaunch(&app).await?;
    result
}

#[tauri::command]
#[specta::specta]
pub async fn request_lock_screen() -> Result<(), String> {
    platform::lock_screen_now()
}

#[tauri::command]
#[specta::specta]
pub async fn prepare_app_relaunch(app: AppHandle) -> Result<(), String> {
    crate::prepare_app_relaunch(&app).await
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_prepared_app_relaunch(app: AppHandle) -> Result<(), String> {
    crate::cancel_prepared_app_relaunch(&app).await
}

/// Extract the OS-associated file-type icon for a file name.
///
/// The file does **not** need to exist on disk — the icon is resolved purely
/// from the extension's system association:
///
/// - **Windows**: `SHGetFileInfo` with `SHGFI_USEFILEATTRIBUTES`
/// - **macOS**: `NSWorkspace.iconForFileType:`
/// - **Linux**: freedesktop icon theme lookup via the `freedesktop` crate
///
/// Returns a PNG-encoded base64 data URL suitable for `<img>`, or `None`
/// when extraction fails so the frontend can fall back to a generic icon.
#[tauri::command]
#[specta::specta]
pub async fn extract_system_file_icon(file_name: String) -> Result<SystemFileIcon, String> {
    let ext = Path::new(&file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty());

    let mime_hint = ext.as_deref().and_then(mime_for_ext).map(String::from);

    let data_url = match &ext {
        Some(ext) => extract_icon(&file_name, ext),
        None => None,
    };

    Ok(SystemFileIcon {
        data_url,
        mime_hint,
    })
}

// ── Platform dispatch ──────────────────────────────────────────────────────

#[cfg(windows)]
fn extract_icon(file_name: &str, _ext: &str) -> Option<String> {
    extract_icon_windows(file_name)
}

#[cfg(target_os = "macos")]
fn extract_icon(_file_name: &str, ext: &str) -> Option<String> {
    extract_icon_macos(ext)
}

#[cfg(target_os = "linux")]
fn extract_icon(_file_name: &str, ext: &str) -> Option<String> {
    extract_icon_linux(ext)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn extract_icon(_file_name: &str, _ext: &str) -> Option<String> {
    None
}

// ── Windows: SHGetFileInfo ─────────────────────────────────────────────────

/// Windows implementation: `SHGetFileInfo` with `SHGFI_ICON |
/// SHGFI_USEFILEATTRIBUTES` resolves the icon from the extension's file
/// association without requiring the file to exist.
#[cfg(windows)]
fn extract_icon_windows(file_name: &str) -> Option<String> {
    use windows::Win32::UI::Shell::{
        SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_USEFILEATTRIBUTES,
    };

    // SHGetFileInfoW expects a wide string. A plain file name (no path) is
    // sufficient because SHGFI_USEFILEATTRIBUTES only looks at the extension.
    let wide: Vec<u16> = file_name.encode_utf16().chain(std::iter::once(0)).collect();

    let mut shfi = SHFILEINFOW::default();
    let result = unsafe {
        SHGetFileInfoW(
            windows::core::PCWSTR(wide.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL,
            Some(&mut shfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_USEFILEATTRIBUTES,
        )
    };

    if result == 0 || shfi.hIcon.is_invalid() {
        return None;
    }

    let png_bytes = unsafe { hicon_to_png(shfi.hIcon) };
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyIcon(shfi.hIcon) };
    png_bytes
}

/// Convert an `HICON` to a base64 PNG data URL. Extracts the bitmap via
/// `GetIconInfo` + `GetDIBits`, then encodes with the `image` crate.
#[cfg(windows)]
unsafe fn hicon_to_png(icon: windows::Win32::UI::WindowsAndMessaging::HICON) -> Option<String> {
    use windows::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

    let mut icon_info = ICONINFO::default();
    if GetIconInfo(icon, &mut icon_info).is_err() {
        return None;
    }
    // We only need the color bitmap (hbmColor). For monochrome icons
    // hbmColor is null and hbmMask holds the image; we handle the common
    // 32-bit RGBA case which covers virtually all modern file-type icons.
    let color_bmp = if !icon_info.hbmColor.is_invalid() {
        icon_info.hbmColor
    } else {
        icon_info.hbmMask
    };

    // Cleanup helper: free both bitmaps if valid.
    let cleanup = || {
        if !icon_info.hbmColor.is_invalid() {
            let _ = DeleteObject(icon_info.hbmColor.into());
        }
        if !icon_info.hbmMask.is_invalid() {
            let _ = DeleteObject(icon_info.hbmMask.into());
        }
    };

    let mut bmp = BITMAP::default();
    if GetObjectW(
        color_bmp.into(),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bmp as *mut _ as *mut _),
    ) == 0
    {
        cleanup();
        return None;
    }

    let width = bmp.bmWidth as usize;
    let height = bmp.bmHeight as usize;
    if width == 0 || height == 0 {
        cleanup();
        return None;
    }

    // Request 32-bit BGRA pixels (top-down DIB).
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // negative = top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut pixels = vec![0u8; width * height * 4];
    let hdc = GetDC(None);
    let got = GetDIBits(
        hdc,
        color_bmp,
        0,
        height as u32,
        Some(pixels.as_mut_ptr() as *mut _),
        &mut bi,
        DIB_RGB_COLORS,
    );
    let _ = ReleaseDC(None, hdc);
    cleanup();

    if got == 0 {
        return None;
    }

    // BGRA → RGBA
    for chunk in pixels.as_chunks_mut::<4>().0 {
        chunk.swap(0, 2); // B↔R
    }

    encode_rgba_as_png_data_url(width, height, &pixels)
}

// ── macOS: NSWorkspace.iconForFileType ─────────────────────────────────────

/// Pixel edge of the rendered macOS file icon. The task list shows icons at
/// up to 44 CSS px, i.e. 88 device px on a Retina display.
#[cfg(target_os = "macos")]
const MACOS_FILE_ICON_PIXELS: f64 = 96.0;

/// macOS implementation: `[NSWorkspace.sharedWorkspace iconForFileType:]`
/// returns the system-associated icon for an extension. The icon is rendered
/// once at [`MACOS_FILE_ICON_PIXELS`] and encoded as PNG.
///
/// Encoding `NSImage.TIFFRepresentation` instead (the previous approach)
/// picked the first bitmap of the icon family, which is the 1024 px one: a
/// 64-263 KB PNG per extension (about 4 MB once decoded by the webview), sent
/// over IPC and cached by the frontend for an icon drawn at 32 px.
#[cfg(target_os = "macos")]
fn extract_icon_macos(ext: &str) -> Option<String> {
    let png = render_file_icon_png_macos(ext, MACOS_FILE_ICON_PIXELS)?;
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png);
    Some(format!("data:image/png;base64,{b64}"))
}

#[cfg(target_os = "macos")]
fn render_file_icon_png_macos(ext: &str, pixels: f64) -> Option<Vec<u8>> {
    use objc2::runtime::AnyObject;
    use objc2::AnyThread;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext,
        NSImageInterpolation, NSWorkspace,
    };
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};

    let workspace = NSWorkspace::sharedWorkspace();
    // Deprecated in favor of iconForContentType:, which needs UTType from
    // objc2-uniform-type-identifiers; this accepts a bare extension.
    #[allow(deprecated)]
    let image = workspace.iconForFileType(&NSString::from_str(ext));

    // Draw into a bitmap of exactly `pixels` x `pixels`. Asking the image
    // for a CGImage of a proposed size is not enough: AppKit then returns the
    // nearest representation of the icon family (e.g. 256 px) unscaled.
    let edge = pixels as isize;
    // SAFETY: null planes make AppKit allocate the buffer; the remaining
    // arguments describe meshed 8-bit RGBA, which AppKit supports.
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            edge,
            edge,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }?;
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    // The current graphics context is per thread; saving and restoring the
    // state leaves this worker thread exactly as it was found.
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    context.setImageInterpolation(NSImageInterpolation::High);
    image.drawInRect(NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(pixels, pixels),
    ));
    context.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();

    // NSBitmapImageRepPropertyKey is an NSString alias; no properties needed.
    let properties = NSDictionary::<NSString, AnyObject>::new();
    // SAFETY: the empty dictionary trivially has the expected key/value types.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
    }?;
    // SAFETY: `png` is an immutable NSData that outlives the borrowed slice.
    Some(unsafe { png.as_bytes_unchecked() }.to_vec())
}

// ── Linux: freedesktop icon theme ──────────────────────────────────────────

/// Linux implementation: resolves the extension to a freedesktop icon name
/// (e.g. `video-mp4` → `video-x-generic`), then looks up the icon in the
/// current icon theme via the `freedesktop` crate. The icon file (PNG/ICO)
/// is read and re-encoded as PNG.
#[cfg(target_os = "linux")]
fn extract_icon_linux(ext: &str) -> Option<String> {
    // Map extension → freedesktop icon name.
    let icon_name = icon_name_for_ext(ext)?;

    // Look up the icon in the current theme.
    let icon_path = freedesktop::get_icon(&icon_name)?;

    // Read the icon file and encode as PNG data URL.
    let file_bytes = std::fs::read(&icon_path).ok()?;

    // Try to decode with the `image` crate (handles PNG, ICO, XPM, etc.).
    let img = image::load_from_memory(&file_bytes).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    encode_rgba_as_png_data_url(w as usize, h as usize, rgba.as_raw())
}

/// Map a file extension to a freedesktop icon name. Uses the generic
/// category icon (e.g. `video-x-generic`, `x-office-document`) since
/// freedesktop icon themes ship these as standard entries. The
/// `freedesktop::get_icon` call resolves the theme fallback chain.
#[cfg(target_os = "linux")]
fn icon_name_for_ext(ext: &str) -> Option<String> {
    // freedesktop icon naming convention uses "category-x-generic" for
    // generic file-type icons. Some categories (archives, executables) use
    // MIME-style names directly.
    Some(category_prefix(ext)?.to_string())
}

#[cfg(target_os = "linux")]
fn category_prefix(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "flv" | "wmv" | "m4v" | "mpg" | "mpeg" | "ts" => {
            "video-x-generic"
        }
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "opus" | "m4a" | "wma" => "audio-x-generic",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg" | "tiff" | "ico" => {
            "image-x-generic"
        }
        "pdf" => "x-office-document",
        "doc" | "docx" | "odt" | "rtf" | "txt" | "md" => "x-office-document",
        "xls" | "xlsx" | "ods" | "csv" | "tsv" => "x-office-spreadsheet",
        "ppt" | "pptx" | "odp" => "x-office-presentation",
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" => "package-x-generic",
        "exe" | "msi" | "deb" | "rpm" | "apk" | "appimage" => "application-x-executable",
        "torrent" => "application-x-bittorrent",
        "iso" | "img" => "application-x-cd-image",
        "js" | "py" | "rs" | "go" | "java" | "c" | "cpp" | "h" | "json" | "xml" | "yaml"
        | "html" | "css" => "text-x-script",
        _ => "text-x-generic",
    })
}

// ── Shared helpers ─────────────────────────────────────────────────────────

/// Encode raw RGBA pixels as a PNG base64 data URL.
#[cfg(any(windows, target_os = "linux"))]
fn encode_rgba_as_png_data_url(width: usize, height: usize, rgba: &[u8]) -> Option<String> {
    let img = image::RgbaImage::from_raw(width as u32, height as u32, rgba.to_vec())?;
    let mut png = Vec::with_capacity(rgba.len());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &png);
    Some(format!("data:image/png;base64,{b64}"))
}

/// Very small extension→MIME hint map. Not exhaustive — just the common
/// download categories so the frontend has a fallback label.
fn mime_for_ext(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "flv" | "wmv" | "m4v" => "video",
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "opus" | "m4a" => "audio",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg" | "ico" => "image",
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" => "archive",
        "pdf" => "application/pdf",
        "exe" | "msi" | "apk" | "deb" | "rpm" | "dmg" => "application",
        "torrent" => "application/x-bittorrent",
        "iso" | "img" => "application/x-iso9660-image",
        "txt" | "md" => "text/plain",
        "doc" | "docx" => "application/msword",
        "xls" | "xlsx" | "csv" => "application/vnd.ms-excel",
        _ => return None,
    })
}

#[cfg(all(test, target_os = "macos"))]
mod macos_file_icon_tests {
    use super::*;

    fn png_dimensions(png: &[u8]) -> (u32, u32) {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "not a PNG");
        let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        (width, height)
    }

    #[test]
    fn file_icon_is_rendered_at_the_requested_pixel_size() {
        for ext in ["pdf", "zip", "mp4", "definitely-unknown-ext"] {
            let png = render_file_icon_png_macos(ext, MACOS_FILE_ICON_PIXELS)
                .unwrap_or_else(|| panic!("no icon for .{ext}"));
            assert_eq!(png_dimensions(&png), (96, 96), ".{ext}");
            assert!(
                png.len() < 64 * 1024,
                ".{ext} icon is {} bytes; expected a small fixed-size PNG",
                png.len()
            );
        }
    }

    #[test]
    fn data_url_is_png() {
        let url = extract_icon_macos("txt").expect("txt icon");
        assert!(url.starts_with("data:image/png;base64,"));
    }
}
