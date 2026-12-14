use super::*;
use crate::{GlyphQuad, TextSystem};
use rune_core::tok::TextStyle;

#[test]
fn the_default_is_on_on_macos_and_windfoil_with_chromiums_weight_elsewhere() {
    let want = if cfg!(target_os = "macos") { FontSmoothing::On } else { FontSmoothing::WindfoilChromium };
    assert_eq!(FontSmoothing::default(), want);
    assert_eq!(TextSystem::default().smoothing, want);
    assert_eq!(TextSystem::default().apple_pipeline(), want.pipeline());
}

#[test]
fn a_browser_on_a_mac_smooths_and_an_ipad_or_anything_else_does_not() {
    assert_eq!(browser_default("macOS", 0), FontSmoothing::On, "userAgentData");
    assert_eq!(browser_default("MacIntel", 0), FontSmoothing::On, "navigator.platform");
    assert_eq!(browser_default("MacIntel", 5), FontSmoothing::Off, "an iPad says it's a Mac");
    assert_eq!(browser_default("iPhone", 5), FontSmoothing::Off);
    assert_eq!(browser_default("Windows", 0), FontSmoothing::Off);
    assert_eq!(browser_default("Linux x86_64", 0), FontSmoothing::Off);
    assert_eq!(browser_default("", 0), FontSmoothing::Off);
}

/// A pen that summed advances in a different order lands within f32 noise of the same 1/256 px
/// and so on the same step.
#[test]
fn summation_noise_does_not_move_a_pen_across_a_step() {
    assert_eq!(glyph_x(935.99945, 26.0), glyph_x(936.0, 26.0));
    assert_eq!(glyph_x(1013.9993, 26.0), glyph_x(1014.0, 26.0));
    assert_eq!(glyph_x(353.0 - 1.0 / 256.0, 40.0), (352.0, 0));
}

#[test]
fn pens_floor_to_coregraphics_steps() {
    // 13 pt at 2× (26 ppem): halves.
    assert_eq!(glyph_x(10.49, 26.0), (10.0, 0));
    assert_eq!(glyph_x(10.5, 26.0), (10.0, 30));
    assert_eq!(glyph_x(10.99, 26.0), (10.0, 30));
    // 13 pt at 1×: thirds.
    assert_eq!(glyph_x(10.74, 13.0), (10.0, 40));
    assert_eq!(glyph_x(-0.1, 13.0), (-1.0, 40));
    assert_eq!(glyph_x(10.74, 9.0), (10.0, 30), "quarters at 9 ppem");
    assert_eq!(glyph_x(10.5, 6.0), (10.0, 24), "fifths at 6 ppem");
    assert_eq!(glyph_x(10.99, 40.0), (10.0, 0), "whole pixels at 40 ppem");
}

#[test]
fn quantisation_steps_follow_coregraphics_boundaries() {
    for (ppem, steps) in [(6.0, 5.0), (8.25, 5.0), (8.5, 4.0), (11.0, 4.0), (11.25, 3.0), (16.5, 3.0), (16.75, 2.0), (33.25, 2.0), (33.5, 1.0), (80.0, 1.0)] {
        assert_eq!(quantisation_steps(ppem), steps, "{ppem} ppem");
    }
}

fn quads(text: &mut TextSystem, x: f32) -> Vec<GlyphQuad> {
    let mut out = Vec::new();
    text.glyphs("Hamburgefonstiv", TextStyle::new(13.0, 400.0), 2.0, [x, 0.0], &mut out);
    out
}

