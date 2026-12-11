//! Pixel work that happens outside the model: snapback, thumbnails, resizing.

use crate::params::{self, RegionPlan};
use crate::Result;
use image::{imageops::FilterType, DynamicImage, GrayImage, ImageDecoder, ImageReader, Luma, Rgb, RgbImage};
use std::path::Path;

#[derive(Debug, Clone, Copy)]
pub struct SnapbackOptions {
    /// A pixel counts as changed when its blurred difference reaches this many levels (0-255).
    pub change_threshold: f32,
    /// Radius of the blur applied to the difference before thresholding.
    pub blur: u32,
    /// Width of the soft edge around changed regions.
    pub feather: u32,
}

impl Default for SnapbackOptions {
    /// ComfyUI's defaults for the Ideogram 4.6 edit workflow.
    fn default() -> Self {
        Self { change_threshold: 15.0, blur: 8, feather: 60 }
    }
}

/// Box blur with a running sum, edges clamped. O(n) regardless of radius.
fn box_blur(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    if radius == 0 {
        return src.to_vec();
    }
    let mut tmp = vec![0f32; src.len()];
    let mut out = vec![0f32; src.len()];
    let win = (2 * radius + 1) as f32;
    // horizontal
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let mut sum = row[0] * (radius as f32 + 1.0);
        for i in 1..=radius {
            sum += row[i.min(w - 1)];
        }
        for x in 0..w {
            tmp[y * w + x] = sum / win;
            let add = row[(x + radius + 1).min(w - 1)];
            let sub = row[x.saturating_sub(radius)];
            sum += add - sub;
        }
    }
    // vertical
    for x in 0..w {
        let mut sum = tmp[x] * (radius as f32 + 1.0);
        for i in 1..=radius {
            sum += tmp[i.min(h - 1) * w + x];
        }
        for y in 0..h {
            out[y * w + x] = sum / win;
            let add = tmp[(y + radius + 1).min(h - 1) * w + x];
            let sub = tmp[y.saturating_sub(radius) * w + x];
            sum += add - sub;
        }
    }
    out
}

/// Restores every pixel of `source` that an edit did not meaningfully change,
/// so repeated edits do not accumulate drift. Returns the blended image and the
/// share of pixels kept from the edit (0.0 to 1.0). Images must be the same size.
///
/// This follows the idea of Ideogram's snapback pass (blurred difference,
/// threshold, feather). It is not a port of their code: it thresholds the
/// largest per-channel change rather than mean RGB, so same-brightness recolors
/// are kept, and it has no shade-matching step.
pub fn snapback(source: &RgbImage, edited: &RgbImage, opts: SnapbackOptions) -> Option<(RgbImage, f32)> {
    if source.dimensions() != edited.dimensions() {
        return None;
    }
    let (w, h) = (source.width() as usize, source.height() as usize);
    let n = w * h;
    let (s, e) = (source.as_raw(), edited.as_raw());

    // Largest absolute blurred difference across the three channels.
    let mut change = vec![0f32; n];
    let mut diff = vec![0f32; n];
    for c in 0..3 {
        for i in 0..n {
            diff[i] = e[i * 3 + c] as f32 - s[i * 3 + c] as f32;
        }
        let blurred = box_blur(&diff, w, h, opts.blur as usize);
        for i in 0..n {
            change[i] = change[i].max(blurred[i].abs());
        }
    }

    // Binary mask, grown by the feather radius, then softened by the same
    // radius, so changed pixels stay fully edited and the fade sits outside them.
    let mut mask: Vec<f32> = change.iter().map(|&d| if d >= opts.change_threshold { 1.0 } else { 0.0 }).collect();
    let r = (opts.feather / 2) as usize;
    if r > 0 {
        let grown = box_blur(&mask, w, h, r);
        for i in 0..n {
            mask[i] = if grown[i] > 0.0005 { 1.0 } else { 0.0 };
        }
        mask = box_blur(&mask, w, h, r);
    }

    let mut out = vec![0u8; n * 3];
    let mut kept = 0f64;
    for i in 0..n {
        let m = mask[i];
        kept += m as f64;
        for c in 0..3 {
            let v = s[i * 3 + c] as f32 * (1.0 - m) + e[i * 3 + c] as f32 * m;
            out[i * 3 + c] = v.round().clamp(0.0, 255.0) as u8;
        }
    }
    RgbImage::from_raw(w as u32, h as u32, out).map(|img| (img, (kept / n as f64) as f32))
}

