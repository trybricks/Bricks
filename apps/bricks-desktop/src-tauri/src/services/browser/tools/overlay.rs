//! Set-of-Marks PNG overlay annotation and region cropping (`zoom`) using `image`.

use super::super::snapshot::ElementBounds;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage, imageops};
use std::io::Cursor;

/// Coordinate space accepted by targeting and `zoom` parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoordSpace {
    #[default]
    Normalized,
    Viewport,
}

impl CoordSpace {
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None => Ok(Self::Normalized),
            Some(s) => match s.to_ascii_lowercase().as_str() {
                "normalized" | "norm" | "0..1000" => Ok(Self::Normalized),
                "viewport" | "css" | "px" | "pixels" => Ok(Self::Viewport),
                other => Err(format!(
                    "Unknown coord_space '{other}'. Use 'normalized' (0..1000) or 'viewport' (CSS pixels)."
                )),
            },
        }
    }
}

/// Converts `(x, y)` in `coord_space` into CSS viewport pixels.
pub fn to_viewport_coords(
    x: f64,
    y: f64,
    coord_space: CoordSpace,
    viewport: (f64, f64),
) -> Result<(f64, f64), String> {
    if !x.is_finite() || !y.is_finite() {
        return Err("Coordinates 'x' and 'y' must be finite numbers.".to_string());
    }
    match coord_space {
        CoordSpace::Normalized => {
            let vw = viewport.0.max(1.0);
            let vh = viewport.1.max(1.0);
            let nx = x.clamp(0.0, 1000.0);
            let ny = y.clamp(0.0, 1000.0);
            Ok(((nx / 1000.0) * vw, (ny / 1000.0) * vh))
        }
        CoordSpace::Viewport => Ok((x, y)),
    }
}

/// Converts CSS viewport `(x, y)` to rounded `0..=1000` normalized coordinates for legends.
pub fn viewport_to_normalized(x: f64, y: f64, viewport: (f64, f64)) -> (u32, u32) {
    let vw = viewport.0.max(1.0);
    let vh = viewport.1.max(1.0);
    let nx = ((x / vw) * 1000.0).round().clamp(0.0, 1000.0) as u32;
    let ny = ((y / vh) * 1000.0).round().clamp(0.0, 1000.0) as u32;
    (nx, ny)
}

/// One element entry rendered onto a Set-of-Marks screenshot.
#[derive(Debug, Clone)]
pub struct AnnotateItem {
    pub ref_id: String,
    pub role: String,
    pub name: String,
    pub bounds: ElementBounds,
}

/// Result of annotating a screenshot PNG with bounding boxes and ID badges.
#[derive(Debug, Clone)]
pub struct AnnotatedOverlay {
    pub png_bytes: Vec<u8>,
    pub legend_lines: Vec<String>,
    pub labeled_count: usize,
}

const PALETTE: &[Rgba<u8>] = &[
    Rgba([229, 57, 53, 255]),  // red
    Rgba([30, 136, 229, 255]), // blue
    Rgba([67, 160, 71, 255]),  // green
    Rgba([244, 81, 30, 255]),  // deep orange
    Rgba([142, 36, 170, 255]), // purple
    Rgba([0, 137, 123, 255]),  // teal
];