/// Each mode rasterises its own atlas entries: switching draws new coverage rather than
/// reusing another mode's glyphs, and switching back reuses the first mode's.
#[test]
fn each_mode_keys_its_own_glyphs_and_changes_the_pixels() {
    let mut text = TextSystem::default();
    let coverage = |text: &mut TextSystem, mode| {
        text.set_font_smoothing(mode);
        let before = text.atlas.rasterized();
        let q = quads(text, 10.3);
        let sum: u64 = q.iter().map(|q| {
            let (uv, page) = (q.atlas_uv(), text.atlas.page_data(q.atlas_page()).unwrap());
            let mut s = 0u64;
            for y in 0..q.rect[3] as u32 {
                for x in 0..q.rect[2] as u32 {
                    s += page[((uv[1] as u32 + y) * crate::ATLAS_SIZE + uv[0] as u32 + x) as usize] as u64;
                }
            }
            s
        }).sum();
        (text.atlas.rasterized() - before, sum, q.iter().map(|q| q.rect[0]).collect::<Vec<_>>())
    };
    let (new_on, ink_on, x_on) = coverage(&mut text, FontSmoothing::On);
    let (new_off, ink_off, x_off) = coverage(&mut text, FontSmoothing::Off);
    let (again, _, _) = coverage(&mut text, FontSmoothing::On);
    assert!(new_on > 0 && new_off > 0, "every mode rasterises its own glyphs: {new_on} {new_off}");
    assert_eq!(again, 0, "switching back reuses the mode's glyphs");
    assert!(ink_off < ink_on, "Off has no dilation: {ink_off} < {ink_on}");
    // The same pens within a pixel: On's CoreGraphics steps, and Off's the same steps or (on
    // Apple platforms) Chromium's quarters; On's dilation can widen a glyph's box by a pixel to
    // the left.
    assert!(x_on.iter().zip(&x_off).all(|(a, b)| (a - b).abs() <= 1.0), "both modes place pens within a pixel of each other: {x_on:?} {x_off:?}");
}

/// On macOS and iOS every mode draws coverage as is, as CoreText with smoothing off and
/// browsers with `-webkit-font-smoothing: antialiased` do; elsewhere `Off` takes a browser's
/// text gamma, heavier for light ink and a little lighter for dark.
#[test]
fn off_draws_coverage_as_is_on_apple_platforms() {
    let inks = [[0.0, 0.0, 0.0, 1.0], [0.11, 0.12, 0.13, 1.0], [0.9, 0.9, 0.9, 1.0], [1.0, 1.0, 1.0, 1.0], [0.4, 0.4, 0.4, 0.5]];
    for mode in [FontSmoothing::On, FontSmoothing::Off, FontSmoothing::DirectWrite, FontSmoothing::Windfoil] {
        for fill in inks {
            assert_eq!(coverage_exponent(mode, fill, true, false), 1.0, "{mode:?} {fill:?} on macOS");
        }
    }
    let off = |fill| coverage_exponent(FontSmoothing::Off, fill, false, false);
    assert!(off([0.0, 0.0, 0.0, 1.0]) > 1.0 && off([1.0, 1.0, 1.0, 1.0]) < 1.0, "Off elsewhere takes the gamma");
    assert_eq!(coverage_exponent(FontSmoothing::On, [1.0; 4], false, false), 1.0);
    assert_eq!(coverage_exponent(FontSmoothing::DirectWrite, [1.0; 4], false, true), 1.0, "DirectWrite masks carry their own gamma");
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        let mut text = TextSystem::default();
        text.set_font_smoothing(FontSmoothing::Off);
        assert_eq!(text.coverage_exponent([0.9, 0.9, 0.9, 1.0]), 1.0, "a window on this Mac draws Off as is");
    }
}

#[test]
fn pipeline_with_user_smoothing_controls_on_without_changing_other_modes() {
    assert_eq!(FontSmoothing::On.pipeline_with_user_smoothing(true), ApplePipeline::SMOOTHED);
    assert_eq!(FontSmoothing::On.pipeline_with_user_smoothing(false), ApplePipeline::UNSMOOTHED);
    assert_eq!(FontSmoothing::Off.pipeline_with_user_smoothing(true), ApplePipeline::UNSMOOTHED);
    assert_eq!(FontSmoothing::Off.pipeline_with_user_smoothing(false), ApplePipeline::UNSMOOTHED);
    assert_eq!(FontSmoothing::Windfoil.pipeline_with_user_smoothing(true), ApplePipeline::SMOOTHED);
    assert_eq!(FontSmoothing::Windfoil.pipeline_with_user_smoothing(false), ApplePipeline::SMOOTHED);
}

