//! Selective paragraph retention and partial refresh across additive system fallback font arrivals.
//!
//! When an additive system fallback font arrives (CJK, Arabic, emoji, symbols, math, or an
//! installed family loaded on demand), `TextSystem::invalidate_for_system_fallback` advances
//! `shaped_epoch` and extends `fallback_chain` while keeping `TextSystem::paragraphs`.
//!
//! On the next layout of a `ParagraphLayout`:
//! - **Tier 1 (`unclean_shaped == 0`):** O(1) whole-layout promotion when the document's primary
//!   face, blank/newline extents, and (when waiting) `AsciiLine` metrics are unchanged.
//! - **Tier 2 (`unclean_shaped > 0`):** Skips waiting and `base_clean` paragraphs in O(1),
//!   inspects only `!is_base_clean()` shaped paragraphs, and reshapes solely the dirty subset in
//!   place (or poisons their keys on an edit+arrival frame so `lay_out_paragraphs` keeps clean
//!   paragraphs while reshaping only edited and unclean ones).

use skrifa::MetadataProvider;

use super::*;

/// Mask XOR'd into `!is_base_clean()` paragraph keys on an edit+arrival frame so
/// `lay_out_paragraphs` never reuses stale unclean paragraphs while keeping clean ones.
const FALLBACK_POISON_MASK: u64 = 0x9e37_79b9_7f4a_7c15;

/// Resolved primary face identity recorded on [`Keyed`] to prove an additive fallback arrival
/// did not change primary font selection, weight synthesis, or printable-ASCII coverage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PrimaryFace {
    pub(super) blob_id: u64,
    pub(super) face_index: u32,
    pub(super) synthesis: parley::fontique::Synthesis,
    pub(super) covers_printable_ascii: bool,
}

/// Computes `(newline, blank_box)` using the exact formula in `lay_out_paragraphs`.
pub(super) fn expected_blank_metrics(
    ts: &mut TextSystem,
    style: TextStyle,
    scale: f32,
) -> (f32, [f32; 3]) {
    let line = style.line_px() * scale;
    let (asc, desc) = ts
        .primary_extents(style.family, style.weight, style.italic)
        .unwrap_or((0.8, 0.2));
    let (asc_px, desc_px) = (asc * style.size * scale, desc.abs() * style.size * scale);
    let newline = 0.25 * (asc_px + desc_px);
    let (qa, qd) = (asc_px.round(), desc_px.round());
    let blank_box = [qa + ((line - (qa + qd)) * 0.5).floor(), asc_px, desc_px];
    (newline, blank_box)
}

/// Resolves the first currently-registered named family's selected face for `(family, weight, italic)`.
///
/// Rejects any `FontFamilyName::Generic(_)` prefix before the first registered named family, and on
/// Windows rejects non-variable system faces that require DirectWrite synthetic bold (`weight >= 600`
/// with no real bold face), so shared-family priority changes and same-family bold arrivals always
/// force full invalidation.
pub(super) fn resolve_stable_primary_face(
    ts: &mut TextSystem,
    family: Family,
    weight: f32,
    italic: bool,
) -> Option<PrimaryFace> {
    let system = ts.system_mono.as_deref().unwrap_or_default();
    let candidates: Vec<FontFamilyName<'_>> = match family {
        Family::Sans => family_list(&ts.sans, system, &ts.sans),
        Family::Mono => family_list(&ts.mono, system, &ts.sans),
        Family::Named(list) => named_list(list, system)
            .into_iter()
            .chain(family_list(&ts.sans, system, &ts.sans))
            .collect(),
        Family::SystemMono => system
            .iter()
            .map(|name| FontFamilyName::named(name.as_str()))
            .chain(family_list(&ts.mono, system, &ts.sans))
            .collect(),
    };
    let mut first_id = None;
    for cand in candidates {
        match cand {
            FontFamilyName::Generic(_) => return None,
            FontFamilyName::Named(name) => {
                if let Some(id) = ts
                    .family_aliases
                    .resolve_id(&mut ts.font_cx.collection, &name)
                {
                    first_id = Some(id);
                    break;
                }
            }
        }
    }
    let id = first_id?;
    let font_style = if italic { FontStyle::Italic } else { FontStyle::Normal };
    if cfg!(target_os = "windows")
        && weight >= 600.0
        && ts.font_files.family_ids().contains(&id)
        && ts.font_cx.collection.family(id).is_some_and(|fam| {
            !fam.fonts().iter().any(|f| f.has_weight_axis())
                && !fam
                    .fonts()
                    .iter()
                    .any(|f| f.style() == font_style && f.weight().value() >= 600.0)
        })
    {
        return None;
    }
    let mut query = ts.font_cx.collection.query(&mut ts.font_cx.source_cache);
    query.set_families([parley::fontique::QueryFamily::Id(id)]);
    query.set_attributes(parley::fontique::Attributes::new(
        parley::fontique::FontWidth::NORMAL,
        font_style,
        FontWeight::new(weight),
    ));
    let mut resolved = None;
    query.matches_with(|font| {
        let Some(charmap) = font.charmap() else {
            return parley::fontique::QueryStatus::Continue;
        };
        let blob_id = font.blob.id();
        let face_index = font.index;
        let covers_printable_ascii =
            crate::layout::shape::printable_ascii_fully_covered(blob_id, face_index, &charmap);
        resolved = Some(PrimaryFace {
            blob_id,
            face_index,
            synthesis: font.synthesis,
            covers_printable_ascii,
        });
        parley::fontique::QueryStatus::Stop
    });
    resolved
}

