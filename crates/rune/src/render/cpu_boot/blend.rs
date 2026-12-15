//! The GPU's premultiplied source-over on a `Bgra8Unorm` target, byte for byte: the fragment's
//! colour converted to the target's 8-bit steps first (round to nearest, ties to even), then
//! `src + dst × (1 − src.a)`, rounded the same way. On x86-64 one pixel's four channels go through
//! SSE2 at once; elsewhere the same operations run a channel at a time, in the same order, so
//! both produce the same bits.

#![allow(unsafe_code)]

/// Adding 1.5 × 2²³ to a float in [0, 255] rounds it to an integer, ties to even, in the default
/// rounding mode, and leaves that integer in the low mantissa bits.
const MAGIC: f32 = 12_582_912.0;

/// A float in 0..=255 to the byte the GPU stores.
#[inline]
pub(super) fn q(v: f32) -> u8 {
    (v.clamp(0.0, 255.0) + MAGIC).to_bits() as u8
}

/// `v` (0..=1) in the target's 8-bit steps, as a float in 0..=255.
#[inline]
fn steps(v: f32) -> f32 {
    ((v * 255.0).clamp(0.0, 255.0) + MAGIC) - MAGIC
}

/// Premultiplied RGBA `c` (0..=1) as the blender takes it for a B, G, R, A pixel: in 8-bit steps,
/// with the destination's weight `1 − a`.
#[derive(Clone, Copy)]
pub(super) struct Src {
    bgra: [f32; 4],
    keep: f32,
}

impl Src {
    #[inline]
    pub(super) fn new(c: [f32; 4]) -> Src {
        let bgra = [steps(c[2]), steps(c[1]), steps(c[0]), steps(c[3])];
        Src { bgra, keep: 1.0 - bgra[3] / 255.0 }
    }

    /// The pixel it writes over anything when it's opaque.
    #[inline]
    pub(super) fn opaque(&self) -> Option<[u8; 4]> {
        (self.keep == 0.0).then(|| self.bgra.map(|v| v as u8))
    }
}

/// Blends `s` over B, G, R, A pixel `p`.
#[inline]
pub(super) fn over(p: &mut [u8], s: &Src) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSE2 is part of x86-64; `p` holds at least four bytes (checked).
    unsafe {
        use std::arch::x86_64::*;
        assert!(p.len() >= 4);
        let zero = _mm_setzero_si128();
        let px = _mm_cvtsi32_si128(i32::from_ne_bytes([p[0], p[1], p[2], p[3]]));
        let d = _mm_cvtepi32_ps(_mm_unpacklo_epi16(_mm_unpacklo_epi8(px, zero), zero));
        let src = _mm_loadu_ps(s.bgra.as_ptr());
        let r = _mm_add_ps(src, _mm_mul_ps(d, _mm_set1_ps(s.keep)));
        let r = _mm_add_ps(_mm_min_ps(_mm_max_ps(r, _mm_setzero_ps()), _mm_set1_ps(255.0)), _mm_set1_ps(MAGIC));
        let bytes = _mm_and_si128(_mm_castps_si128(r), _mm_set1_epi32(0xff));
        let packed = _mm_packus_epi16(_mm_packs_epi32(bytes, zero), zero);
        p[..4].copy_from_slice(&_mm_cvtsi128_si32(packed).to_ne_bytes());
    }
    #[cfg(not(target_arch = "x86_64"))]
    for (px, src) in p.iter_mut().zip(s.bgra) {
        *px = q(src + *px as f32 * s.keep);
    }
}

/// Blends premultiplied RGBA `c` (0..=1) over B, G, R, A pixel `p`: `over(p, &Src::new(c))` in
/// one go.
#[inline]
pub(super) fn over_rgba(p: &mut [u8], c: [f32; 4]) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSE2 is part of x86-64; `p` holds at least four bytes (checked).
    unsafe {
        use std::arch::x86_64::*;
        assert!(p.len() >= 4);
        let zero = _mm_setzero_si128();
        let (lo, hi, magic) = (_mm_setzero_ps(), _mm_set1_ps(255.0), _mm_set1_ps(MAGIC));
        // R, G, B, A to B, G, R, A, then `steps`: × 255, clamped, rounded.
        let c = _mm_loadu_ps(c.as_ptr());
        let c = _mm_shuffle_ps::<0b11_00_01_10>(c, c);
        let s = _mm_sub_ps(_mm_add_ps(_mm_min_ps(_mm_max_ps(_mm_mul_ps(c, hi), lo), hi), magic), magic);
        let a = _mm_shuffle_ps::<0b11_11_11_11>(s, s);
        let keep = _mm_sub_ps(_mm_set1_ps(1.0), _mm_div_ps(a, hi));
        let px = _mm_cvtsi32_si128(i32::from_ne_bytes([p[0], p[1], p[2], p[3]]));
        let d = _mm_cvtepi32_ps(_mm_unpacklo_epi16(_mm_unpacklo_epi8(px, zero), zero));
        let r = _mm_add_ps(_mm_min_ps(_mm_max_ps(_mm_add_ps(s, _mm_mul_ps(d, keep)), lo), hi), magic);
        let bytes = _mm_and_si128(_mm_castps_si128(r), _mm_set1_epi32(0xff));
        let packed = _mm_packus_epi16(_mm_packs_epi32(bytes, zero), zero);
        p[..4].copy_from_slice(&_mm_cvtsi128_si32(packed).to_ne_bytes());
    }
    #[cfg(not(target_arch = "x86_64"))]
    over(p, &Src::new(c));
}