#[test]
fn ignoring_user_font_smoothing_keeps_on_smoothed_and_off_unsmoothed() {
    let mut text = TextSystem::default();
    assert!(text.respect_user_font_smoothing());
    text.set_font_smoothing(FontSmoothing::On);
    // Simulate a host whose AppleFontSmoothing = 0 downgraded On's pipeline to UNSMOOTHED.
    text.set_apple_pipeline(ApplePipeline::UNSMOOTHED);
    assert!(text.set_respect_user_font_smoothing(false), "disabling user preference restores SMOOTHED immediately");
    assert!(!text.respect_user_font_smoothing());
    assert_eq!(text.apple_pipeline(), ApplePipeline::SMOOTHED);
    assert!(!text.set_respect_user_font_smoothing(false), "setting the same flag is a no-op");

    text.set_font_smoothing(FontSmoothing::Off);
    assert_eq!(text.apple_pipeline(), ApplePipeline::UNSMOOTHED);
    text.set_font_smoothing(FontSmoothing::On);
    assert_eq!(text.apple_pipeline(), ApplePipeline::SMOOTHED);
}

#[test]
fn on_pipeline_defers_user_preference_until_first_raster_and_never_defers_when_disabled() {
    let mut text = TextSystem::empty();
    assert_eq!(text.apple_pipeline_deferred(), cfg!(target_os = "macos"));

    // Selecting On while respecting user smoothing stays deferred rather than querying eagerly.
    text.set_font_smoothing(FontSmoothing::On);
    assert!(text.apple_pipeline_deferred(), "On with respect_user_smoothing=true must stay deferred");

    // Non-On modes resolve immediately without needing the host preference.
    for mode in [FontSmoothing::Off, FontSmoothing::Windfoil, FontSmoothing::WindfoilChromium] {
        text.set_font_smoothing(mode);
        assert!(!text.apple_pipeline_deferred(), "{mode:?} must not defer on AppleFontSmoothing");
    }

    // Disabling user smoothing resolves On immediately to SMOOTHED without deferring.
    text.set_font_smoothing(FontSmoothing::On);
    assert!(text.apple_pipeline_deferred());
    text.set_respect_user_font_smoothing(false);
    assert!(!text.apple_pipeline_deferred(), "disabling user preference resolves On immediately");
    assert_eq!(text.apple_pipeline(), ApplePipeline::SMOOTHED);

    // Re-enabling user smoothing on On returns to deferred until glyph rasterization resolves it once.
    let mut live = TextSystem::default();
    live.set_font_smoothing(FontSmoothing::On);
    assert!(live.apple_pipeline_deferred());
    let _ = quads(&mut live, 0.0);
    assert!(!live.apple_pipeline_deferred(), "first glyph rasterization resolves and caches pipeline");
}

