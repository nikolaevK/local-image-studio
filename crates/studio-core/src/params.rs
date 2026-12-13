//! Hard limits of Ideogram 4.6 Dev, enforced before a job reaches the engine.
//! Source: github.com/ideogram-oss/ideogram4.6 and the stable-diffusion.cpp guide.

pub const SIDE_MIN: u32 = 256;
pub const SIDE_MAX: u32 = 8192;
pub const SIDE_STEP: u32 = 16;
pub const MAX_AREA: u64 = 4096 * 4096;
pub const MAX_ASPECT: f64 = 6.0;
/// Reference images are snapped to this grid; one token per 32 x 32 px.
pub const REF_STEP: u32 = 32;
pub const REF_TOKEN_BUDGET: u64 = 20_480;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ParamError {
    #[error("each side must be a multiple of {SIDE_STEP} px (got {0} x {1})")]
    NotOnGrid(u32, u32),
    #[error("each side must be between {SIDE_MIN} and {SIDE_MAX} px (got {0} x {1})")]
    SideOutOfRange(u32, u32),
    #[error("total size is capped at 4096 x 4096 px of area (got {0} x {1})")]
    TooLarge(u32, u32),
    #[error("aspect ratio is capped at 6:1 (got {0} x {1})")]
    TooElongated(u32, u32),
    #[error("prompt is empty")]
    EmptyPrompt,
    #[error("an image to edit or use as a reference must be at least {SIDE_MIN} px on each side and no more elongated than 6:1 (got {0} x {1})")]
    BadReference(u32, u32),
}

pub fn validate_size(w: u32, h: u32) -> Result<(), ParamError> {
    if w % SIDE_STEP != 0 || h % SIDE_STEP != 0 {
        return Err(ParamError::NotOnGrid(w, h));
    }
    if w < SIDE_MIN || h < SIDE_MIN || w > SIDE_MAX || h > SIDE_MAX {
        return Err(ParamError::SideOutOfRange(w, h));
    }
    if (w as u64) * (h as u64) > MAX_AREA {
        return Err(ParamError::TooLarge(w, h));
    }
    let (long, short) = if w > h { (w, h) } else { (h, w) };
    if long as f64 / short as f64 > MAX_ASPECT {
        return Err(ParamError::TooElongated(w, h));
    }
    Ok(())
}

fn round_to(v: f64, step: u32) -> u32 {
    ((v / step as f64).round() as u32).max(1) * step
}

/// Size for an aspect ratio at a resolution tier. `base` is the side of the
/// square with the same area: 1024 (1K), 2048 (2K) or 4096 (4K).
pub fn size_for(aspect_w: u32, aspect_h: u32, base: u32) -> (u32, u32) {
    let area = (base as f64) * (base as f64);
    let ratio = (aspect_w as f64 / aspect_h as f64).clamp(1.0 / MAX_ASPECT, MAX_ASPECT);
    let mut w = round_to((area * ratio).sqrt(), SIDE_STEP).clamp(SIDE_MIN, SIDE_MAX);
    let mut h = round_to((area / ratio).sqrt(), SIDE_STEP).clamp(SIDE_MIN, SIDE_MAX);
    // Rounding can push a size just past the area cap or the 6:1 ratio cap;
    // shave the long side until both hold.
    let over = |w: u32, h: u32| {
        let (long, short) = if w > h { (w, h) } else { (h, w) };
        (w as u64) * (h as u64) > MAX_AREA || long as f64 / short as f64 > MAX_ASPECT
    };
    while over(w, h) {
        if w >= h {
            w -= SIDE_STEP;
        } else {
            h -= SIDE_STEP;
        }
    }
    (w, h)
}

/// Whether two sizes have the same shape. Sizes are rounded to a 16 px grid,
/// so one aspect ratio comes out up to 3% apart between tiers; the nearest
/// two ratios on offer, 3:4 and 4:5, are more than 5% apart.
pub fn same_shape(a: (u32, u32), b: (u32, u32)) -> bool {
    let ratio = |(w, h): (u32, u32)| w as f64 / h as f64;
    (ratio(a) / ratio(b) - 1.0).abs() < 0.035
}

