use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use image::{codecs::jpeg::JpegEncoder, Rgba};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};

/// Screen-space rectangle of a sensitive control (e.g. focused password input)
/// that must be redacted locally before any screenshot leaves the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedactRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Fast (< 2 ms) UIA check: returns the bounding rectangle of the currently focused
/// element ONLY if it is a password field (`IsPassword == true`).
/// Never walks the full accessibility tree.
pub fn focused_password_rect() -> Option<RedactRect> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let res = (|| -> Option<RedactRect> {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let el = uia.GetFocusedElement().ok()?;
            let is_pw = el.CurrentIsPassword().ok()?.as_bool();
            if !is_pw {
                return None;
            }
            let r = el.CurrentBoundingRectangle().ok()?;
            let w = r.right - r.left;
            let h = r.bottom - r.top;
            if w <= 0 || h <= 0 {
                return None;
            }
            Some(RedactRect {
                x: r.left.saturating_sub(4),
                y: r.top.saturating_sub(4),
                w: w + 8,
                h: h + 8,
            })
        })();
        CoUninitialize();
        res
    }
}

/// Blacks out `rects` (mapped from screen coordinates to JPEG pixels) on the
/// in-memory JPEG copy before transmission. Returns `None` if decoding or encoding
/// fails while redaction rects are present (fail-closed — never leak unmasked frame!).
pub fn mask_regions_jpeg_b64_checked(
    b64: &str,
    screen_w: u32,
    screen_h: u32,
    rects: &[RedactRect],
) -> Option<String> {
    if rects.is_empty() {
        return Some(b64.to_string());
    }
    if screen_w == 0 || screen_h == 0 {
        return None;
    }
    let bytes = B64.decode(b64).ok()?;
    let dyn_img = image::load_from_memory(&bytes).ok()?;
    let mut img = dyn_img.to_rgba8();
    let (iw, ih) = img.dimensions();
    let sx = iw as f32 / screen_w as f32;
    let sy = ih as f32 / screen_h as f32;
    let mask = Rgba([18, 18, 22, 255]);

    for rect in rects {
        let x0 = (rect.x as f32 * sx).floor().max(0.0) as u32;
        let y0 = (rect.y as f32 * sy).floor().max(0.0) as u32;
        let x1 = ((rect.x + rect.w) as f32 * sx).ceil().min(iw as f32).max(0.0) as u32;
        let y1 = ((rect.y + rect.h) as f32 * sy).ceil().min(ih as f32).max(0.0) as u32;
        for y in y0..y1 {
            for x in x0..x1 {
                img.put_pixel(x, y, mask);
            }
        }
    }

    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut out = Vec::with_capacity(bytes.len());
    let mut enc = JpegEncoder::new_with_quality(&mut out, 74);
    enc.encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
        .ok()?;
    Some(B64.encode(&out))
}

/// Shared helper: masks the currently focused password field (if any).
/// Returns `None` if a password field is focused and masking fails (drop frame!).
pub fn prepare_jpeg_for_upload(b64: &str, screen_w: u32, screen_h: u32) -> Option<String> {
    if let Some(pw) = focused_password_rect() {
        mask_regions_jpeg_b64_checked(b64, screen_w, screen_h, &[pw])
    } else {
        Some(b64.to_string())
    }
}

/// Kept for unit tests; delegates to fail-closed checked masker.
#[cfg(test)]
pub fn mask_regions_jpeg_b64(
    b64: &str,
    screen_w: u32,
    screen_h: u32,
    rects: &[RedactRect],
) -> String {
    mask_regions_jpeg_b64_checked(b64, screen_w, screen_h, rects).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_sensitive_region_to_dark_pixels() {
        let img = image::RgbImage::from_pixel(320, 200, image::Rgb([250, 250, 250]));
        let mut raw = Vec::new();
        JpegEncoder::new_with_quality(&mut raw, 72)
            .encode(img.as_raw(), 320, 200, image::ExtendedColorType::Rgb8)
            .unwrap();
        let orig = B64.encode(&raw);

        let masked = mask_regions_jpeg_b64(
            &orig,
            1920,
            1200,
            &[RedactRect { x: 600, y: 300, w: 600, h: 120 }],
        );
        assert_ne!(orig, masked);
        let decoded = B64.decode(&masked).unwrap();
        let reloaded = image::load_from_memory(&decoded).unwrap().to_rgb8();
        let px = reloaded.get_pixel(150, 60);
        assert!(px[0] < 40 && px[1] < 40 && px[2] < 45, "expected masked dark pixel, got {px:?}");
        let outside = reloaded.get_pixel(10, 10);
        assert!(outside[0] > 220, "expected untouched pixel outside rect, got {outside:?}");
    }
}