/// Whether `layout` for paragraph text `words` is proven immune to additive system fallback
/// registrations while `primary` remains the selected primary face.
pub(super) fn is_paragraph_base_clean(
    layout: &Layout<Ink>,
    words: &str,
    primary: PrimaryFace,
    no_overrides: bool,
) -> bool {
    if !no_overrides {
        return false;
    }
    if words.is_empty() {
        return !layout.lines().any(|line| {
            line.items().any(|item| match item {
                parley::PositionedLayoutItem::GlyphRun(gr) => {
                    !crate::is_hidden_size(gr.run().font_size())
                }
                parley::PositionedLayoutItem::InlineBox(_) => true,
            })
        });
    }
    let ascii_fast = words
        .bytes()
        .all(|b| (0x20..=0x7E).contains(&b) || b == b'\t');
    if !ascii_fast {
        if words
            .chars()
            .any(|c| c == '\u{2029}' || crate::fonts::needs_no_font(c))
        {
            return false;
        }
        let mut routes = Vec::new();
        crate::fonts::fallback::routes_into(words, &mut routes);
        if !routes.is_empty() {
            return false;
        }
    }
    let mut saw_run = false;
    let mut non_ascii_font: Option<(parley::fontique::Blob<u8>, u32)> = None;
    for line in layout.lines() {
        for item in line.items() {
            let parley::PositionedLayoutItem::GlyphRun(gr) = item else {
                return false;
            };
            let run = gr.run();
            if crate::is_hidden_size(run.font_size()) {
                continue;
            }
            saw_run = true;
            let font = run.font();
            if font.data.id() != primary.blob_id
                || font.index != primary.face_index
                || run.synthesis() != primary.synthesis
            {
                return false;
            }
            if gr.glyphs().any(|g| g.id == 0) {
                return false;
            }
            if !ascii_fast && non_ascii_font.is_none() {
                non_ascii_font = Some((font.data.clone(), font.index));
            }
        }
    }
    if !saw_run {
        return false;
    }
    if ascii_fast {
        return true;
    }
    let Some((blob, index)) = non_ascii_font else {
        return false;
    };
    let Ok(face) = skrifa::FontRef::from_index(blob.as_ref(), index) else {
        return false;
    };
    let charmap = face.charmap();
    words
        .chars()
        .all(|ch| charmap.map(ch).is_some_and(|gid| gid.to_u32() != 0))
}

fn ascii_line_eq(a: &AsciiLine, b: &AsciiLine) -> bool {
    a.fixed_pitch == b.fixed_pitch
        && a.height.to_bits() == b.height.to_bits()
        && a.widest.to_bits() == b.widest.to_bits()
        && a.advance
            .iter()
            .zip(&b.advance)
            .all(|(x, y)| x.to_bits() == y.to_bits())
}