fn snap_ref(v: u32) -> u32 {
    (v / REF_STEP).max(1) * REF_STEP
}

/// The size the engine encodes a reference image at: scaled down to at most
/// 4096 x 4096 px of area, then snapped down to the 32 px grid. Mirrors
/// `snap_reference_size` in mflux's Ideogram 4.6 pipeline.
pub fn snap_reference(w: u32, h: u32) -> (u32, u32) {
    let scale = (MAX_AREA as f64 / (w as f64 * h as f64)).sqrt().min(1.0);
    (snap_ref((w as f64 * scale) as u32), snap_ref((h as f64 * scale) as u32))
}

/// The model's limits on a reference image, checked on the size it is encoded at.
pub fn validate_reference(w: u32, h: u32) -> Result<(), ParamError> {
    let (sw, sh) = snap_reference(w.max(1), h.max(1));
    let (long, short) = if sw > sh { (sw, sh) } else { (sh, sw) };
    if short < SIDE_MIN || long > SIDE_MAX || long as f64 / short as f64 > MAX_ASPECT {
        return Err(ParamError::BadReference(w, h));
    }
    Ok(())
}

/// Tokens one reference image costs: one per 32 x 32 px of its encoded size.
pub fn reference_tokens(w: u32, h: u32) -> u64 {
    let (sw, sh) = snap_reference(w.max(1), h.max(1));
    (sw / REF_STEP) as u64 * (sh / REF_STEP) as u64
}

pub fn total_reference_tokens(sizes: &[(u32, u32)]) -> u64 {
    sizes.iter().map(|&(w, h)| reference_tokens(w, h)).sum()
}

pub fn within_token_budget(sizes: &[(u32, u32)]) -> bool {
    total_reference_tokens(sizes) <= REF_TOKEN_BUDGET
}

/// Sizes to scale a set of references to so that `fits` holds: the largest
/// uniform scale that does, on the 32 px grid. No image is taken under the
/// model's 256 px minimum side. Returns the sizes the engine would encode
/// them at when the set already fits.
pub fn fit_references(sizes: &[(u32, u32)], fits: impl Fn(&[(u32, u32)]) -> bool) -> Vec<(u32, u32)> {
    let encoded: Vec<(u32, u32)> = sizes.iter().map(|&(w, h)| snap_reference(w, h)).collect();
    if fits(&encoded) {
        return encoded;
    }
    let scaled = |scale: f64| -> Vec<(u32, u32)> {
        let one = |&(w, h): &(u32, u32)| {
            let scale = scale.max(SIDE_MIN as f64 / w.min(h) as f64).min(1.0);
            (snap_ref((w as f64 * scale + 1e-6) as u32), snap_ref((h as f64 * scale + 1e-6) as u32))
        };
        encoded.iter().map(one).collect()
    };
    let (mut fitting, mut too_big) = (0.0, 1.0);
    for _ in 0..24 {
        let middle = (fitting + too_big) / 2.0;
        if fits(&scaled(middle)) {
            fitting = middle;
        } else {
            too_big = middle;
        }
    }
    scaled(fitting)
}

/// The size a reference image is read at for a picture of `output_area`
/// pixels: its own, or scaled down to that area (at least a megapixel). A
/// picture has no room for more detail than its own pixels, and every
/// reference pixel costs time: with two 4 MP references a 1 MP image took
/// 270 s on an M5 Max, and 79 s with both read at 1 MP, with no visible loss.
/// A reference up to a quarter larger is left alone: resampling it would
/// save next to nothing.
pub fn cap_reference((w, h): (u32, u32), output_area: u64) -> (u32, u32) {
    let cap = output_area.max(1024 * 1024) as f64;
    let area = w as f64 * h as f64;
    if area <= cap * 1.25 {
        return (w, h);
    }
    let scale = (cap / area).sqrt();
    (snap_ref((w as f64 * scale) as u32), snap_ref((h as f64 * scale) as u32))
}

/// Share of the Mac's memory one image may be estimated to need. The rest is
/// left for macOS and whatever else is open.
pub const MEMORY_SHARE: f64 = 0.7;

