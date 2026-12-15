use super::*;

#[test]
fn ink_spans_do_not_overflow_at_65536() {
    let mut spans: Vec<Span> = (0..65_537)
        .map(|i| {
            let color = if i % 2 == 0 { Color::BLACK } else { Color::WHITE };
            Span::new(i, i + 1).color(color)
        })
        .collect();
    let mut out = Vec::new();
    set_ink_spans(&mut out, &spans);
    assert_eq!(out.len(), 65_537);
    assert_eq!(out[65_534], (65_534, 65_535, 65_535));
    assert_eq!(out[65_535], (65_535, 65_536, 65_536));
    assert_eq!(out[65_536], (65_536, 65_537, 65_537));

    let mut ts = TextSystem::default();
    ts.set_glyph_inks(Color::BLACK, &spans);
    let mut cursor = 0;
    assert_eq!(ts.ink_at(0, &mut cursor), 1);
    assert_eq!(ts.ink_at(65_535, &mut cursor), 65_536);
    assert_eq!(ts.ink_at(65_536, &mut cursor), 65_537);

    // Emit real glyph quads (direct and cached) for a tiny text whose coloured spans sit past
    // index 65_535, exercising both the overlapping path and rasteriser ink lookups.
    spans.clear();
    spans.resize(65_535, Span::new(0, 0));
    spans.push(Span::new(0, 2).color(Color::BLACK));
    spans.push(Span::new(1, 3).color(Color::WHITE));
    let layout = ts.layout_rich("ABC", &spans, TextStyle::new(14.0, 400.0), 1.0, None);
    ts.set_glyph_inks(Color::BLACK, &spans);

    let mut direct = Vec::new();
    ts.glyphs_for_layout(&layout, 1.0, [0.0, 0.0], true, &mut direct);
    assert_eq!(direct.len(), 3);
    assert_eq!(direct.iter().map(|q| q.ink).collect::<Vec<_>>(), [65_536, 65_537, 65_537]);
    assert_eq!(spans[direct[0].ink as usize - 1].color, Some(Color::BLACK));
    assert_eq!(spans[direct[1].ink as usize - 1].color, Some(Color::WHITE));
    assert_eq!(spans[direct[2].ink as usize - 1].color, Some(Color::WHITE));

    let mut cached = Vec::new();
    ts.glyphs_in_band_cached(&layout, [0.0, 0.0], 1.0, true, f32::NEG_INFINITY..f32::INFINITY, &mut cached);
    assert_eq!(cached.len(), 3);
    assert_eq!(cached.iter().map(|q| q.ink).collect::<Vec<_>>(), [65_536, 65_537, 65_537]);
}

fn reference_ink_spans(spans: &[Span]) -> Vec<(u32, u32, u32)> {
    let input: Vec<(u32, u32, u32)> = spans
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (s.start < s.end && s.color.is_some()).then_some((s.start, s.end, i as u32 + 1)))
        .collect();
    if input.is_empty() {
        return Vec::new();
    }
    let mut bounds = Vec::with_capacity(input.len() * 2);
    for &(a, b, _) in &input {
        bounds.push(a);
        bounds.push(b);
    }
    bounds.sort_unstable();
    bounds.dedup();
    let mut out: Vec<(u32, u32, u32)> = Vec::new();
    for w in bounds.windows(2) {
        let (a, b) = (w[0], w[1]);
        if let Some(&(_, _, ink)) = input.iter().rev().find(|&&(sa, sb, _)| sa <= a && b <= sb) {
            if let Some(last) = out.last_mut().filter(|l| l.1 == a && l.2 == ink) {
                last.1 = b;
            } else {
                out.push((a, b, ink));
            }
        }
    }
    out
}