#[test]
fn linux_grayscale_and_outline_modes_take_linux_gamma_while_windows_and_apple_keep_theirs() {
    let black = [0.0, 0.0, 0.0, 1.0];
    let mid_grey = [92.0 / 255.0, 92.0 / 255.0, 92.0 / 255.0, 1.0];
    let white = [1.0, 1.0, 1.0, 1.0];
    let transparent = [1.0, 1.0, 1.0, 0.0];
    let chromium_outline = [
        FontSmoothing::WindfoilChromium,
        FontSmoothing::Slug,
        FontSmoothing::HintedGpu,
        FontSmoothing::Hinted,
        FontSmoothing::WindfoilRgb,
    ];

    // Linux (neither apple nor windows): Off and every Chromium-weight outline mode take LINUX_GAMMA.
    for mode in [FontSmoothing::Off, FontSmoothing::DirectWrite, FontSmoothing::ClearType]
        .into_iter()
        .chain(chromium_outline)
    {
        assert!((coverage_exponent(mode, black, false, false) - LINUX_GAMMA[0]).abs() < 1e-6, "Linux black {mode:?}");
        assert!((coverage_exponent(mode, white, false, false) - LINUX_GAMMA[1]).abs() < 1e-6, "Linux white {mode:?}");
        assert_eq!(
            coverage_exponent(mode, mid_grey, false, false),
            coverage_exponent(FontSmoothing::Off, mid_grey, false, false),
            "Linux mid-grey {mode:?} matches Off",
        );
        assert_eq!(coverage_exponent(mode, transparent, false, false), 1.0, "transparent {mode:?}");
    }

    // Windows keeps WINDOWS_GAMMA + windows_correction for Off and outline modes; DirectWrite/ClearType carry their own.
    for mode in [FontSmoothing::Off].into_iter().chain(chromium_outline) {
        assert!((coverage_exponent(mode, black, false, true) - WINDOWS_GAMMA[0]).abs() < 1e-6, "Windows black {mode:?}");
        assert!((coverage_exponent(mode, white, false, true) - WINDOWS_GAMMA[1]).abs() < 1e-6, "Windows white {mode:?}");
        let mid = coverage_exponent(mode, mid_grey, false, true);
        let linear = WINDOWS_GAMMA[0] + (WINDOWS_GAMMA[1] - WINDOWS_GAMMA[0]) * (92.0 / 255.0);
        assert!(mid > linear + 0.1, "Windows mid-grey keeps windows_correction for {mode:?}: {mid} vs {linear}");
    }
    for mode in [FontSmoothing::DirectWrite, FontSmoothing::ClearType] {
        assert_eq!(coverage_exponent(mode, white, false, true), 1.0, "Windows {mode:?} carries its own gamma");
    }

    // Apple keeps 1.0 for non-Chromium modes and WINDOWS_GAMMA (without windows_correction) for Chromium-weight outline modes.
    for mode in [FontSmoothing::On, FontSmoothing::Off, FontSmoothing::DirectWrite, FontSmoothing::ClearType, FontSmoothing::Windfoil] {
        assert_eq!(coverage_exponent(mode, white, true, false), 1.0, "Apple {mode:?}");
    }
    for mode in chromium_outline {
        assert!((coverage_exponent(mode, black, true, false) - WINDOWS_GAMMA[0]).abs() < 1e-6, "Apple black {mode:?}");
        assert!((coverage_exponent(mode, white, true, false) - WINDOWS_GAMMA[1]).abs() < 1e-6, "Apple white {mode:?}");
        let mid = coverage_exponent(mode, mid_grey, true, false);
        let linear = WINDOWS_GAMMA[0] + (WINDOWS_GAMMA[1] - WINDOWS_GAMMA[0]) * (92.0 / 255.0);
        assert!((mid - linear).abs() < 1e-6, "Apple mid-grey has no windows_correction for {mode:?}");
    }

    // On and Windfoil stay 1.0 on every platform.
    for (apple, windows) in [(false, false), (false, true), (true, false)] {
        for mode in [FontSmoothing::On, FontSmoothing::Windfoil] {
            assert_eq!(coverage_exponent(mode, white, apple, windows), 1.0, "{mode:?} ({apple}, {windows})");
        }
    }
}

/// The pen Chromium draws a glyph at on a Mac: Skia rounds it to the nearest quarter device
/// pixel (`floor(x * 4 + 0.5) / 4`) and rasterises all four phases.
fn chromium_quarter(x: f32) -> f32 { (x * 4.0 + 0.5).floor() / 4.0 }

/// Where `FontSmoothing::Off` places a pen at `x` device px and `ppem`, in device px.
fn off_pen(text: &mut TextSystem, x: f32, ppem: f32) -> f32 {
    let quarters = text.quarter_pens();
    let ([fx, _], [subpx, _]) = crate::atlas::glyph_emit::place([x, 0.0], ppem, [0.0; 2], quarters);
    fx + subpx as f32 / PHASES
}