/// Estimated peak memory of one image, in GiB, from a build's peak at
/// 1024 x 1024. `references` are the sizes they are encoded at. In low memory
/// mode the text encoder is loaded only while the prompt is encoded.
///
/// Three stages each have their own peak above the loaded model, and the
/// largest one counts: encoding a reference grows with its pixels, sampling
/// with the square of the token sequence (MLX keeps the whole attention score
/// matrix), decoding with the output's pixels. The constants are measurements
/// of the 8-bit build on an M5 Max with mflux 0.24, in GiB above the 17.5 GiB
/// of the loaded model:
///   sampling   1.5 at 1024 x 1024,  4.7 at 1536 x 1536,  11.8 at 2048 x 2048
///   decoding   2.6,  5.7,  10.2 (in the worker's strip mode)
///   encoding   8.3 for a 1024 x 1024 reference,  18.7 for 1536 x 1536
/// The text encoder is 8.0 of those 17.5 GiB, and about the same share of
/// every build, since each build stores both networks at the same precision.
pub fn estimated_peak_gib(peak_1k_gib: f64, low_memory: bool, output: (u32, u32), references: &[(u32, u32)]) -> f64 {
    let megapixels = |(w, h): (u32, u32)| w as f64 * h as f64 / (1024.0 * 1024.0);
    // 4096 tokens is one 1024 x 1024 image: one token per 16 px patch of the
    // output, one per 32 px patch of each reference.
    let sequence = megapixels(output) + total_reference_tokens(references) as f64 / 4096.0;
    let sampling = 1.07 * sequence + 0.47 * sequence * sequence;
    let decoding = 2.55 * megapixels(output);
    let encoding = references.iter().map(|&r| 8.3 * megapixels(r)).fold(0.0, f64::max);
    let stages = sampling.max(decoding).max(encoding);
    let loaded = peak_1k_gib - 1.54;
    if low_memory {
        loaded.max(loaded * 0.54 + stages)
    } else {
        loaded + stages
    }
}

/// Estimated peak memory of one image with Qwen-Image-2.1, in GiB, from the
/// build's peak at 1024 x 1024 and the number of reference images. Their sizes
/// do not count: the engine reads every reference at about a megapixel.
///
/// Measurements of the Turbo checkpoint, quantized to 8 bits as the worker
/// loads it, on an M5 Max with mflux 0.24 (MLX's peak, in GiB; the loaded
/// model is 16.55 of it once it has read a picture, 15.57 before):
///   new image      23.4 at 1024 x 1024,  23.8 at 1344 x 768,  24.7 at 1536 x 1536 and
///                  25.6 at 2048 x 2048 (the last two measured 23.7 and 24.6 before
///                  the model had read a picture, and are given here 1.0 higher)
///   references     23.4 with one or two,  24.7 with three,  29.6 with five,
///                  32.2 with six (all at 1024 x 1024)
///   both           25.6 for 2048 x 2048 with one,  33.7 with six
/// Above the loaded model that is a floor of about 6.6 that the picture's size
/// adds 0.75 a megapixel to, and from the third reference on 2.6 a reference
/// instead of the floor (the keys and values the model keeps for each one).
/// Nothing above 2048 x 2048 was measured: `ModelBuild::max_area` ends there.
pub fn qwen21_peak_gib(peak_1k_gib: f64, output: (u32, u32), references: usize) -> f64 {
    let megapixels = output.0 as f64 * output.1 as f64 / (1024.0 * 1024.0);
    let loaded = peak_1k_gib - 7.35;
    loaded + 6.6_f64.max(2.6 * references as f64) + 0.75 * megapixels
}

/// The largest area, in pixels, whose estimated peak stays within `limit_gib`:
/// of a new image, or with `editing` of an image edited at its own size.
/// `peak_gib` estimates one image from its size and its references' sizes.
pub fn max_pixels(limit_gib: f64, editing: bool, peak_gib: impl Fn((u32, u32), &[(u32, u32)]) -> f64) -> u64 {
    let fits = |side: u32| {
        let references: &[(u32, u32)] = if editing { &[(side, side)] } else { &[] };
        peak_gib((side, side), references) <= limit_gib
    };
    let largest = (SIDE_MIN..=4096).step_by(REF_STEP as usize).take_while(|&side| fits(side)).last();
    largest.map_or(0, |side| side as u64 * side as u64)
}