/// The B, G, R, A bytes an opaque premultiplied RGBA `c` (`c[3] == 1`) writes over any pixel.
#[inline]
pub(super) fn opaque(c: [f32; 4]) -> [u8; 4] {
    [q(c[2] * 255.0), q(c[1] * 255.0), q(c[0] * 255.0), q(c[3] * 255.0)]
}

/// A layer's row composited whole (inside its clip, no hole) over B, G, R, A pixels: each texel
/// by `opacity`, then `over_rgba`. An opaque texel at opacity 1 comes out as `opaque`, a clear
/// one leaves the pixel, so neither needs its own case.
#[inline]
pub(super) fn composite_row(row: &mut [u8], src: &[[f32; 4]]) {
    composite_row_by(row, src, 1.0, false)
}

/// `composite_row` for a layer of any opacity. On x86-64 four pixels go at once, a channel to a
/// register, through `over_rgba`'s operations in its order, so the bytes are the same. A faded
/// layer's opaque texels blend as Chromium's (`over_layer`, `masked` as `Instance::masked`), a
/// row holding any of them one at a time.
#[inline]
pub(super) fn composite_row_by(row: &mut [u8], src: &[[f32; 4]], opacity: f32, masked: bool) {
    let n = (row.len() / 4).min(src.len());
    let fading = opacity > 0.0 && opacity < 1.0;
    #[cfg(target_arch = "x86_64")]
    let done = if fading && src[..n].iter().any(|s| s[3] == 1.0) {
        0
    } else {
        let quads = n / 4;
        // SAFETY: SSE2 is part of x86-64; `quads * 4` pixels and texels are in bounds.
        unsafe { over4(&mut row[..quads * 16], &src[..quads * 4], opacity) };
        quads * 4
    };
    #[cfg(not(target_arch = "x86_64"))]
    let done = 0;
    for (p, s) in row[done * 4..n * 4].as_chunks_mut::<4>().0.iter_mut().zip(&src[done..n]) {
        if fading && s[3] == 1.0 { over_layer(p, *s, opacity, masked) } else { over_rgba(p, s.map(|v| v * opacity)) }
    }
}