/// Draws Set-of-Marks bounding boxes and crisp numeric ID badges onto a PNG screenshot.
pub fn annotate_screenshot_png(
    png_bytes: &[u8],
    viewport: (f64, f64),
    items: &[AnnotateItem],
    full_page: bool,
) -> Result<AnnotatedOverlay, String> {
    let mut img = image::load_from_memory_with_format(png_bytes, ImageFormat::Png)
        .map_err(|e| format!("Failed to decode screenshot PNG: {e}"))?
        .into_rgba8();

    let (img_w, img_h) = img.dimensions();
    if img_w == 0 || img_h == 0 {
        return Err("Screenshot PNG has zero dimensions.".to_string());
    }

    let vp_w = viewport.0.max(1.0);
    let vp_h = viewport.1.max(1.0);
    let scale_x = (img_w as f64) / vp_w;
    let scale_y = if full_page {
        scale_x
    } else {
        (img_h as f64) / vp_h
    };

    let glyph_scale: u32 = if img_w >= 1600 { 3 } else { 2 };
    let border_thickness: u32 = if img_w >= 1600 { 3 } else { 2 };

    let mut legend_lines = Vec::with_capacity(items.len());
    let mut labeled_count = 0usize;

    for (idx, item) in items.iter().enumerate() {
        let color = PALETTE[idx % PALETTE.len()];
        let b = item.bounds;

        let x0_f = (b.x * scale_x).round();
        let y0_f = (b.y * scale_y).round();
        let x1_f = ((b.x + b.width) * scale_x).round();
        let y1_f = ((b.y + b.height) * scale_y).round();

        let x0 = (x0_f.max(0.0) as u32).min(img_w.saturating_sub(1));
        let y0 = (y0_f.max(0.0) as u32).min(img_h.saturating_sub(1));
        let x1 = (x1_f.max(0.0) as u32).min(img_w);
        let y1 = (y1_f.max(0.0) as u32).min(img_h);

        if x1 <= x0 || y1 <= y0 {
            continue;
        }

        draw_rect_outline(&mut img, x0, y0, x1 - x0, y1 - y0, border_thickness, color);

        let badge_text = item
            .ref_id
            .strip_prefix("ref_")
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or(&item.ref_id);
        draw_badge(&mut img, x0, y0, badge_text, glyph_scale, color);

        let cx = b.x + b.width / 2.0;
        let cy = b.y + b.height / 2.0;
        let (nx, ny) = viewport_to_normalized(cx, cy, viewport);
        let name_part = if item.name.is_empty() {
            String::new()
        } else {
            format!(" \"{}\"", item.name)
        };
        legend_lines.push(format!(
            "[{}] {}{} @ norm=({nx},{ny}) px=({:.0},{:.0}) bounds=({:.0},{:.0},{:.0},{:.0})",
            item.ref_id, item.role, name_part, cx, cy, b.x, b.y, b.width, b.height
        ));
        labeled_count += 1;
    }

    let encoded = encode_rgba_png(&img)?;
    Ok(AnnotatedOverlay {
        png_bytes: encoded,
        legend_lines,
        labeled_count,
    })
}

/// Result of cropping a screenshot region.
#[derive(Debug, Clone)]
pub struct ZoomCropResult {
    pub png_bytes: Vec<u8>,
    pub crop_x: u32,
    pub crop_y: u32,
    pub crop_w: u32,
    pub crop_h: u32,
    pub src_w: u32,
    pub src_h: u32,
}

/// Crops `[x0, y0, x1, y1]` from a PNG screenshot via `image::imageops::crop_imm`.
pub fn crop_screenshot_png(
    png_bytes: &[u8],
    viewport: (f64, f64),
    region: [f64; 4],
    coord_space: CoordSpace,
) -> Result<ZoomCropResult, String> {
    if !region.iter().all(|v| v.is_finite()) {
        return Err("Zoom 'region' coordinates must all be finite numbers.".to_string());
    }

    let img = image::load_from_memory_with_format(png_bytes, ImageFormat::Png)
        .map_err(|e| format!("Failed to decode screenshot PNG: {e}"))?
        .into_rgba8();
    let (src_w, src_h) = img.dimensions();
    if src_w == 0 || src_h == 0 {
        return Err("Screenshot PNG has zero dimensions.".to_string());
    }

    let [rx0, ry0, rx1, ry1] = region;
    let (px0, py0, px1, py1) = match coord_space {
        CoordSpace::Normalized => {
            let nx0 = rx0.clamp(0.0, 1000.0);
            let ny0 = ry0.clamp(0.0, 1000.0);
            let nx1 = rx1.clamp(0.0, 1000.0);
            let ny1 = ry1.clamp(0.0, 1000.0);
            if nx0 >= nx1 || ny0 >= ny1 {
                return Err(
                    "Zoom 'region' [x0, y0, x1, y1] must satisfy x0 < x1 and y0 < y1 within 0..1000."
                        .to_string(),
                );
            }
            (
                ((nx0 / 1000.0) * src_w as f64).floor() as u32,
                ((ny0 / 1000.0) * src_h as f64).floor() as u32,
                ((nx1 / 1000.0) * src_w as f64).ceil() as u32,
                ((ny1 / 1000.0) * src_h as f64).ceil() as u32,
            )
        }
        CoordSpace::Viewport => {
            if rx0 >= rx1 || ry0 >= ry1 {
                return Err(
                    "Zoom 'region' [x0, y0, x1, y1] must satisfy x0 < x1 and y0 < y1.".to_string(),
                );
            }
            let scale_x = (src_w as f64) / viewport.0.max(1.0);
            let scale_y = (src_h as f64) / viewport.1.max(1.0);
            (
                (rx0 * scale_x).max(0.0).floor() as u32,
                (ry0 * scale_y).max(0.0).floor() as u32,
                (rx1 * scale_x).max(0.0).ceil() as u32,
                (ry1 * scale_y).max(0.0).ceil() as u32,
            )
        }
    };

    let crop_x = px0.min(src_w.saturating_sub(1));
    let crop_y = py0.min(src_h.saturating_sub(1));
    let crop_x1 = px1.clamp(crop_x + 1, src_w);
    let crop_y1 = py1.clamp(crop_y + 1, src_h);
    let crop_w = crop_x1 - crop_x;
    let crop_h = crop_y1 - crop_y;

    let cropped = imageops::crop_imm(&img, crop_x, crop_y, crop_w, crop_h).to_image();
    let encoded = encode_rgba_png(&cropped)?;
    Ok(ZoomCropResult {
        png_bytes: encoded,
        crop_x,
        crop_y,
        crop_w,
        crop_h,
        src_w,
        src_h,
    })
}