/// How one selected part of an image is edited: the model works on a patch
/// around the selection, and the result is put back through the selection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionPlan {
    /// The patch in the image: x, y, width, height.
    pub crop: (u32, u32, u32, u32),
    /// The size the patch is edited at.
    pub working: (u32, u32),
}

/// Area a small patch is enlarged towards before the model edits it.
const REGION_TARGET_AREA: f64 = 1024.0 * 1024.0;
/// Past this the enlarged patch is too soft to tell the model anything.
const REGION_MAX_ZOOM: f64 = 4.0;

/// Plans the edit of the part of an `image` (width, height) inside `bbox`
/// (x, y, width, height).
///
/// The patch is the selection plus half its shorter side on every side, so
/// the model sees what surrounds it; it is never more elongated than 3:1, and
/// never so small that 4x would leave it short of a megapixel. A small patch
/// is enlarged up to 4x towards one megapixel: the model draws text and fine
/// detail badly below a certain size in pixels, and this is what lets it fix a
/// line of small print. A large patch is edited at its own size, or the
/// largest one this Mac's memory allows (`max_pixels`).
pub fn plan_region(image: (u32, u32), bbox: (u32, u32, u32, u32), max_pixels: u64) -> RegionPlan {
    let (iw, ih) = image;
    let (bx, by, bw, bh) = bbox;
    let pad = (bw.min(bh) / 2).max(REF_STEP);
    let (mut w, mut h) = (bw + 2 * pad, bh + 2 * pad);
    w = w.max(h.div_ceil(3));
    h = h.max(w.div_ceil(3));
    let grow = (REGION_TARGET_AREA / (REGION_MAX_ZOOM * REGION_MAX_ZOOM) / (w as f64 * h as f64)).sqrt().max(1.0);
    let w = ((w as f64 * grow).ceil() as u32).min(iw);
    let h = ((h as f64 * grow).ceil() as u32).min(ih);
    // Centred on the selection, then moved back inside the image.
    let x = (bx + bw / 2).saturating_sub(w / 2).min(iw - w);
    let y = (by + bh / 2).saturating_sub(h / 2).min(ih - h);

    let area = w as f64 * h as f64;
    let zoom = (REGION_TARGET_AREA / area).sqrt().clamp(1.0, REGION_MAX_ZOOM).min((max_pixels as f64 / area).sqrt());
    let side = |v: u32| round_to(v as f64 * zoom, REF_STEP).clamp(SIDE_MIN, SIDE_MAX);
    RegionPlan { crop: (x, y, w, h), working: (side(w), side(h)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selected_part_is_edited_as_an_enlarged_patch() {
        let no_limit = u64::MAX;
        // One line of small print on a 1184 x 880 image: enlarged 4x, with its surroundings.
        let plan = plan_region((1184, 880), (520, 698, 140, 18), no_limit);
        assert_eq!(plan.crop, (388, 626, 404, 163));
        assert_eq!(plan.working, (1600, 640));
        // A long line across the image: a 3:1 strip, enlarged about 2x.
        let plan = plan_region((1184, 880), (205, 822, 780, 36), no_limit);
        assert_eq!(plan.crop, (173, 598, 844, 282));
        assert_eq!(plan.working, (1760, 576));
        // A selection at the corner: the patch stays inside the image and still holds it.
        let plan = plan_region((1184, 880), (1100, 800, 84, 80), no_limit);
        let (x, y, w, h) = plan.crop;
        assert!(x + w == 1184 && y + h == 880 && x <= 1100 && y <= 800);
        // Most of a 2K image: the patch is the whole image, at its own size.
        let plan = plan_region((2048, 2048), (100, 100, 1800, 1800), no_limit);
        assert_eq!((plan.crop, plan.working), ((0, 0, 2048, 2048), (2048, 2048)));
        // The same on a Mac that can only edit 1536 x 1536: scaled down to that.
        assert_eq!(plan_region((2048, 2048), (100, 100, 1800, 1800), 1536 * 1536).working, (1536, 1536));
        // Whatever is selected, the model gets a size it accepts.
        for bbox in [(0, 0, 1, 1), (0, 0, 1184, 4), (590, 0, 4, 880), (0, 0, 1184, 880), (1183, 879, 1, 1)] {
            let plan = plan_region((1184, 880), bbox, no_limit);
            let (x, y, w, h) = plan.crop;
            assert!(x <= bbox.0 && y <= bbox.1 && x + w >= bbox.0 + bbox.2 && y + h >= bbox.1 + bbox.3, "{bbox:?}");
            assert!(validate_size(plan.working.0, plan.working.1).is_ok(), "{bbox:?} -> {plan:?}");
            assert!(validate_reference(plan.working.0, plan.working.1).is_ok(), "{bbox:?} -> {plan:?}");
        }
    }

    #[test]
    fn accepts_documented_limits() {
        assert!(validate_size(1024, 1024).is_ok());
        assert!(validate_size(4096, 4096).is_ok());
        assert!(validate_size(256, 1536).is_ok()); // exactly 6:1
        assert!(validate_size(8192, 2048).is_ok()); // 4:1, area == cap
    }

    #[test]
    fn rejects_out_of_spec_sizes() {
        assert_eq!(validate_size(1000, 1024), Err(ParamError::NotOnGrid(1000, 1024)));
        assert_eq!(validate_size(240, 1024), Err(ParamError::SideOutOfRange(240, 1024)));
        assert_eq!(validate_size(4112, 4096), Err(ParamError::TooLarge(4112, 4096)));
        assert_eq!(validate_size(256, 1552), Err(ParamError::TooElongated(256, 1552)));
    }

    #[test]
    fn a_shape_is_the_same_at_every_tier_and_differs_from_the_others() {
        let aspects = [(1, 1), (4, 5), (3, 4), (2, 3), (9, 16), (4, 3), (3, 2), (16, 9), (21, 9)];
        let tiers = [1024, 2048, 4096];
        for (i, a) in aspects.iter().enumerate() {
            for (j, b) in aspects.iter().enumerate() {
                for ta in tiers {
                    for tb in tiers {
                        let same = same_shape(size_for(a.0, a.1, ta), size_for(b.0, b.1, tb));
                        assert_eq!(same, i == j, "{a:?} at {ta} and {b:?} at {tb}");
                    }
                }
            }
        }
    }

    #[test]
    fn tier_sizes_are_always_valid() {
        for &(aw, ah) in &[(1, 1), (16, 9), (9, 16), (4, 5), (3, 2), (2, 3), (21, 9), (6, 1), (1, 6)] {
            for &base in &[1024u32, 2048, 4096] {
                let (w, h) = size_for(aw, ah, base);
                assert!(validate_size(w, h).is_ok(), "{aw}:{ah} @ {base} -> {w}x{h}");
            }
        }
        assert_eq!(size_for(1, 1, 1024), (1024, 1024));
        assert_eq!(size_for(1, 1, 4096), (4096, 4096));
    }

    #[test]
    fn reference_budget_matches_the_docs() {
        // Five 2048 px squares fill the budget exactly.
        assert_eq!(total_reference_tokens(&[(2048, 2048); 5]), REF_TOKEN_BUDGET);
        assert_eq!(reference_tokens(4096, 4096) + reference_tokens(2048, 2048), REF_TOKEN_BUDGET);
        // Six of them do not, and get the largest size at which they do.
        assert_eq!(fit_references(&[(2048, 2048); 6], within_token_budget), vec![(1856, 1856); 6]);
        assert!(!within_token_budget(&[(1888, 1888); 6]));
        // Scaling keeps an image's shape and its 256 px minimum side.
        let never = |_: &[(u32, u32)]| false;
        assert_eq!(fit_references(&[(300, 1500), (2048, 1024)], never), vec![(256, 1280), (512, 256)]);
        // A set that fits is only snapped to the grid.
        assert_eq!(fit_references(&[(1030, 770)], within_token_budget), vec![(1024, 768)]);
    }

    #[test]
    fn references_are_read_at_the_output_resolution() {
        let (one_mp, four_mp) = (1024 * 1024, 2048 * 2048);
        assert_eq!(cap_reference((2048, 2048), one_mp), (1024, 1024));
        assert_eq!(cap_reference((1536, 2752), 1184 * 880), (736, 1344));
        // Never under a megapixel, and never enlarged.
        assert_eq!(cap_reference((2048, 2048), 512 * 512), (1024, 1024));
        assert_eq!(cap_reference((800, 600), four_mp), (800, 600));
        assert_eq!(cap_reference((928, 1152), one_mp), (928, 1152));
        assert_eq!(cap_reference((2048, 2048), four_mp), (2048, 2048));
    }

    #[test]
    fn references_follow_the_engine_rules() {
        // Over 4096 x 4096 px of area the engine scales a reference down itself,
        // so one image can never exceed the budget on its own.
        assert_eq!(snap_reference(5120, 4608), (4288, 3872));
        assert!(reference_tokens(8192, 8192) <= REF_TOKEN_BUDGET);
        assert_eq!(snap_reference(1000, 750), (992, 736));
        assert!(validate_reference(1000, 750).is_ok());
        assert!(validate_reference(256, 1536).is_ok()); // exactly 6:1
        assert_eq!(validate_reference(200, 800), Err(ParamError::BadReference(200, 800)));
        assert_eq!(validate_reference(280, 2000), Err(ParamError::BadReference(280, 2000)));
    }

    #[test]
    fn memory_estimate_matches_the_measurements() {
        // MLX peaks measured for the 8-bit build, which peaks at 19.07 GiB for 1024 x 1024.
        let close = |estimate: f64, measured: f64| assert!((estimate - measured).abs() < 0.6, "{estimate} vs {measured}");
        let (k1, k15, k2) = ((1024, 1024), (1536, 1536), (2048, 2048));
        close(estimated_peak_gib(19.07, false, k1, &[]), 20.13);
        close(estimated_peak_gib(19.07, false, k15, &[]), 23.26);
        close(estimated_peak_gib(19.07, false, k2, &[]), 29.35);
        // Edits: the source image is a reference of the output's size.
        close(estimated_peak_gib(19.07, false, k1, &[k1]), 25.87);
        close(estimated_peak_gib(19.07, false, k15, &[k15]), 36.24);
        close(estimated_peak_gib(19.07, true, k1, &[k1]), 17.84);

        // A 64 GB Mac with the 8-bit build: 2K fits, also to edit; 4K does not.
        let limit = 64.0 * MEMORY_SHARE;
        let max_pixels = |peak_1k: f64, limit: f64, editing: bool| {
            super::max_pixels(limit, editing, |output, references| estimated_peak_gib(peak_1k, true, output, references))
        };
        assert!(max_pixels(18.75, limit, false) >= 2048 * 2048);
        assert!(max_pixels(18.75, limit, true) >= 2048 * 2048);
        assert!(max_pixels(18.75, limit, false) < 3072 * 3072);
        assert!(estimated_peak_gib(18.75, true, (4096, 4096), &[]) > 128.0);
        // A 24 GB Mac with the 4-bit build can still make and edit 1K images.
        assert!(max_pixels(14.43, 24.0 * MEMORY_SHARE, true) >= 1024 * 1024);
        // Too little memory for anything.
        assert_eq!(max_pixels(18.75, 8.0, false), 0);
    }

    #[test]
    fn qwen21_estimates_cover_what_was_measured() {
        // Output size, reference images, measured peak in GiB (see qwen21_peak_gib).
        let measured = [
            ((1024, 1024), 0, 23.4),
            ((1344, 768), 0, 23.8),
            ((1536, 1536), 0, 24.7),
            ((2048, 2048), 0, 25.6),
            ((1024, 1024), 2, 23.4),
            ((1024, 1024), 3, 24.7),
            ((1024, 1024), 5, 29.6),
            ((1024, 1024), 6, 32.2),
            ((2048, 2048), 1, 25.6),
            ((2048, 2048), 6, 33.7),
        ];
        for (output, references, peak) in measured {
            let estimate = qwen21_peak_gib(23.9, output, references);
            assert!((0.0..1.6).contains(&(estimate - peak)), "{output:?} with {references}: {estimate:.2} for {peak}");
        }
    }
}