/// Opens an outside image the way people see it, as opaque RGB: the camera's
/// rotation (EXIF orientation) is applied and transparency is flattened onto
/// white, since the model takes neither.
pub fn open_for_import(path: &Path) -> Result<RgbImage> {
    let mut decoder = ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut img = DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    if !img.color().has_alpha() {
        return Ok(img.to_rgb8());
    }
    let rgba = img.to_rgba8();
    Ok(RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0.map(u32::from);
        Rgb([r, g, b].map(|c| ((c * a + 255 * (255 - a) + 127) / 255) as u8))
    }))
}

pub fn dimensions(path: &Path) -> Result<(u32, u32)> {
    Ok(image::image_dimensions(path)?)
}

/// Writes a JPEG thumbnail at most `height` px tall. The gallery shows
/// pictures in rows of one height, so a wide picture needs as many rows of
/// pixels as a square one. Its width is at most three times that.
pub fn write_thumbnail(src: &Path, dest: &Path, height: u32) -> Result<()> {
    let img = image::open(src)?;
    let thumb = if img.height() > height || img.width() > height * 3 {
        img.resize(height * 3, height, FilterType::Triangle)
    } else {
        img
    };
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    thumb.to_rgb8().save_with_format(dest, image::ImageFormat::Jpeg)?;
    Ok(())
}

/// A JPEG of `src` with its longer side at most `side` px: small enough to
/// send to an assistant, large enough for it to read the picture.
pub fn preview_jpeg(src: &Path, side: u32) -> Result<Vec<u8>> {
    let img = image::open(src)?;
    let img = if img.width().max(img.height()) > side { img.resize(side, side, FilterType::Triangle) } else { img };
    let mut jpeg = std::io::Cursor::new(Vec::new());
    img.to_rgb8().write_to(&mut jpeg, image::ImageFormat::Jpeg)?;
    Ok(jpeg.into_inner())
}

/// Writes a copy of `src` resized to exactly `w` x `h` as PNG.
pub fn write_resized(src: &Path, dest: &Path, w: u32, h: u32) -> Result<()> {
    let img = image::open(src)?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    img.resize_exact(w, h, FilterType::Lanczos3).to_rgb8().save_with_format(dest, image::ImageFormat::Png)?;
    Ok(())
}