/// Four texels at a time over four B, G, R, A pixels: `over_rgba` on each, by lanes.
#[cfg(target_arch = "x86_64")]
unsafe fn over4(row: &mut [u8], src: &[[f32; 4]], opacity: f32) {
    use std::arch::x86_64::*;
    // SAFETY: SSE2 is baseline on x86-64; every load and store is inside `row` (16 bytes a step)
    // and `src` (four texels a step).
    unsafe {
        let (lo, hi, magic, one) = (_mm_setzero_ps(), _mm_set1_ps(255.0), _mm_set1_ps(MAGIC), _mm_set1_ps(1.0));
        let k = _mm_set1_ps(opacity);
        let byte = _mm_set1_epi32(0xff);
        for (p, s) in row.as_chunks_mut::<16>().0.iter_mut().zip(src.as_chunks::<4>().0) {
            let mut t0 = _mm_mul_ps(_mm_loadu_ps(s[0].as_ptr()), k);
            let mut t1 = _mm_mul_ps(_mm_loadu_ps(s[1].as_ptr()), k);
            let mut t2 = _mm_mul_ps(_mm_loadu_ps(s[2].as_ptr()), k);
            let mut t3 = _mm_mul_ps(_mm_loadu_ps(s[3].as_ptr()), k);
            _MM_TRANSPOSE4_PS(&mut t0, &mut t1, &mut t2, &mut t3);
            // t0..t3: R, G, B, A of the four texels. `steps`: × 255, clamped, rounded.
            let steps = |v: __m128| _mm_sub_ps(_mm_add_ps(_mm_min_ps(_mm_max_ps(_mm_mul_ps(v, hi), lo), hi), magic), magic);
            let (r, g, b, a) = (steps(t0), steps(t1), steps(t2), steps(t3));
            let keep = _mm_sub_ps(one, _mm_div_ps(a, hi));
            let px = _mm_loadu_si128(p.as_ptr() as *const __m128i);
            let ch = |shift: i32| _mm_cvtepi32_ps(_mm_and_si128(_mm_srl_epi32(px, _mm_cvtsi32_si128(shift)), byte));
            let out = |s: __m128, d: __m128| _mm_and_si128(_mm_castps_si128(_mm_add_ps(_mm_min_ps(_mm_max_ps(_mm_add_ps(s, _mm_mul_ps(d, keep)), lo), hi), magic)), byte);
            let (ob, og, or, oa) = (out(b, ch(0)), out(g, ch(8)), out(r, ch(16)), out(a, ch(24)));
            let packed = _mm_or_si128(_mm_or_si128(ob, _mm_slli_epi32::<8>(og)), _mm_or_si128(_mm_slli_epi32::<16>(or), _mm_slli_epi32::<24>(oa)));
            _mm_storeu_si128(p.as_mut_ptr() as *mut __m128i, packed);
        }
    }
}
/// Blends `s` over every pixel of `row`.
#[inline]
pub(super) fn over_row(row: &mut [u8], s: &Src) {
    if let Some(px) = s.opaque() { return fill_row(row, px); }
    if s.bgra == [0.0; 4] { return; }
    for p in row.as_chunks_mut::<4>().0 { over(p, s); }
}

/// The dual-source blend of subpixel text: each colour channel kept by its own `1 − k`, where
/// `k` (0..=1, red to blue) is the second output, in 8-bit steps like the first.
#[inline]
pub(super) fn over_lcd(p: &mut [u8], c: [f32; 4], k: [f32; 3]) {
    let s = [steps(c[2]), steps(c[1]), steps(c[0]), steps(c[3])];
    let keep = [1.0 - steps(k[2]) / 255.0, 1.0 - steps(k[1]) / 255.0, 1.0 - steps(k[0]) / 255.0, 1.0 - s[3] / 255.0];
    for ch in 0..4 { p[ch] = q(s[ch] + p[ch] as f32 * keep[ch]); }
}

/// An opaque colour's grayscale glyph mask over B, G, R, A pixel `p`, as Skia's
/// `blit_mask_d32_a8_opaque` blends it (`approxMulDiv255` twice): `(c·(m+1) >> 8) +
/// (d·(256−m) >> 8)`, `c` the colour's byte and `m` the coverage byte. The GPU writes the same
/// bytes (shader.wgsl): alpha `m/256` weighs the destination exactly, and the colour term less
/// half a step, plus 1/1024, makes the target's rounding floor it. A colour term of zero can't
/// go below zero there, so that destination term rounds half up; the alpha is rounded as the
/// GPU stores it.
#[inline]
pub(super) fn over_mask(p: &mut [u8], c: [f32; 4], m: u8) {
    let m = u32::from(m);
    let rgb = [c[2], c[1], c[0]];
    for (px, c) in p.iter_mut().zip(rgb) {
        let s = (u32::from(q(c * 255.0)) * (m + 1)) >> 8;
        let d = u32::from(*px) * (256 - m);
        *px = (s + if s == 0 { (d + 128) >> 8 } else { d >> 8 }) as u8;
    }
    p[3] = q((255 * m + u32::from(p[3]) * (256 - m)) as f32 / 256.0);
}

/// The coverage byte the GPU takes for `over_mask`: `cov` (0..=1) rounded to 8-bit steps.
#[inline]
pub(super) fn mask_byte(cov: f32) -> u8 {
    q(cov * 255.0)
}

/// An opaque texel `c` of a layer at `opacity` over B, G, R, A pixel `p`, as Chromium composites
/// an element with CSS `opacity`. Painted onto the page, Skia restores the element's layer as its
/// S32 blend row does, `(c·(a+1) + d·(255 − a)) >> 8` with `a` the opacity byte
/// ([`over_restored`]). Inside a CSS mask (`masked`, `Instance::masked`) the layer restores onto
/// the mask's clear layer as `(c·(a+1)) >> 8` with alpha `a`, and that layer lays over the page,
/// rounding the destination term: `+ div255(d·(255 − a))` ([`over_faded`]). The GPU writes the
/// same bytes (shader.wgsl's layer branch).
#[inline]
pub(super) fn over_layer(p: &mut [u8], c: [f32; 4], opacity: f32, masked: bool) {
    let (bgr, a) = ([c[2], c[1], c[0]].map(|v| q(v * 255.0)), q(opacity * 255.0));
    if masked { over_faded(p, bgr, 255, a) } else { over_restored(p, bgr, 255, a) }
}