#[test]
fn set_ink_spans_matches_reference_on_overlapping_and_unsorted_inputs() {
    let cases = vec![
        vec![
            Span::new(10, 20).color(Color::BLACK),
            Span::new(0, 15).color(Color::WHITE),
            Span::new(4, 12).bold(), // no colour: ignored but occupies span ordinal
            Span::new(5, 12).color(Color::BLACK),
            Span::new(8, 8).color(Color::WHITE), // empty: ignored
            Span::new(12, 18).color(Color::WHITE),
        ],
        vec![
            Span::new(0, 30).color(Color::BLACK),
            Span::new(5, 10).color(Color::WHITE),
            Span::new(15, 20).color(Color::WHITE),
            Span::new(0, 30).color(Color::BLACK), // fully shadows earlier spans
        ],
        vec![
            Span::new(20, 25).color(Color::BLACK),
            Span::new(10, 15).color(Color::WHITE),
            Span::new(0, 5).color(Color::BLACK),
        ],
    ];
    let mut out = Vec::new();
    for spans in cases {
        set_ink_spans(&mut out, &spans);
        assert_eq!(out, reference_ink_spans(&spans));
    }
}

#[test]
fn set_ink_spans_overlap_path_scales_linearly() {
    let measure = |n: usize| -> usize {
        let spans: Vec<Span> = (0..n)
            .map(|i| {
                let c = if i % 2 == 0 { Color::BLACK } else { Color::WHITE };
                Span::new(i * 2, i * 2 + 16).color(c)
            })
            .collect();
        let mut out = Vec::new();
        let _ = crate::layout::span_map::take_span_scan_steps();
        set_ink_spans(&mut out, &spans);
        let steps = crate::layout::span_map::take_span_scan_steps();
        assert_eq!(out.first().unwrap().0, 0);
        assert_eq!(out.last().unwrap().1, (n * 2 + 14) as u32);
        steps
    };

    let s200 = measure(200);
    let s400 = measure(400);
    assert!(
        s400 <= 400 * 12,
        "expected linear sweep steps for 400 overlapping ink spans, got {s400} (s200={s200})"
    );
    assert!(
        s400 * 10 <= s200 * 25,
        "doubling overlapping ink spans should scale ~2x, not ~4x (s200={s200}, s400={s400})"
    );
}

/// Chromium's row for a text fragment whose layout baseline sits at `css` CSS px, `scale`
/// device px a CSS px: LayoutNG rounds the fragment's top (its baseline less a whole-px ascent)
/// to a whole CSS px, half up, as `LayoutUnit::Round` does, then the page scales it.
fn chromium_row(css: f32, scale: f32) -> f32 { (css + 0.5).floor() * scale }

/// Measured in Chrome 156 at 2x: a fragment whose top sits at 9 + f CSS px draws its glyph on
/// rows 25..53 for f up to 0.484375 (the largest 1/64 below a half) and on rows 27..55 from
/// f = 0.5 on, so text moves only in whole CSS px. Layout baselines a quarter px off a whole
/// one (302.25, the sidebar's flex-centred rows) draw a whole row higher than the nearest
/// device row, and half-px ones (32.5) a whole row lower.
#[test]
fn css_baseline_rounds_to_whole_css_px_half_up_as_chromium_paints() {
    for (css, row) in [(302.25, 604.0), (302.5, 606.0), (149.75, 300.0), (32.5, 66.0), (32.0, 64.0), (9.484_375, 18.0), (9.5, 20.0)] {
        assert_eq!(css_baseline(css * 2.0, 2.0), row, "{css} CSS px at 2x");
        assert_eq!(css_baseline(css * 2.0, 2.0), chromium_row(css, 2.0));
    }
    // f32 noise below Chromium's 1/64 grid lands on the grid first, so a tie stays a tie.
    assert_eq!(css_baseline(604.5_f32.next_down(), 2.0), 604.0);
    assert_eq!(css_baseline(605.000_03, 2.0), 606.0);
    assert_eq!(css_baseline(604.999_97, 2.0), 606.0);
    // 1x: a whole CSS px is a device row.
    assert_eq!(css_baseline(14.5, 1.0), 15.0);
    // A fractional scale lands on whole CSS px, then on the nearest device row as Skia does.
    assert_eq!(css_baseline(10.0, 1.5), 11.0);
    // No usable scale keeps the nearest device row.
    for scale in [0.0, -2.0, f32::NAN, f32::INFINITY] {
        assert_eq!(css_baseline(604.5, scale), 605.0, "scale {scale}");
    }
}