/// The part of an image selected in the editor, at the image's size: 255
/// where selected. `png` is the editor's painting of it, of any size with the
/// image's shape; what is painted there (opaque and light) is selected. Also
/// returns the selection's bounding box (x, y, width, height), or None when
/// nothing is selected.
pub fn read_selection(png: &[u8], width: u32, height: u32) -> Result<Option<(GrayImage, (u32, u32, u32, u32))>> {
    let painted = image::load_from_memory(png)?.resize_exact(width, height, FilterType::Triangle).to_rgba8();
    let (mut x0, mut y0, mut x1, mut y1) = (width, height, 0, 0);
    let mask = GrayImage::from_fn(width, height, |x, y| {
        let [r, g, b, a] = painted.get_pixel(x, y).0.map(u32::from);
        let selected = (r * 299 + g * 587 + b * 114) * a > 127 * 1000 * 255;
        if selected {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        Luma([if selected { 255 } else { 0 }])
    });
    Ok((x1 >= x0 && y1 >= y0).then(|| (mask, (x0, y0, x1 - x0 + 1, y1 - y0 + 1))))
}

/// What the model is told about the rectangle `cut_region` draws, ahead of
/// the instruction itself, so that an instruction can say "the selected
/// area". (Naming the area this way did better than "edit only what is inside
/// the red rectangle" followed by "replace the text" or "remove this": the
/// model then replaced one of two lines, or took "this" for the rectangle.
/// Told after the instruction, as "this applies only to the area inside the
/// red rectangle", it more often left a nearly right line of text as it was.)
const MARK_LEAD: &str = "The selected area is the inside of the red rectangle. Edit only the selected area.";

/// The instruction for a region edit as the model gets it: after being told
/// what the selected area is, and with text to write between straight double
/// quotes. (macOS turns a typed or neighbouring quote into a curly one; given
/// one curly and one straight quote around the text, the model drew the
/// quotation marks into the picture.)
pub fn region_prompt(instruction: &str) -> String {
    format!("{MARK_LEAD} {}", instruction.replace(['\u{201C}', '\u{201D}'], "\""))
}

/// The instruction for drawing an image again in another shape, `aspect`
/// being the new one, as in 9:16. The image is the model's first reference.
/// (Without the sentence about filling the frame, a 4:3 advert made 9:16 kept
/// its wide layout in a band across the middle, with dark fades above and
/// below. The other way to a new shape, padding the picture to it and asking
/// the model to fill the padding, does not work: grey or blurred, the padding
/// came back as it was.)
pub fn reshape_prompt(aspect: (u32, u32)) -> String {
    let shape = match aspect.0.cmp(&aspect.1) {
        std::cmp::Ordering::Less => "tall",
        std::cmp::Ordering::Greater => "wide",
        std::cmp::Ordering::Equal => "square",
    };
    let named = if shape == "square" { shape.to_string() } else { format!("{shape} {}:{}", aspect.0, aspect.1) };
    format!(
        "Image 1 remade as a {named} picture. Keep the same scene, the same objects, the same style and the exact wording of every text. \
         Compose it for the {shape} shape: fill the whole frame from edge to edge with the scene, with no bars, borders or dark fades, \
         and place and size the text so that it reads well in this shape."
    )
}

/// Cuts the patch a region edit works on out of `source` and writes it to
/// `dest` at its working size, with a red rectangle around the selection: the
/// model takes no mask, and a mark it can see is how it knows which line of
/// text or which object is meant. Returns the plan and the selection, for
/// `paste_region` to put the edited patch back with.
pub fn cut_region(source: &Path, selection: &[u8], max_pixels: u64, dest: &Path) -> Result<Option<(RegionPlan, GrayImage)>> {
    let image = image::open(source)?.to_rgb8();
    let Some((mask, bbox)) = read_selection(selection, image.width(), image.height())? else {
        return Ok(None);
    };
    let plan = params::plan_region(image.dimensions(), bbox, max_pixels);
    let (x, y, w, h) = plan.crop;
    let patch = image::imageops::crop_imm(&image, x, y, w, h).to_image();
    let mut patch = image::imageops::resize(&patch, plan.working.0, plan.working.1, FilterType::Lanczos3);
    mark(&mut patch, &plan, bbox);
    patch.save_with_format(dest, image::ImageFormat::Png)?;
    Ok(Some((plan, mask)))
}

/// Draws a red rectangle around the selection's bounding box on the patch.
/// It stays three image pixels clear of the box, so nothing of it can come
/// back into the image: `paste_region` takes selected pixels only.
fn mark(patch: &mut RgbImage, plan: &RegionPlan, bbox: (u32, u32, u32, u32)) {
    let (zx, zy) = (patch.width() as f64 / plan.crop.2 as f64, patch.height() as f64 / plan.crop.3 as f64);
    let line = (patch.width().min(patch.height()) / 160).max(4) as i64;
    let (gx, gy) = ((3.0 * zx).ceil() as i64, (3.0 * zy).ceil() as i64);
    // The box on the patch, then the rectangle's inner and outer edges.
    let x0 = ((bbox.0 - plan.crop.0) as f64 * zx).floor() as i64 - gx;
    let y0 = ((bbox.1 - plan.crop.1) as f64 * zy).floor() as i64 - gy;
    let x1 = ((bbox.0 + bbox.2 - plan.crop.0) as f64 * zx).ceil() as i64 + gx;
    let y1 = ((bbox.1 + bbox.3 - plan.crop.1) as f64 * zy).ceil() as i64 + gy;
    for y in (y0 - line).max(0)..(y1 + line).min(patch.height() as i64) {
        for x in (x0 - line).max(0)..(x1 + line).min(patch.width() as i64) {
            if x < x0 || x >= x1 || y < y0 || y >= y1 {
                patch.put_pixel(x as u32, y as u32, Rgb([255, 0, 0]));
            }
        }
    }
}

/// How far an edit moved the colours of what it was not asked to change: the
/// median difference, per channel, between the edited patch and the original
/// around the selection (clear of the rectangle drawn there). The model
/// shifts a whole picture's tone by a level or two when it edits, which would
/// show as a faint box where the patch goes back. Zero when the surroundings
/// changed by more than a drift, or when there are too few of them to tell.
fn colour_drift(base: &RgbImage, patch: &RgbImage, crop: (u32, u32, u32, u32), inside: &[f32]) -> [f32; 3] {
    const CLEAR: usize = 12;
    const MOST: i32 = 12;
    let (cx, cy, cw, ch) = crop;
    let (w, h) = (cw as usize, ch as usize);
    let selected = |i: &usize| inside[*i] > 0.0;
    let (Some(x0), Some(x1)) = ((0..w * h).filter(selected).map(|i| i % w).min(), (0..w * h).filter(selected).map(|i| i % w).max()) else {
        return [0.0; 3];
    };
    let (y0, y1) = ((0..w * h).find(selected).unwrap() / w, (0..w * h).rfind(selected).unwrap() / w);
    let mut counts = [[0u32; 511]; 3];
    let mut total = 0u32;
    for y in 0..h {
        for x in 0..w {
            if x + CLEAR >= x0 && x <= x1 + CLEAR && y + CLEAR >= y0 && y <= y1 + CLEAR {
                continue;
            }
            let (old, new) = (base.get_pixel(cx + x as u32, cy + y as u32).0, patch.get_pixel(x as u32, y as u32).0);
            for c in 0..3 {
                counts[c][(new[c] as i32 - old[c] as i32 + 255) as usize] += 1;
            }
            total += 1;
        }
    }
    if total < 1_000 {
        return [0.0; 3];
    }
    let median = |counts: &[u32; 511]| {
        let mut seen = 0;
        counts.iter().position(|&n| { seen += n; seen * 2 >= total }).unwrap() as i32 - 255
    };
    let drift = [median(&counts[0]), median(&counts[1]), median(&counts[2])];
    if drift.iter().any(|d| d.abs() > MOST) { [0.0; 3] } else { drift.map(|d| d as f32) }
}

/// Puts an edited patch back into the image it was cut from, through the
/// selection. Outside the selection not one pixel changes. Inside, the edit
/// fades in over a few pixels from the edge, its colours are moved back by
/// whatever the edit shifted them overall, and only what it really changed
/// is taken: the model redraws everything it is given with a little noise,
/// and on a flat background that noise would show as a faint box.
pub fn paste_region(base: &RgbImage, edited_patch: &RgbImage, plan: &RegionPlan, mask: &GrayImage) -> RgbImage {
    let (cx, cy, cw, ch) = plan.crop;
    let patch = image::imageops::resize(edited_patch, cw, ch, FilterType::Lanczos3);
    let (w, h) = (cw as usize, ch as usize);
    let inside: Vec<f32> = (0..w * h)
        .map(|i| if mask.get_pixel(cx + (i % w) as u32, cy + (i / w) as u32).0[0] > 127 { 1.0 } else { 0.0 })
        .collect();
    let drift = colour_drift(base, &patch, plan.crop, &inside);
    // What the edit changed: where the patch differs from the image by more
    // than noise (averaged over 5 x 5 pixels), and six pixels around that.
    // Only the selection is looked at: outside it is the mark, which the
    // model sometimes leaves in.
    let differs: Vec<f32> = (0..w * h)
        .map(|i| {
            if inside[i] == 0.0 {
                return 0.0;
            }
            let (x, y) = ((i % w) as u32, (i / w) as u32);
            let (old, new) = (base.get_pixel(cx + x, cy + y).0, patch.get_pixel(x, y).0);
            (0..3).map(|c| (new[c] as f32 - drift[c] - old[c] as f32).abs()).fold(0.0, f32::max)
        })
        .collect();
    let changed: Vec<f32> = box_blur(&differs, w, h, 2).iter().map(|&d| if d > 5.0 { 1.0 } else { 0.0 }).collect();
    let around: Vec<f32> = box_blur(&changed, w, h, 6).iter().map(|&n| if n > 0.003 { 1.0 } else { 0.0 }).collect();
    let taken = box_blur(&around, w, h, 3);
    // The blurred selection is one half on a straight edge and one well inside.
    let feather = (cw.min(ch) / 64).clamp(1, 8) as usize;
    let soft = box_blur(&inside, w, h, feather);
    let mut out = base.clone();
    for i in 0..w * h {
        let alpha = inside[i] * ((soft[i] - 0.5) * 2.0).clamp(0.0, 1.0) * taken[i];
        if alpha > 0.0 {
            let (x, y) = ((i % w) as u32, (i / w) as u32);
            let (old, new) = (base.get_pixel(cx + x, cy + y).0, patch.get_pixel(x, y).0);
            let mixed = [0, 1, 2].map(|c| (old[c] as f32 * (1.0 - alpha) + (new[c] as f32 - drift[c]) * alpha).round().clamp(0.0, 255.0) as u8);
            out.put_pixel(cx + x, cy + y, Rgb(mixed));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reshape_instruction_names_the_new_shape() {
        assert!(reshape_prompt((9, 16)).starts_with("Image 1 remade as a tall 9:16 picture."));
        assert!(reshape_prompt((16, 9)).starts_with("Image 1 remade as a wide 16:9 picture."));
        assert!(reshape_prompt((1, 1)).starts_with("Image 1 remade as a square picture."));
        assert!(reshape_prompt((1, 1)).contains("Compose it for the square shape: fill the whole frame"));
    }

    #[test]
    fn a_region_instruction_names_the_selected_area_and_quotes_text_plainly() {
        assert_eq!(
            region_prompt("Write \u{201C}Not for human use.\" there."),
            "The selected area is the inside of the red rectangle. Edit only the selected area. Write \"Not for human use.\" there."
        );
    }

    #[test]
    fn a_region_edit_changes_only_the_selection() {
        // The editor's painting: half the image's size, a box in its middle.
        let mut painting = image::RgbaImage::new(200, 150);
        for y in 60..90 {
            for x in 80..120 {
                painting.put_pixel(x, y, image::Rgba([200, 255, 77, 255]));
            }
        }
        let mut png = std::io::Cursor::new(Vec::new());
        painting.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let (mask, bbox) = read_selection(png.get_ref(), 400, 300).unwrap().unwrap();
        // Scaled up to the image, less the half-painted pixel on each edge.
        assert_eq!(bbox, (161, 121, 78, 58));
        assert!(read_selection(&{
            let mut empty = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(20, 15).write_to(&mut empty, image::ImageFormat::Png).unwrap();
            empty.into_inner()
        }, 400, 300).unwrap().is_none());

        let base = noisy(400, 300, [120, 120, 120], 6);
        let plan = params::plan_region(base.dimensions(), bbox, u64::MAX);
        // The "edit" repaints the whole patch; only the selection may take it.
        let edited = RgbImage::from_pixel(plan.working.0, plan.working.1, Rgb([20, 60, 220]));
        let out = paste_region(&base, &edited, &plan, &mask);
        for (x, y, pixel) in out.enumerate_pixels() {
            let selected = (161..239).contains(&x) && (121..179).contains(&y);
            if !selected {
                assert_eq!(pixel, base.get_pixel(x, y), "changed outside the selection at {x},{y}");
            }
        }
        assert_eq!(out.get_pixel(200, 150), &Rgb([20, 60, 220]));
        assert_ne!(out.get_pixel(163, 150), base.get_pixel(163, 150));

        // An edit that also moved every colour a little: the shift is taken
        // back out of what is pasted.
        let (px, py, pw, ph) = plan.crop;
        let original = image::imageops::crop_imm(&base, px, py, pw, ph).to_image();
        let mut drifted = image::imageops::resize(&original, plan.working.0, plan.working.1, FilterType::Lanczos3);
        let (zx, zy) = (plan.working.0 as f32 / pw as f32, plan.working.1 as f32 / ph as f32);
        for (x, y, pixel) in drifted.enumerate_pixels_mut() {
            let (ix, iy) = (px + (x as f32 / zx) as u32, py + (y as f32 / zy) as u32);
            let selected = (161..239).contains(&ix) && (121..179).contains(&iy);
            *pixel = if selected { Rgb([206, 96, 42]) } else { Rgb([pixel.0[0] + 6, pixel.0[1] - 4, pixel.0[2] + 3]) };
        }
        let out = paste_region(&base, &drifted, &plan, &mask);
        assert_eq!(out.get_pixel(200, 150), &Rgb([200, 100, 39]));

        // An edit that redrew the whole patch with a little noise and changed
        // one small thing: the thing is taken, the noise is not.
        let mut noisy_edit = image::imageops::resize(&original, plan.working.0, plan.working.1, FilterType::Lanczos3);
        for (x, y, pixel) in noisy_edit.enumerate_pixels_mut() {
            let (ix, iy) = (px + (x as f32 / zx) as u32, py + (y as f32 / zy) as u32);
            *pixel = if (195..205).contains(&ix) && (145..155).contains(&iy) {
                Rgb([250, 240, 30])
            } else {
                Rgb(pixel.0.map(|v| if (x + y) % 2 == 0 { v + 2 } else { v - 2 }))
            };
        }
        let out = paste_region(&base, &noisy_edit, &plan, &mask);
        assert_eq!(out.get_pixel(200, 150), &Rgb([250, 240, 30]));
        for (x, y) in [(165, 125), (235, 175), (170, 150), (200, 124)] {
            assert_eq!(out.get_pixel(x, y), base.get_pixel(x, y), "noise was pasted at {x},{y}");
        }

        // The patch the model sees has a red rectangle around the selection.
        // Pasted back unedited, none of it reaches the image.
        let dir = std::env::temp_dir().join(format!("local-studio-mark-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (source, cut) = (dir.join("source.png"), dir.join("cut.png"));
        base.save(&source).unwrap();
        let (plan, mask) = cut_region(&source, png.get_ref(), u64::MAX, &cut).unwrap().unwrap();
        let marked = image::open(&cut).unwrap().to_rgb8();
        assert_eq!(marked.dimensions(), plan.working);
        let red = marked.pixels().filter(|p| p.0 == [255, 0, 0]).count();
        assert!(red > 1_000, "{red} red pixels");
        let back = paste_region(&base, &marked, &plan, &mask);
        assert!(back == base, "the mark leaked into the image");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn noisy(w: u32, h: u32, base: [u8; 3], jitter: u8) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            let j = ((x * 31 + y * 17) % (jitter as u32 * 2 + 1)) as i16 - jitter as i16;
            Rgb([
                (base[0] as i16 + j).clamp(0, 255) as u8,
                (base[1] as i16 - j).clamp(0, 255) as u8,
                (base[2] as i16 + j).clamp(0, 255) as u8,
            ])
        })
    }

    #[test]
    fn restores_untouched_pixels_and_keeps_the_edit() {
        let source = noisy(400, 300, [120, 120, 120], 0);
        // "Edit": small drift everywhere plus a real change in one square.
        let mut edited = noisy(400, 300, [121, 119, 121], 3);
        for y in 100..180 {
            for x in 150..250 {
                edited.put_pixel(x, y, Rgb([20, 60, 220]));
            }
        }
        let (out, kept) = snapback(&source, &edited, SnapbackOptions::default()).unwrap();
        // Far from the edit: byte-identical to the source, drift removed.
        assert_eq!(out.get_pixel(5, 5), source.get_pixel(5, 5));
        assert_eq!(out.get_pixel(390, 290), source.get_pixel(390, 290));
        // Inside the edit: the new pixels survive untouched.
        assert_eq!(out.get_pixel(200, 140), &Rgb([20, 60, 220]));
        assert_eq!(out.get_pixel(152, 102), &Rgb([20, 60, 220]));
        assert!(kept > 0.05 && kept < 0.5, "kept {kept}");
    }

    #[test]
    fn keeps_a_recolor_with_equal_brightness() {
        let source = RgbImage::from_pixel(200, 200, Rgb([200, 40, 40]));
        let mut edited = source.clone();
        for y in 60..140 {
            for x in 60..140 {
                edited.put_pixel(x, y, Rgb([40, 40, 200])); // same mean RGB
            }
        }
        let (out, _) = snapback(&source, &edited, SnapbackOptions::default()).unwrap();
        assert_eq!(out.get_pixel(100, 100), &Rgb([40, 40, 200]));
    }

    #[test]
    fn refuses_mismatched_sizes() {
        let a = RgbImage::new(64, 64);
        let b = RgbImage::new(64, 96);
        assert!(snapback(&a, &b, SnapbackOptions::default()).is_none());
    }

    #[test]
    fn import_flattens_transparency_onto_white() {
        let dir = std::env::temp_dir().join(format!("studio-imageops-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("alpha.png");
        let mut img = image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 0])); // "transparent black"
        img.put_pixel(1, 1, image::Rgba([200, 0, 0, 255]));
        img.save(&path).unwrap();
        let out = open_for_import(&path).unwrap();
        assert_eq!(out.get_pixel(0, 0), &Rgb([255, 255, 255]));
        assert_eq!(out.get_pixel(1, 1), &Rgb([200, 0, 0]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_applies_the_camera_rotation() {
        let dir = std::env::temp_dir().join(format!("studio-imageops-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rotated.jpg");
        // A 32 x 16 photo, red on its left half, stored with EXIF orientation 6
        // ("rotate 90 degrees clockwise to view").
        let photo = RgbImage::from_fn(32, 16, |x, _| if x < 16 { Rgb([220, 30, 30]) } else { Rgb([30, 30, 220]) });
        let mut jpeg = Vec::new();
        photo.write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg).unwrap();
        let mut exif = vec![0xFF, 0xE1, 0, 34];
        exif.extend(b"Exif\0\0MM\0\x2A\0\0\0\x08"); // big-endian TIFF, first directory at 8
        exif.extend([0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]); // one entry: orientation = 6
        jpeg.splice(2..2, exif); // right after the start-of-image marker
        std::fs::write(&path, jpeg).unwrap();

        let out = open_for_import(&path).unwrap();
        assert_eq!(out.dimensions(), (16, 32));
        // The left (red) half ends up on top.
        assert!(out.get_pixel(8, 4).0[0] > 150, "{:?}", out.get_pixel(8, 4));
        assert!(out.get_pixel(8, 28).0[2] > 150, "{:?}", out.get_pixel(8, 28));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn identical_images_come_back_identical() {
        let a = noisy(128, 128, [90, 140, 60], 5);
        let (out, kept) = snapback(&a, &a.clone(), SnapbackOptions::default()).unwrap();
        assert_eq!(out, a);
        assert_eq!(kept, 0.0);
    }
}