fn encode_rgba_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .map_err(|e| format!("Failed to encode PNG: {e}"))?;
    Ok(buf)
}

fn draw_rect_outline(
    img: &mut RgbaImage,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    thickness: u32,
    color: Rgba<u8>,
) {
    let (img_w, img_h) = img.dimensions();
    let x_end = x.saturating_add(w).min(img_w);
    let y_end = y.saturating_add(h).min(img_h);
    let t = thickness.max(1);

    for dy in 0..t {
        let top = y.saturating_add(dy);
        let bot = y_end.saturating_sub(1 + dy);
        for px in x..x_end {
            if top < img_h {
                img.put_pixel(px, top, color);
            }
            if bot < img_h {
                img.put_pixel(px, bot, color);
            }
        }
    }
    for dx in 0..t {
        let left = x.saturating_add(dx);
        let right = x_end.saturating_sub(1 + dx);
        for py in y..y_end {
            if left < img_w {
                img.put_pixel(left, py, color);
            }
            if right < img_w {
                img.put_pixel(right, py, color);
            }
        }
    }
}

fn draw_badge(
    img: &mut RgbaImage,
    anchor_x: u32,
    anchor_y: u32,
    label: &str,
    scale: u32,
    bg: Rgba<u8>,
) {
    let chars: Vec<char> = label.chars().take(6).collect();
    if chars.is_empty() {
        return;
    }
    let (img_w, img_h) = img.dimensions();
    let pad_x = scale * 2;
    let pad_y = scale;
    let glyph_w = 5 * scale;
    let glyph_h = 7 * scale;
    let gap = scale;
    let badge_w =
        pad_x * 2 + (chars.len() as u32) * glyph_w + (chars.len().saturating_sub(1) as u32) * gap;
    let badge_h = pad_y * 2 + glyph_h;

    let bx = anchor_x.min(img_w.saturating_sub(badge_w.min(img_w)));
    let by = if anchor_y >= badge_h {
        anchor_y - badge_h
    } else {
        anchor_y
    }
    .min(img_h.saturating_sub(badge_h.min(img_h)));

    let outline = Rgba([18, 18, 18, 255]);
    fill_rect(img, bx, by, badge_w, badge_h, bg);
    draw_rect_outline(img, bx, by, badge_w, badge_h, 1, outline);

    let fg = Rgba([255, 255, 255, 255]);
    for (i, ch) in chars.iter().enumerate() {
        let gx = bx + pad_x + (i as u32) * (glyph_w + gap);
        let gy = by + pad_y;
        draw_glyph_5x7(img, gx, gy, *ch, scale, fg);
    }
}

fn fill_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, color: Rgba<u8>) {
    let (img_w, img_h) = img.dimensions();
    let x_end = x.saturating_add(w).min(img_w);
    let y_end = y.saturating_add(h).min(img_h);
    for py in y..y_end {
        for px in x..x_end {
            img.put_pixel(px, py, color);
        }
    }
}

fn draw_glyph_5x7(img: &mut RgbaImage, x: u32, y: u32, ch: char, scale: u32, color: Rgba<u8>) {
    let rows = glyph_5x7(ch);
    let (img_w, img_h) = img.dimensions();
    for (ry, bits) in rows.iter().enumerate() {
        for rx in 0..5u32 {
            if (bits >> (4 - rx)) & 1 == 1 {
                let px0 = x + rx * scale;
                let py0 = y + (ry as u32) * scale;
                for sy in 0..scale {
                    for sx in 0..scale {
                        let px = px0 + sx;
                        let py = py0 + sy;
                        if px < img_w && py < img_h {
                            img.put_pixel(px, py, color);
                        }
                    }
                }
            }
        }
    }
}

const fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        '#' => [
            0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010,
        ],
        '_' => [
            0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        'r' | 'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'e' | 'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'f' | 'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        _ => [
            0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111,
        ],
    }
}