/// `-webkit-font-smoothing: antialiased` text in a Mac's browser (`Off` on Apple platforms)
/// sits where Chromium puts it: the nearest quarter pixel at every size, stepping at 1/8, 3/8,
/// 5/8 and 7/8, not on CoreGraphics' coarser steps (halves at 22 and 26 ppem, wholes at 44).
/// Elsewhere `Off` keeps CoreGraphics' steps.
#[test]
fn off_pens_round_to_chromiums_quarters_on_apple_platforms() {
    let mut text = TextSystem::default();
    text.set_font_smoothing(FontSmoothing::Off);
    for ppem in [14.0, 22.0, 26.0, 44.0] {
        let mut phases = std::collections::BTreeSet::new();
        // 64 pens, 1/32 px apart, across two whole pixels.
        for i in 0..64 {
            let x = 352.0 + i as f32 / 32.0;
            let pen = off_pen(&mut text, x, ppem);
            if apple_coverage() {
                assert_eq!(pen, chromium_quarter(x), "pen {x} at {ppem} ppem");
                phases.insert((pen.fract() * 4.0) as u8);
            } else {
                let (fx, subpx) = glyph_x(x, ppem);
                assert_eq!(pen, fx + subpx as f32 / PHASES, "pen {x} at {ppem} ppem keeps CoreGraphics' steps");
            }
        }
        if apple_coverage() {
            assert_eq!(phases.len(), 4, "all four quarter phases at {ppem} ppem: {phases:?}");
        }
    }
    // `On` keeps CoreGraphics' own quantisation: native macOS text, measured.
    text.set_font_smoothing(FontSmoothing::On);
    let quarters = text.quarter_pens();
    assert!(!quarters || !cfg!(target_os = "macos"), "On keeps CoreGraphics' steps on macOS");
}

/// The same through the drawn quads: one `l` at 13 px and 2× (26 ppem) stepped by 1/32 device
/// px draws one mask per quarter, four distinct masks a pixel, a new mask exactly at each
/// eighth, and the same four a pixel later, one pixel to the right.
#[test]
fn off_draws_four_masks_a_pixel_stepping_at_the_eighths_on_apple_platforms() {
    if !apple_coverage() {
        return;
    }
    let mut text = TextSystem::default();
    text.set_font_smoothing(FontSmoothing::Off);
    let mut at = |x: f32| {
        let mut out = Vec::new();
        text.glyphs("l", TextStyle::new(13.0, 400.0), 2.0, [x, 0.0], &mut out);
        assert_eq!(out.len(), 1, "one glyph at {x}");
        (out[0].atlas_uv(), out[0].atlas_page(), out[0].rect[0])
    };
    let mut masks = Vec::new();
    for i in 0..64 {
        let x = 200.0 + i as f32 / 32.0;
        masks.push((x, at(x)));
    }
    for pair in masks.windows(2) {
        let ((_, a), (x, b)) = (pair[0], pair[1]);
        let step = (x.fract() * 8.0).round() as u32 % 2 == 1 && ((x.fract() * 32.0).round() as u32).is_multiple_of(4);
        assert_eq!(a != b, step, "the mask changes at {x} only on an odd eighth: {a:?} {b:?}");
    }
    let first: std::collections::BTreeSet<_> = masks[..32].iter().map(|(_, (uv, page, _))| (uv[0] as u32, uv[1] as u32, *page)).collect();
    assert_eq!(first.len(), 4, "four quarter masks a pixel");
    for i in 0..32 {
        let ((_, (uv0, p0, x0)), (_, (uv1, p1, x1))) = (masks[i], masks[i + 32]);
        assert_eq!((uv0, p0), (uv1, p1), "a pixel later the same mask");
        assert_eq!(x1, x0 + 1.0, "one pixel to the right");
    }
}
