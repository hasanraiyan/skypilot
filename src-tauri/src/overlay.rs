use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use image::{codecs::jpeg::JpegEncoder, Rgba};

/// Visual marker drawn onto the IN-MEMORY JPEG copy sent to Gemini Live.
/// Never draws on the user's real screen (zero flicker, zero UI interference).
#[derive(Debug, Clone, Copy)]
pub enum ActionMarker {
    Click { x: i32, y: i32 },
    Drag { x1: i32, y1: i32, x2: i32, y2: i32 },
}

/// Decodes a base64 JPEG, overlays a crisp red+white crosshair (or drag line+target ring)
/// at coordinates mapped from `(screen_w, screen_h)` to the JPEG's actual resolution,
/// and re-encodes to base64 JPEG. Safely falls back to the original base64 on any error.
pub fn annotate_jpeg_b64(b64: &str, screen_w: u32, screen_h: u32, marker: ActionMarker) -> String {
    if screen_w == 0 || screen_h == 0 {
        return b64.to_string();
    }
    let Ok(bytes) = B64.decode(b64) else {
        return b64.to_string();
    };
    let Ok(dyn_img) = image::load_from_memory(&bytes) else {
        return b64.to_string();
    };
    let mut img = dyn_img.to_rgba8();
    let (iw, ih) = img.dimensions();
    if iw == 0 || ih == 0 {
        return b64.to_string();
    }

    let scale_x = iw as f32 / screen_w as f32;
    let scale_y = ih as f32 / screen_h as f32;
    let red = Rgba([239, 35, 60, 255]);
    let white = Rgba([255, 255, 255, 255]);

    match marker {
        ActionMarker::Click { x, y } => {
            let cx = (x as f32 * scale_x).round() as i32;
            let cy = (y as f32 * scale_y).round() as i32;
            draw_click_target(&mut img, cx, cy, red, white);
        }
        ActionMarker::Drag { x1, y1, x2, y2 } => {
            let sx = (x1 as f32 * scale_x).round() as i32;
            let sy = (y1 as f32 * scale_y).round() as i32;
            let ex = (x2 as f32 * scale_x).round() as i32;
            let ey = (y2 as f32 * scale_y).round() as i32;
            draw_line(&mut img, sx, sy, ex, ey, white, 4);
            draw_line(&mut img, sx, sy, ex, ey, red, 2);
            draw_filled_circle(&mut img, sx, sy, 6, white);
            draw_filled_circle(&mut img, sx, sy, 4, red);
            draw_click_target(&mut img, ex, ey, red, white);
        }
    }

    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut out = Vec::with_capacity(bytes.len() + 2048);
    let mut enc = JpegEncoder::new_with_quality(&mut out, 78);
    if enc
        .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
        .is_ok()
    {
        B64.encode(&out)
    } else {
        b64.to_string()
    }
}

fn draw_click_target(img: &mut image::RgbaImage, cx: i32, cy: i32, red: Rgba<u8>, white: Rgba<u8>) {
    // High-contrast outer white ring + red ring + crosshair arms
    draw_ring(img, cx, cy, 14, 2, white);
    draw_ring(img, cx, cy, 12, 2, red);
    draw_line(img, cx - 20, cy, cx - 7, cy, white, 3);
    draw_line(img, cx + 7, cy, cx + 20, cy, white, 3);
    draw_line(img, cx, cy - 20, cx, cy - 7, white, 3);
    draw_line(img, cx, cy + 7, cx, cy + 20, white, 3);
    draw_line(img, cx - 19, cy, cx - 7, cy, red, 1);
    draw_line(img, cx + 7, cy, cx + 19, cy, red, 1);
    draw_line(img, cx, cy - 19, cx, cy - 7, red, 1);
    draw_line(img, cx, cy + 7, cx, cy + 19, red, 1);
    draw_filled_circle(img, cx, cy, 3, red);
}

fn put_px(img: &mut image::RgbaImage, x: i32, y: i32, color: Rgba<u8>) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if x >= 0 && y >= 0 && x < w && y < h {
        img.put_pixel(x as u32, y as u32, color);
    }
}

fn draw_filled_circle(img: &mut image::RgbaImage, cx: i32, cy: i32, r: i32, color: Rgba<u8>) {
    let r2 = r * r;
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r2 {
                put_px(img, cx + dx, cy + dy, color);
            }
        }
    }
}

fn draw_ring(img: &mut image::RgbaImage, cx: i32, cy: i32, r: i32, thick: i32, color: Rgba<u8>) {
    let inner = (r - thick).max(0);
    let inner2 = inner * inner;
    let outer2 = r * r;
    for dy in -r..=r {
        for dx in -r..=r {
            let d2 = dx * dx + dy * dy;
            if d2 >= inner2 && d2 <= outer2 {
                put_px(img, cx + dx, cy + dy, color);
            }
        }
    }
}

fn draw_line(
    img: &mut image::RgbaImage,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: Rgba<u8>,
    thickness: i32,
) {
    let dx = (x1 - x0).abs();
    let dy = (y1 - y0).abs();
    let steps = dx.max(dy).max(1);
    let half = (thickness / 2).max(0);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let px = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
        let py = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
        for oy in -half..=half {
            for ox in -half..=half {
                put_px(img, px + ox, py + oy, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotate_click_produces_modified_valid_jpeg() {
        let img = image::RgbImage::from_pixel(320, 200, image::Rgb([240, 240, 240]));
        let mut raw = Vec::new();
        JpegEncoder::new_with_quality(&mut raw, 72)
            .encode(img.as_raw(), 320, 200, image::ExtendedColorType::Rgb8)
            .unwrap();
        let orig = B64.encode(&raw);

        let annotated = annotate_jpeg_b64(&orig, 1920, 1200, ActionMarker::Click { x: 960, y: 600 });
        assert_ne!(orig, annotated);
        let decoded = B64.decode(&annotated).unwrap();
        let reloaded = image::load_from_memory(&decoded).unwrap().to_rgb8();
        let center = reloaded.get_pixel(160, 100);
        // Center dot should be strongly red compared to light gray background.
        assert!(center[0] > 180 && center[1] < 90, "expected red pixel, got {center:?}");
    }
}