/// Metadata describing a stale `self.paragraphs` hit being validated for promotion/refresh.
#[derive(Clone, Copy)]
pub(super) struct CachedHitMeta {
    pub(super) was_promoted: bool,
    pub(super) sole_owner: bool,
    pub(super) same_owned_prev: bool,
    pub(super) in_last: bool,
}

impl TextSystem {
    /// Document-level gate checking whether `p` (built in an earlier `shaped_epoch`) can be
    /// promoted or selectively refreshed across consecutive additive fallback arrivals.
    fn can_retain_across_fallback(
        &mut self,
        p: &ParagraphLayout,
        spec: &TextInput<'_>,
        scale: f32,
    ) -> Option<PrimaryFace> {
        if !self.is_system_fallback_epoch(p.shaped_epoch)
            || self.has_measurer()
            || !self.script_fallbacks.is_empty()
        {
            return None;
        }
        let keyed = p.keyed.as_ref()?;
        let prev_primary = keyed.primary_face?;
        let primary =
            resolve_stable_primary_face(self, spec.style.family, spec.style.weight, spec.style.italic)?;
        if primary != prev_primary {
            return None;
        }
        let (newline, blank_box) = expected_blank_metrics(self, spec.style, scale);
        if p.newline.to_bits() != newline.to_bits()
            || p.blank_box[0].to_bits() != blank_box[0].to_bits()
            || p.blank_box[1].to_bits() != blank_box[1].to_bits()
            || p.blank_box[2].to_bits() != blank_box[2].to_bits()
        {
            return None;
        }
        if let Some(lz) = p.lazy.as_deref() {
            if !primary.covers_printable_ascii
                || lz.style != spec.style
                || lz.scale.to_bits() != scale.to_bits()
                || lz.wrap_anywhere != spec.wrap_anywhere
                || lz.mono_tab_columns != spec.mono_tab_columns
                || lz.byte_order != spec.is_byte_order()
                || &*lz.element_features != spec.element_features
            {
                return None;
            }
            let fresh_ascii = self.ascii_line_with(
                lz.style,
                lz.scale,
                lz.wrap_anywhere,
                &lz.element_features,
            )?;
            if !ascii_line_eq(&fresh_ascii, &lz.ascii) {
                return None;
            }
        }
        Some(primary)
    }

