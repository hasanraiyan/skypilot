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

/// Draws a very faint 0-1000 coordinate grid + crisp edge ticks onto the IN-MEMORY
/// JPEG copy sent to Gemini Live so non-native computer-use models can read exact
/// normalized (x, y) coordinates instead of guessing blindly.
#[allow(dead_code)]
pub fn draw_coord_grid_jpeg_b64(b64: &str) -> String {
    let Ok(bytes) = B64.decode(b64) else {
        return b64.to_string();
    };
    let Ok(dyn_img) = image::load_from_memory(&bytes) else {
        return b64.to_string();
    };
    let mut img = dyn_img.to_rgba8();
    let (w, h) = img.dimensions();
    if w < 100 || h < 100 {
        return b64.to_string();
    }

    // Subtle translucent grid lines every 100 normalized units (0..1000).
    for step in 1..10u32 {
        let gx = ((w as f32) * (step as f32 / 10.0)).round() as i32;
        let gy = ((h as f32) * (step as f32 / 10.0)).round() as i32;
        let is_mid = step == 5;
        let alpha = if is_mid { 0.22 } else { 0.13 };

        for y in 0..h as i32 {
            blend_px(&mut img, gx, y, [0, 140, 255], alpha);
        }
        for x in 0..w as i32 {
            blend_px(&mut img, x, gy, [0, 140, 255], alpha);
        }

        // Small high-contrast tick notches on top/left edges for easy counting.
        let tick = if is_mid { 10 } else { 6 };
        for t in 0..tick {
            blend_px(&mut img, gx, t, [255, 60, 60], 0.85);
            blend_px(&mut img, gx + 1, t, [255, 255, 255], 0.65);
            blend_px(&mut img, t, gy, [255, 60, 60], 0.85);
            blend_px(&mut img, t, gy + 1, [255, 255, 255], 0.65);
        }
    }

    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut out = Vec::with_capacity(bytes.len() + 2048);
    let mut enc = JpegEncoder::new_with_quality(&mut out, 74);
    if enc
        .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
        .is_ok()
    {
        B64.encode(&out)
    } else {
        b64.to_string()
    }
}

/// Set-of-Marks (SoM): overlays crisp numbered badges (`0`, `1`, `2`...) directly on the
/// in-memory JPEG sent to the vision model so it can classify controls by index (`invoke_element`)
/// instead of guessing raw coordinates.
pub fn draw_som_badges_jpeg_b64(
    b64: &str,
    screen_w: u32,
    screen_h: u32,
    marks: &[(usize, i32, i32)],
) -> String {
    if screen_w == 0 || screen_h == 0 || marks.is_empty() {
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
    let white = Rgba([255, 255, 255, 255]);
    let blue = Rgba([29, 78, 216, 255]);

    for &(idx, px, py) in marks.iter().take(12) {
        let cx = (px as f32 * scale_x).round() as i32;
        let cy = (py as f32 * scale_y).round() as i32;
        let label = idx.to_string();
        let w = (label.len() as i32) * 6 + 6;
        let h = 11;
        let x0 = (cx - w / 2).clamp(0, (iw as i32).saturating_sub(w + 1));
        let y0 = (cy - h / 2).clamp(0, (ih as i32).saturating_sub(h + 1));

        for dy in -1..=h {
            for dx in -1..=w {
                let is_border = dy == -1 || dy == h || dx == -1 || dx == w;
                let x = x0 + dx;
                let y = y0 + dy;
                if x >= 0 && y >= 0 && (x as u32) < iw && (y as u32) < ih {
                    img.put_pixel(x as u32, y as u32, if is_border { white } else { blue });
                }
            }
        }
        for (di, ch) in label.chars().enumerate() {
            if let Some(d) = ch.to_digit(10) {
                draw_digit_4x7(&mut img, x0 + 3 + (di as i32) * 6, y0 + 2, d as usize, white);
            }
        }
    }

    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut out = Vec::with_capacity(bytes.len() + 2048);
    let mut enc = JpegEncoder::new_with_quality(&mut out, 74);
    if enc
        .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
        .is_ok()
    {
        B64.encode(&out)
    } else {
        b64.to_string()
    }
}

fn draw_digit_4x7(img: &mut image::RgbaImage, x0: i32, y0: i32, digit: usize, color: Rgba<u8>) {
    // Minimal 4x7 bitmap font for 0..=9 (each row is a 4-bit mask).
    const FONT: [[u8; 7]; 10] = [
        [0b0110, 0b1001, 0b1001, 0b1001, 0b1001, 0b1001, 0b0110], // 0
        [0b0010, 0b0110, 0b0010, 0b0010, 0b0010, 0b0010, 0b0111], // 1
        [0b0110, 0b1001, 0b0001, 0b0010, 0b0100, 0b1000, 0b1111], // 2
        [0b1110, 0b0001, 0b0001, 0b0110, 0b0001, 0b0001, 0b1110], // 3
        [0b0010, 0b0110, 0b1010, 0b1111, 0b0010, 0b0010, 0b0010], // 4
        [0b1111, 0b1000, 0b1110, 0b0001, 0b0001, 0b1001, 0b0110], // 5
        [0b0110, 0b1000, 0b1110, 0b1001, 0b1001, 0b1001, 0b0110], // 6
        [0b1111, 0b0001, 0b0010, 0b0100, 0b0100, 0b0100, 0b0100], // 7
        [0b0110, 0b1001, 0b1001, 0b0110, 0b1001, 0b1001, 0b0110], // 8
        [0b0110, 0b1001, 0b1001, 0b0111, 0b0001, 0b0010, 0b1100], // 9
    ];
    if digit >= 10 {
        return;
    }
    let (iw, ih) = img.dimensions();
    for (ry, bits) in FONT[digit].iter().enumerate() {
        for rx in 0..4u8 {
            if (bits >> (3 - rx)) & 1 == 1 {
                let x = x0 + rx as i32;
                let y = y0 + ry as i32;
                if x >= 0 && y >= 0 && (x as u32) < iw && (y as u32) < ih {
                    img.put_pixel(x as u32, y as u32, color);
                }
            }
        }
    }
}

#[allow(dead_code)]
fn blend_px(img: &mut image::RgbaImage, x: i32, y: i32, rgb: [u8; 3], alpha: f32) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if x < 0 || y < 0 || x >= w || y >= h {
        return;
    }
    let p = img.get_pixel_mut(x as u32, y as u32);
    let inv = 1.0 - alpha;
    p[0] = (p[0] as f32 * inv + rgb[0] as f32 * alpha).round() as u8;
    p[1] = (p[1] as f32 * inv + rgb[1] as f32 * alpha).round() as u8;
    p[2] = (p[2] as f32 * inv + rgb[2] as f32 * alpha).round() as u8;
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