/// Rows snap to whole layout px only where pens follow Chromium's placement, for a text at rest
/// at its own size and laid out at another scale than the device's.
#[test]
fn baseline_rows_snap_only_for_resting_text_in_chromiums_placement() {
    let mut text = TextSystem::default();
    text.set_font_smoothing(FontSmoothing::WindfoilChromium);
    assert_eq!(text.baseline_rows(1.0), BaselineRows(None), "1x until the runtime sets a scale");
    text.set_layout_scale(2.0);
    assert!(text.quarter_pens());
    assert_eq!(text.baseline_rows(1.0), BaselineRows(Some(2.0)));
    assert_eq!(text.baseline_rows(1.25), BaselineRows(None), "a magnified text keeps device rows");
    text.set_glide([0.0, 0.25]);
    assert_eq!(text.baseline_rows(1.0), BaselineRows(None), "a gliding text keeps device rows");
    text.set_glide([0.0; 2]);
    let key = text.emit_key();
    text.set_layout_scale(3.0);
    assert_ne!(text.emit_key(), key, "quads drawn at one scale's rows don't stand for another's");
    text.set_font_smoothing(FontSmoothing::On);
    if !text.quarter_pens() {
        assert_eq!(text.baseline_rows(1.0), BaselineRows(None), "CoreGraphics' own text keeps device rows");
    }
    assert_eq!(BaselineRows(None).at(604.5), 605.0);
    assert_eq!(BaselineRows(Some(2.0)).at(604.5), 604.0);
}

/// Through the drawn quads: `Off` on Apple platforms (a Mac browser's antialiased text) at 2x
/// moves a line's glyphs in whole CSS px as its origin steps by quarter device px, landing on
/// [`css_baseline`]'s row; the cached path replays the same rows.
#[test]
fn off_glyphs_land_on_whole_css_px_rows_at_2x_on_apple_platforms() {
    if !coretext_match::apple_coverage() {
        return;
    }
    let mut text = TextSystem::default();
    text.set_font_smoothing(FontSmoothing::Off);
    text.set_layout_scale(2.0);
    let layout = text.layout_rich("Hx", &[], TextStyle::new(13.0, 400.0), 2.0, None);
    let baseline = layout.get(0).unwrap().metrics().baseline;
    let mut top = None;
    for i in 0..32 {
        let y = 600.0 + i as f32 / 4.0;
        let mut quads = Vec::new();
        text.glyphs_for_layout(&layout, 2.0, [40.0, y], false, &mut quads);
        assert_eq!(quads.len(), 2);
        let row = css_baseline(y + baseline, 2.0);
        assert_eq!(row % 2.0, 0.0, "an even row at 2x for origin {y}");
        let above = *top.get_or_insert(row - quads[0].rect[1]);
        assert_eq!(quads[0].rect[1], row - above, "origin {y} draws on Chromium's row");
        let mut cached = Vec::new();
        text.glyphs_in_band_cached(&layout, [40.0, y], 1.0, false, f32::NEG_INFINITY..f32::INFINITY, &mut cached);
        let mut cached_again = Vec::new();
        text.glyphs_in_band_cached(&layout, [40.0, y], 1.0, false, f32::NEG_INFINITY..f32::INFINITY, &mut cached_again);
        assert_eq!(cached_again.iter().map(|q| q.rect).collect::<Vec<_>>(), quads.iter().map(|q| q.rect).collect::<Vec<_>>(), "replay at {y}");
    }
}