    /// Promotes (Tier 1) or selectively refreshes (Tier 2) a stale same-key `ParagraphLayout`
    /// across additive system fallback arrivals without rebuilding unaffected paragraphs.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_refresh_same_key_across_fallback(
        &mut self,
        key: u64,
        cached_meta: Option<CachedHitMeta>,
        prev: &mut layout::PrevLayout<'_>,
        spec: &TextInput<'_>,
        effective_proof: SpanProof,
        input: bool,
        scale: f32,
        max_width: Option<f32>,
        align: Alignment,
        trimmed_ll: &[LineLayout],
        whole: u64,
        g: u32,
    ) -> Option<Rc<ParagraphLayout>> {
        let probe = match cached_meta {
            Some(_) => self.paragraphs.get(&key)?.value.clone(),
            None => match prev {
                layout::PrevLayout::Owned(TextLayout::Paragraphs(p)) => p.clone(),
                layout::PrevLayout::Borrowed(TextLayout::Paragraphs(p)) => p.clone(),
                _ => return None,
            },
        };
        if probe.whole != whole
            || probe.scale.to_bits() != scale.to_bits()
            || probe.max_width != max_width
            || probe.align != align
            || probe.text_indent != spec.text_indent
            || probe.hanging_indent != spec.hanging_indent
            || probe.code_block != spec.code_block
            || !crate::layout::indent::same_line_layouts(&probe.line_layouts, trimmed_ll)
        {
            return None;
        }
        let primary = self.can_retain_across_fallback(&probe, spec, scale)?;
        let unclean_count = probe.keyed.as_ref()?.unclean_shaped;
        let no_pills_or_blocks = trimmed_ll.is_empty()
            && spec.pills.is_empty()
            && spec.span_boxes.is_empty()
            && spec.inline_boxes.is_empty()
            && spec.line_widgets.is_empty()
            && spec.no_wrap_ranges.is_empty()
            && spec.span_styles.is_empty()
            && spec.text_indent == 0.0
            && spec.blocks.iter().all(|&b| b == Block::Paragraph);

        let mut layout_spans = Cow::Borrowed(&[][..]);
        let mut layout_disjoint = true;
        let mut dirty_indices = Vec::new();
        let mut newly_clean = Vec::new();
        if unclean_count > 0 {
            let (ls, ld, _) = span::resolve_layout_spans(spec.spans, effective_proof);
            layout_spans = ls;
            layout_disjoint = ld;
            for (i, p) in probe.paragraphs.iter().enumerate() {
                if !p.is_shaped() || p.is_base_clean() {
                    continue;
                }
                let (a, b) = (p.start_byte(), p.end_byte());
                if a > b
                    || b > spec.content.len()
                    || !spec.content.is_char_boundary(a)
                    || !spec.content.is_char_boundary(b)
                {
                    return None;
                }
                let words = &spec.content[a..b];
                let no_para_overrides = no_pills_or_blocks
                    && (layout_spans.is_empty()
                        || spans_in(&layout_spans, a, b, &[], layout_disjoint)
                            .next()
                            .is_none());
                if is_paragraph_base_clean(&p.layout, words, primary, no_para_overrides) {
                    newly_clean.push(i);
                } else {
                    dirty_indices.push(i);
                }
            }
            if !dirty_indices.is_empty() && !no_pills_or_blocks {
                return None;
            }
        }

        let want_disjoint = if effective_proof.is_sorted_disjoint() {
            true
        } else if effective_proof != SpanProof::UNCERTIFIED {
            false
        } else {
            span::is_slice_sorted_disjoint(spec.spans)
        };
        let want_proof = SpanProof::from_resolved(probe.span_proof.is_paint_only(), want_disjoint);
        drop(probe);

        let (mut pl_rc, was_promoted, in_last) = match cached_meta {
            Some(meta) => {
                if meta.sole_owner {
                    if meta.same_owned_prev {
                        *prev = layout::PrevLayout::None;
                    }
                    if meta.in_last {
                        self.last_paragraphs = None;
                    }
                    (
                        self.paragraphs.remove_for_inplace(&key)?.value,
                        meta.was_promoted,
                        meta.in_last,
                    )
                } else {
                    (
                        self.paragraphs.remove(&key)?.value,
                        meta.was_promoted,
                        false,
                    )
                }
            }
            None => {
                let taken = match std::mem::replace(prev, layout::PrevLayout::None) {
                    layout::PrevLayout::Owned(TextLayout::Paragraphs(p)) => p,
                    layout::PrevLayout::Borrowed(TextLayout::Paragraphs(p)) => p.clone(),
                    _ => return None,
                };
                let in_last = self
                    .last_paragraphs
                    .as_ref()
                    .is_some_and(|l| Rc::ptr_eq(l, &taken));
                if in_last && Rc::strong_count(&taken) == 2 && Rc::weak_count(&taken) == 0 {
                    self.last_paragraphs = None;
                }
                (taken, false, in_last)
            }
        };

        let pl = Rc::make_mut(&mut pl_rc);
        if let Some(k) = pl.keyed.as_ref()
            && k.model_id.is_some()
            && let Some(h) = lookup_edit_hint(spec.content)
        {
            k.refresh_hint_rev(spec.content, spec.shape_key, h);
        }
        for i in newly_clean {
            pl.paragraphs[i].set_base_clean(true);
        }

        if dirty_indices.is_empty() {
            if unclean_count > 0
                && let Some(k) = pl.keyed.as_mut()
            {
                k.unclean_shaped = 0;
            }
            pl.shaped_epoch = self.shaped_epoch;
            if pl.disjoint_spans != want_disjoint || pl.span_proof != want_proof {
                let old_id = pl.id;
                let new_id = types::ParagraphLayoutId::next();
                pl.id = new_id;
                pl.disjoint_spans = want_disjoint;
                pl.span_proof = want_proof;
                if let Some(lz) = pl.lazy.as_mut()
                    && lz.cost_stats.0 == old_id
                {
                    Rc::make_mut(lz).cost_stats.0 = new_id;
                }
            }
        } else {
            let epoch_before = self.shaped_epoch;
            let line = spec.style.line_px() * scale;
            let para_pretty = spec.by_line && spec.pretty && !input;
            for &i in &dirty_indices {
                let (a, b, flow, para_key) = {
                    let p = &pl.paragraphs[i];
                    (p.start_byte(), p.end_byte(), p.flow(), p.key)
                };
                let words = &spec.content[a..b];
                let spans_vec: Vec<Span> = if layout_spans.is_empty() {
                    Vec::new()
                } else {
                    spans_in(&layout_spans, a, b, &[], layout_disjoint).collect()
                };
                let para_dir = if spec.is_byte_order() {
                    TextDir::ByteOrder
                } else {
                    TextDir::Fixed(flow)
                };
                let para_in = TextInput {
                    shape_key: Some(para_key),
                    hanging_indent: spec.hanging_indent,
                    element_features: spec.element_features,
                    mono_tab_columns: spec.mono_tab_columns,
                    line_height_mode: spec.line_height_mode,
                    wrap_anywhere: spec.wrap_anywhere,
                    pretty: para_pretty,
                    dir: para_dir,
                    ..TextInput::plain(words, &spans_vec, spec.style)
                };
                let new_layout =
                    self.layout_input(&para_in, scale, max_width, align, Keep::Owned);
                let new_h = if a == b {
                    new_layout.height().max(line)
                } else {
                    new_layout.height()
                };
                let new_w = [new_layout.width(), new_layout.full_width()];
                let clean =
                    is_paragraph_base_clean(&new_layout, words, primary, spans_vec.is_empty());
                let old_layout = std::mem::replace(&mut pl.paragraphs[i].layout, new_layout);
                if a < b {
                    self.glyph_cache.retire_superseded(&old_layout);
                }
                self.layouts
                    .recycle_owned_layout(old_layout, &mut self.layout_ids);
                let p = &mut pl.paragraphs[i];
                p.height = new_h;
                p.widths = new_w;
                p.y_frac = 0.0;
                p.set_base_clean(clean);
            }

            let first = dirty_indices[0];
            let waiting_line_h = pl.lazy.as_deref().map(|l| l.ascii.height);
            let mut y = if first == 0 {
                0.0f64
            } else if pl.keyed.as_ref().is_some_and(|k| k.exact_int_y) {
                f64::from(pl.paragraphs[first].y)
            } else {
                pl.paragraphs[..first].iter().fold(0.0f64, |acc, p| {
                    if p.is_shaped() {
                        acc + f64::from(p.height)
                    } else if let Some(lh) = waiting_line_h {
                        lazy::advance_waiting_y(acc, p.lines, lh)
                    } else {
                        acc + f64::from(p.height)
                    }
                })
            };
            let mut line_offset = if first == 0 {
                0u32
            } else {
                let prev_p = &pl.paragraphs[first - 1];
                prev_p
                    .line_offset
                    .saturating_add(flow::para_visual_lines(prev_p).min(u32::MAX as usize) as u32)
            };
            for p in &mut pl.paragraphs[first..] {
                let shaped = p.is_shaped();
                let want_frac = if shaped && p.layout.len() > 1 {
                    (y - y.floor()) as f32
                } else {
                    0.0
                };
                if shaped && (want_frac - p.y_frac).abs() > 1e-5 {
                    let words = if matches!(spec.hanging_indent, HangingIndent::Chars(_)) {
                        &spec.content[p.start_byte()..p.end_byte()]
                    } else {
                        ""
                    };
                    line_break::rebreak_at_y(
                        Rc::make_mut(&mut p.layout),
                        words,
                        &[],
                        crate::CodeBlockLayout::DEFAULT,
                        0.0,
                        spec.hanging_indent,
                        &[],
                        spec.style.size,
                        scale,
                        max_width,
                        spec.wrap_anywhere,
                        align,
                        f64::from(want_frac),
                    );
                    self.layout_ids.build(&p.layout);
                    let h = if p.start == p.end {
                        p.layout.height().max(line)
                    } else {
                        p.layout.height()
                    };
                    p.height = h;
                    p.widths = [p.layout.width(), p.layout.full_width()];
                }
                p.y = if want_frac != 0.0 {
                    y.floor() as f32
                } else {
                    y.round() as f32
                };
                p.y_frac = want_frac;
                p.line_offset = line_offset;
                line_offset = line_offset
                    .saturating_add(flow::para_visual_lines(p).min(u32::MAX as usize) as u32);
                if shaped {
                    y += f64::from(p.height);
                } else if let Some(lh) = waiting_line_h {
                    y = lazy::advance_waiting_y(y, p.lines, lh);
                } else {
                    y += f64::from(p.height);
                }
            }
            let (width_top2, full_width_top2) = types::Top2Width::scan_paragraphs(&pl.paragraphs);
            let total_h = y as f32;
            let exact_int_y = total_h < 16_777_216.0
                && waiting_line_h.is_none_or(|lh| lh.fract() == 0.0)
                && pl.paragraphs.iter().all(|p| p.height.fract() == 0.0);
            let next_unclean = pl
                .paragraphs
                .iter()
                .filter(|p| p.is_shaped() && !p.is_base_clean())
                .count()
                .min(u32::MAX as usize) as u32;
            let final_primary = if self.shaped_epoch == epoch_before {
                Some(primary)
            } else {
                resolve_stable_primary_face(
                    self,
                    spec.style.family,
                    spec.style.weight,
                    spec.style.italic,
                )
                .filter(|&now| now == primary)
            };
            let old_id = pl.id;
            let new_id = types::ParagraphLayoutId::next();
            pl.id = new_id;
            pl.width = width_top2.max;
            pl.full_width = full_width_top2.max;
            pl.height = total_h;
            pl.shaped_epoch = self.shaped_epoch;
            pl.disjoint_spans = want_disjoint;
            pl.span_proof = want_proof;
            if let Some(k) = pl.keyed.as_mut() {
                k.set_metrics(width_top2, full_width_top2, exact_int_y);
                k.set_fallback_summary(final_primary, next_unclean);
            }
            if let Some(lz) = pl.lazy.as_mut()
                && lz.cost_stats.0 == old_id
            {
                Rc::make_mut(lz).cost_stats.0 = new_id;
            }
        }

        let cost = pl_rc.cache_cost_fast();
        let pl_whole = pl_rc.whole;
        self.paragraphs.insert(
            key,
            Entry::new(pl_rc.clone(), g, cost, pl_whole).with_promoted(was_promoted),
        );
        if in_last {
            self.last_paragraphs = Some(pl_rc.clone());
        }
        Some(pl_rc)
    }

    /// Validates a stale `prev` layout across additive fallback arrivals for an edit+arrival or
    /// width-change+arrival frame.
    ///
    /// Returns `(prev, take_owned_key, poisoned)`: when `unclean_shaped == 0`, returns `cand`
    /// directly so `try_splice_paragraphs` / `lay_out_paragraphs` reuses every unchanged clean
    /// paragraph; when `unclean_shaped > 0`, clones a detached `ParagraphLayout` with
    /// `!is_base_clean()` keys poisoned and `keyed = None` so `lay_out_paragraphs` keeps clean
    /// paragraphs and reshapes only edited and unclean ones.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_prev_across_fallback(
        &mut self,
        cand: Rc<ParagraphLayout>,
        was_owned: bool,
        same_params: bool,
        prev_key: Option<u64>,
        spec: &TextInput<'_>,
        scale: f32,
    ) -> (Option<Rc<ParagraphLayout>>, Option<u64>, bool) {
        let Some(_primary) = self.can_retain_across_fallback(&cand, spec, scale) else {
            return (None, None, false);
        };
        let unclean = cand.keyed.as_ref().map_or(u32::MAX, |k| k.unclean_shaped);
        if unclean == 0 {
            let take = (was_owned && same_params).then_some(prev_key).flatten();
            return (Some(cand), take, false);
        }
        let mut poisoned = (*cand).clone();
        for p in &mut poisoned.paragraphs {
            if p.is_shaped() && !p.is_base_clean() {
                p.key ^= FALLBACK_POISON_MASK;
            }
        }
        poisoned.keyed = None;
        (Some(Rc::new(poisoned)), None, true)
    }
}