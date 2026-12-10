use std::io::Cursor;
use std::path::Path;

use image::{GenericImageView, ImageFormat, RgbaImage};

use crate::models::TemplateDocument;
use crate::store::safe_filename;

pub struct PxlsOverlay {
    pub png: Vec<u8>,
    pub ox: i64,
    pub oy: i64,
    pub width: u32,
    pub height: u32,
}

pub async fn render_pxls_overlay(
    doc: &TemplateDocument,
    data_dir: &Path,
) -> Result<PxlsOverlay, String> {
    // Gather placed images (first source per template entry).
    struct Placed {
        x: i64,
        y: i64,
        img: image::DynamicImage,
        frame_w: u32,
        frame_h: u32,
    }

    let mut placed: Vec<Placed> = Vec::new();

    // Draw order: later entries first, earlier entries last (higher priority on top).
    // We collect in order then draw in reverse.
    for t in &doc.templates {
        let Some(src) = t.sources.iter().find(|s| !s.trim().is_empty()) else {
            continue;
        };
        let Some(bytes) = load_source_bytes(src, data_dir).await else {
            continue;
        };
        let Ok(img) = image::load_from_memory(&bytes) else {
            continue;
        };

        let (iw, ih) = img.dimensions();
        let frame_w = t.frameWidth.unwrap_or(iw as i64).max(0) as u32;
        let frame_h = t.frameHeight.unwrap_or(ih as i64).max(0) as u32;
        let frame_w = frame_w.min(iw).max(1);
        let frame_h = frame_h.min(ih).max(1);

        placed.push(Placed {
            x: t.x,
            y: t.y,
            img,
            frame_w,
            frame_h,
        });
    }

    if placed.is_empty() {
        return Err("no template images could be loaded".to_string());
    }

    let min_x = placed.iter().map(|p| p.x).min().unwrap_or(0);
    let min_y = placed.iter().map(|p| p.y).min().unwrap_or(0);
    let max_x = placed
        .iter()
        .map(|p| p.x + p.frame_w as i64)
        .max()
        .unwrap_or(min_x + 1);
    let max_y = placed
        .iter()
        .map(|p| p.y + p.frame_h as i64)
        .max()
        .unwrap_or(min_y + 1);

    let width = (max_x - min_x).max(1) as u32;
    let height = (max_y - min_y).max(1) as u32;

    // Safety cap to avoid absurd allocations.
    const MAX_PIXELS: u64 = 40_000_000; // ~40MP
    if (width as u64) * (height as u64) > MAX_PIXELS {
        return Err(format!(
            "overlay too large ({}x{}). Reduce template bounds.",
            width, height
        ));
    }

    let mut canvas: RgbaImage = RgbaImage::new(width, height);

    // Draw later entries first, earlier entries last.
    for p in placed.iter().rev() {
        let ox = (p.x - min_x) as i32;
        let oy = (p.y - min_y) as i32;
        let src = p.img.crop_imm(0, 0, p.frame_w, p.frame_h).to_rgba8();
        overlay_rgba(&mut canvas, &src, ox, oy);
    }

    let mut out = Cursor::new(Vec::new());
    canvas
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| format!("failed to encode png: {e}"))?;

    Ok(PxlsOverlay {
        png: out.into_inner(),
        ox: min_x,
        oy: min_y,
        width,
        height,
    })
}

fn overlay_rgba(canvas: &mut RgbaImage, src: &RgbaImage, ox: i32, oy: i32) {
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;
    let sw = src.width() as i32;
    let sh = src.height() as i32;

    for sy in 0..sh {
        let dy = oy + sy;
        if dy < 0 || dy >= ch {
            continue;
        }
        for sx in 0..sw {
            let dx = ox + sx;
            if dx < 0 || dx >= cw {
                continue;
            }
            let sp = src.get_pixel(sx as u32, sy as u32).0;
            let sa = sp[3] as u16;
            if sa == 0 {
                continue;
            }
            // Straight alpha compositing (source over).
            let dp = canvas.get_pixel(dx as u32, dy as u32).0;
            let da = dp[3] as u16;
            let out_a = sa + (da * (255 - sa) + 127) / 255;
            let blend = |sc: u8, dc: u8| -> u8 {
                if out_a == 0 {
                    return 0;
                }
                let v = (sc as u16 * sa * 255
                    + dc as u16 * da * (255 - sa)
                    + (out_a * 255) / 2)
                    / (out_a * 255);
                v.min(255) as u8
            };
            let out = image::Rgba([
                blend(sp[0], dp[0]),
                blend(sp[1], dp[1]),
                blend(sp[2], dp[2]),
                out_a.min(255) as u8,
            ]);
            canvas.put_pixel(dx as u32, dy as u32, out);
        }
    }
}

async fn load_source_bytes(src: &str, data_dir: &Path) -> Option<Vec<u8>> {
    let src = src.trim();
    if src.is_empty() {
        return None;
    }

    // Local uploaded image (/i/<filename>)
    if let Some(name) = src.strip_prefix("/i/") {
        let name = safe_filename(name)?;
        let path = data_dir.join("images").join(name);
        return tokio::fs::read(path).await.ok();
    }

    // Local absolute URL pointing at our /i/ path (already absolutized) - try to map back.
    if let Some(idx) = src.find("/i/") {
        let name = &src[idx + 3..];
        if let Some(name) = safe_filename(name) {
            let path = data_dir.join("images").join(name);
            if let Ok(bytes) = tokio::fs::read(path).await {
                return Some(bytes);
            }
        }
    }

    // Remote URL
    if src.starts_with("http://") || src.starts_with("https://") {
        let resp = reqwest::get(src).await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let bytes = resp.bytes().await.ok()?;
        if bytes.len() > 25 * 1024 * 1024 {
            return None;
        }
        return Some(bytes.to_vec());
    }

    None
}