/// A glyph mask of premultiplied colour `c` at coverage byte `m` inside a CSS mask
/// (`Instance::masked`), over B, G, R, A pixel `p`: Skia's A8 blit of the opaque colour into the
/// mask's clear layer, `(c·(m+1)) >> 8` with alpha `(255·(m+1)) >> 8`, scaled by the folded
/// opacity byte when the text fades, then that layer over the page as [`over_layer`] lays a
/// masked texel. shader.wgsl's masked `gray_mask`.
#[inline]
pub(super) fn over_faded_mask(p: &mut [u8], c: [f32; 4], m: u8) {
    let a = c[3];
    over_faded(p, [c[2], c[1], c[0]].map(|v| q(v / a * 255.0)), m, q(a * 255.0));
}

/// A glyph mask of premultiplied translucent colour `c` (a lone text's folded opacity) at
/// coverage byte `m` over B, G, R, A pixel `p` on the page: Skia's A8 blit of the opaque colour
/// into the element's clear layer, then that layer restored as [`over_layer`] restores a texel on
/// the page. shader.wgsl's translucent `gray_mask`.
#[inline]
pub(super) fn over_restored_mask(p: &mut [u8], c: [f32; 4], m: u8) {
    let a = c[3];
    over_restored(p, [c[2], c[1], c[0]].map(|v| q(v / a * 255.0)), m, q(a * 255.0));
}

/// Colour bytes `bgr` at coverage `m` drawn into a clear layer, the layer scaled by opacity
/// byte `a` onto a clear tile, the tile over pixel `p`.
#[inline]
fn over_faded(p: &mut [u8], bgr: [u8; 3], m: u8, a: u8) {
    let (m1, a1) = (u32::from(m) + 1, u32::from(a) + 1);
    let alpha = (((255 * m1) >> 8) * a1) >> 8;
    let keep = 255 - alpha;
    for (px, c) in p.iter_mut().zip(bgr) {
        let s = (((u32::from(c) * m1) >> 8) * a1) >> 8;
        *px = (s + div255(u32::from(*px) * keep)) as u8;
    }
    p[3] = (alpha + div255(u32::from(p[3]) * keep)) as u8;
}

/// Colour bytes `bgr` at coverage `m` drawn into a clear layer, the layer restored onto pixel
/// `p` at opacity byte `a` in 1/256 steps: `(s·(a+1) + d·k) >> 8`, `s` the layer texel, where
/// `k = 256 − div255(A·(a+1))` of its alpha `A` keeps `255 − a` of a covered pixel and all of an
/// uncovered one. The GPU weighs the destination by alpha `1 − k/256` exactly and lowers the
/// colour term by half a step, plus 1/1024, so the target's rounding floors the sum; a colour
/// term under half a step can't go below zero there, so the destination term alone rounds,
/// half up. The alpha is rounded as the GPU stores it.
#[inline]
fn over_restored(p: &mut [u8], bgr: [u8; 3], m: u8, a: u8) {
    let (m1, a1) = (u32::from(m) + 1, u32::from(a) + 1);
    let keep = 256 - div255(((255 * m1) >> 8) * a1);
    for (px, c) in p.iter_mut().zip(bgr) {
        let s = ((u32::from(c) * m1) >> 8) * a1;
        let d = u32::from(*px) * keep;
        *px = (if s < 128 { (d + 128) >> 8 } else { (s + d) >> 8 }) as u8;
    }
    p[3] = q(((256 - keep) * 255 + u32::from(p[3]) * keep) as f32 / 256.0);
}

/// `v / 255` rounded to nearest, as Skia's arm64 `div255` (`(v + 127) / 255`).
#[inline]
fn div255(v: u32) -> u32 {
    (v + 127) / 255
}

/// Writes pixel `px` over every pixel of `row`, as words when the row is word aligned.
#[inline]
pub(super) fn fill_row(row: &mut [u8], px: [u8; 4]) {
    match bytemuck::try_cast_slice_mut::<u8, u32>(row) {
        Ok(words) => words.fill(u32::from_ne_bytes(px)),
        Err(_) => for p in row.as_chunks_mut::<4>().0 { p.copy_from_slice(&px) },
    }
}
