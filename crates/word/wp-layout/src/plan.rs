//! Paragraph planning and shaping.
//!
//! Planning (main thread, needs `&mut FontDb`) turns a paragraph into segments, each with one
//! resolved style and one font face. Shaping (any thread, `&ShaperCache`) turns segments into
//! positioned glyphs. Shaped glyphs are not kept for the whole document: layout keeps only line
//! skeletons, and rendering re-shapes visible paragraphs on demand.

use std::collections::HashMap;

use ox_fonts::{FaceId, FontDb};
use ox_text::{ShapedGlyph, ShaperCache};
use wp_model::{
    Align, Child, Document, MarkerKind, ObjectKind, ParaProps, Paragraph, RevKind, RunProps,
    TabStop, VertAlign, revision_of,
};

use crate::style::{Label, TextStyle, para_props, para_run_base, run_props, text_style};

/// Glyph `cluster` value for list-label glyphs (not part of the paragraph text).
pub const LABEL: u32 = u32::MAX;

#[derive(Debug, Clone, PartialEq)]
pub enum SegKind {
    Text,
    Tab,
    LineBreak,
    PageBreak,
    Object {
        w: f32,
        h: f32,
        image: Option<String>,
    },
    /// An object drawn as text (a note number or page number); its glyphs all map to the
    /// object's position.
    Alt(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Seg {
    /// Byte range in the paragraph text, or in the label when `label` is set.
    pub start: u32,
    pub end: u32,
    pub label: bool,
    pub style: u16,
    pub face: FaceId,
    pub kind: SegKind,
}

/// Geometry inputs for line breaking, in points relative to the container's left edge.
#[derive(Debug, Clone, PartialEq)]
pub struct ParaGeom {
    pub width: f32,
    pub ind_left: f32,
    pub ind_right: f32,
    /// Positive first-line indent, negative hanging indent.
    pub ind_first: f32,
    pub align: Align,
    pub tabs: Vec<TabStop>,
    pub default_tab: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParaPlan {
    pub styles: Vec<TextStyle>,
    pub segs: Vec<Seg>,
    pub label: String,
    /// Style of the paragraph mark: sets the height of empty lines.
    pub mark_style: u16,
    pub props: ParaProps,
    pub geom: ParaGeom,
}

impl ParaPlan {
    fn style_index(&mut self, s: TextStyle) -> u16 {
        if let Some(i) = self.styles.iter().position(|x| *x == s) {
            return i as u16;
        }
        self.styles.push(s);
        (self.styles.len() - 1) as u16
    }
}

/// Values for objects drawn as text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fields {
    /// Display number of each note, by (endnote, id).
    pub notes: HashMap<(bool, i64), String>,
    /// The number of the note being laid out (for the mark at its start).
    pub this_note: Option<String>,
    /// (page number, total pages) when laying out a header or footer for a page.
    pub page: Option<(u32, u32)>,
    /// Hide tracked changes (show the text as if they were accepted).
    pub hide_markup: bool,
}

/// Colours for revision authors (as Word cycles through per-author colours).
const REVISION_COLORS: [u32; 4] = [0xc00000, 0x2e74b5, 0x7030a0, 0x00803c];

fn author_color(author: Option<&str>) -> u32 {
    let h = author
        .unwrap_or("")
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    REVISION_COLORS[h as usize % REVISION_COLORS.len()]
}

/// Shows a tracked change: insertions underlined, deletions struck through, in the author's
/// colour.
fn mark_revision(r: &mut RunProps, kind: RevKind, color: u32) {
    match kind {
        RevKind::Inserted => r.underline = Some(true),
        RevKind::Deleted => r.strike = Some(true),
    }
    r.color = Some(Some(color));
}

/// Context a paragraph sits in.
#[derive(Clone, Copy)]
pub struct Container<'a> {
    pub width: f32,
    pub table_style: Option<&'a str>,
    pub fields: &'a Fields,
}

pub fn plan_paragraph(
    doc: &Document,
    fonts: &mut FontDb,
    shapers: &mut ShaperCache,
    p: &Paragraph,
    label: Option<Label>,
    ctx: Container<'_>,
) -> ParaPlan {
    let props = para_props(doc, &p.props, ctx.table_style);
    let base = para_run_base(doc, props.style.as_deref(), ctx.table_style);
    let mark_rpr = run_props(doc, &base, &p.mark_props);
    let mark = text_style(doc, fonts, &mark_rpr);
    let geom = ParaGeom {
        width: ctx.width,
        ind_left: props.ind_left.unwrap_or(0.0),
        ind_right: props.ind_right.unwrap_or(0.0),
        ind_first: props.ind_first.unwrap_or(0.0),
        align: props.align.unwrap_or(Align::Left),
        tabs: props.tabs.clone(),
        default_tab: doc.settings.default_tab_pt,
    };
    let mut plan = ParaPlan {
        styles: Vec::new(),
        segs: Vec::new(),
        label: String::new(),
        mark_style: 0,
        props,
        geom,
    };
    plan.mark_style = plan.style_index(mark.clone());

    // List label.
    if let Some(label) = label {
        // Labels follow the paragraph mark's formatting plus the level's, without highlight.
        let mut rpr = run_props(doc, &base, &p.mark_props);
        rpr.apply(&label.rpr);
        rpr.underline = label.rpr.underline;
        rpr.highlight = None;
        let style = text_style(doc, fonts, &rpr);
        let si = plan.style_index(style.clone());
        push_text_segs(&mut plan, fonts, &label.text, 0, true, si, &style);
        plan.label = label.text;
        if label.tab {
            plan.segs.push(Seg {
                start: 0,
                end: 0,
                label: true,
                style: si,
                face: style.face,
                kind: SegKind::Tab,
            });
        }
    }

    // Runs and objects.
    let mut at = 0usize;
    let mut last_style = plan.mark_style;
    // Open containers: the revision kind and colour of tracked changes.
    let mut revs: Vec<Option<(RevKind, u32)>> = Vec::new();
    for c in &p.children {
        let len = c.text_len() as usize;
        let rev = revs.iter().rev().find_map(|r| *r);
        match c {
            Child::Marker {
                raw,
                kind: MarkerKind::Open,
            } => revs.push(revision_of(raw).map(|(k, a)| (k, author_color(a.as_deref())))),
            Child::Marker {
                kind: MarkerKind::Close,
                ..
            } => {
                revs.pop();
            }
            Child::Run { props, .. } if len > 0 => {
                let mut r = run_props(doc, &base, props);
                let gone = matches!(rev, Some((RevKind::Deleted, _))) && ctx.fields.hide_markup;
                if let Some((kind, color)) = rev
                    && !ctx.fields.hide_markup
                {
                    mark_revision(&mut r, kind, color);
                }
                let style = text_style(doc, fonts, &r);
                let si = plan.style_index(style.clone());
                last_style = si;
                if !style.hidden && !gone {
                    push_text_segs(
                        &mut plan,
                        fonts,
                        &p.text[at..at + len],
                        at,
                        false,
                        si,
                        &style,
                    );
                }
            }
            Child::Object {
                kind: ObjectKind::NoteRef { id, endnote, props },
                ..
            } => {
                let text = if *id < 0 {
                    ctx.fields.this_note.clone()
                } else {
                    ctx.fields.notes.get(&(*endnote, *id)).cloned()
                };
                let mut r = run_props(doc, &base, props);
                if r.vert_align.is_none() {
                    r.vert_align = Some(VertAlign::Superscript);
                }
                push_alt(&mut plan, fonts, text.unwrap_or_default(), at, len, &r, doc);
            }
            Child::Object {
                kind:
                    ObjectKind::PageField {
                        total,
                        cached,
                        props,
                    },
                ..
            } => {
                let text = match ctx.fields.page {
                    Some((page, pages)) => (if *total { pages } else { page }).to_string(),
                    None => cached.clone(),
                };
                let r = run_props(doc, &base, props);
                push_alt(&mut plan, fonts, text, at, len, &r, doc);
            }
            Child::Object {
                kind: ObjectKind::Deleted { text, props, .. },
                ..
            } => {
                let mut r = run_props(doc, &base, props);
                let color = rev.map_or(REVISION_COLORS[0], |r| r.1);
                mark_revision(&mut r, RevKind::Deleted, color);
                let text = if ctx.fields.hide_markup {
                    String::new()
                } else {
                    text.clone()
                };
                push_alt(&mut plan, fonts, text, at, len, &r, doc);
            }
            Child::Object { kind, .. } => {
                let (w, h, image) = match kind {
                    ObjectKind::Image {
                        rel_id,
                        width_pt,
                        height_pt,
                    } => (*width_pt, *height_pt, Some(rel_id.clone())),
                    ObjectKind::Placeholder {
                        width_pt,
                        height_pt,
                    } => (*width_pt, *height_pt, None),
                    ObjectKind::NoteRef { .. }
                    | ObjectKind::PageField { .. }
                    | ObjectKind::Deleted { .. }
                    | ObjectKind::Hidden => (0.0, 0.0, None),
                };
                if len > 0 {
                    // Keep pictures within the line width.
                    let max_w =
                        (plan.geom.width - plan.geom.ind_left - plan.geom.ind_right).max(10.0);
                    let s = if w > max_w { max_w / w } else { 1.0 };
                    plan.segs.push(Seg {
                        start: at as u32,
                        end: (at + len) as u32,
                        label: false,
                        style: last_style,
                        face: plan.styles[last_style as usize].face,
                        kind: SegKind::Object {
                            w: (w * s).max(1.0),
                            h: (h * s).max(1.0),
                            image,
                        },
                    });
                }
            }
            _ => {}
        }
        at += len;
    }
    for s in &plan.segs {
        shapers.ensure(fonts, s.face);
    }
    plan
}

/// A segment drawing `text` in place of the object at `at`.
fn push_alt(
    plan: &mut ParaPlan,
    fonts: &mut FontDb,
    text: String,
    at: usize,
    len: usize,
    r: &wp_model::RunProps,
    doc: &Document,
) {
    if len == 0 {
        return;
    }
    let style = text_style(doc, fonts, r);
    let si = plan.style_index(style.clone());
    plan.segs.push(Seg {
        start: at as u32,
        end: (at + len) as u32,
        label: false,
        style: si,
        face: style.face,
        kind: SegKind::Alt(text),
    });
}

/// Splits text into segments at control characters and wherever the font must change for
/// coverage.
fn push_text_segs(
    plan: &mut ParaPlan,
    fonts: &mut FontDb,
    text: &str,
    offset: usize,
    label: bool,
    style: u16,
    ts: &TextStyle,
) {
    let mut seg_start: Option<(usize, FaceId)> = None;
    let flush = |plan: &mut ParaPlan, seg: &mut Option<(usize, FaceId)>, end: usize| {
        if let Some((s, face)) = seg.take()
            && end > s
        {
            plan.segs.push(Seg {
                start: (offset + s) as u32,
                end: (offset + end) as u32,
                label,
                style,
                face,
                kind: SegKind::Text,
            });
        }
    };
    for (i, ch) in text.char_indices() {
        let special = match ch {
            '\t' => Some(SegKind::Tab),
            '\u{b}' | '\u{e}' | '\n' | '\r' => Some(SegKind::LineBreak),
            '\u{c}' => Some(SegKind::PageBreak),
            '\u{ad}' => {
                // Soft hyphen: invisible unless a line breaks there (not supported yet).
                flush(plan, &mut seg_start, i);
                continue;
            }
            _ => None,
        };
        if let Some(kind) = special {
            flush(plan, &mut seg_start, i);
            plan.segs.push(Seg {
                start: (offset + i) as u32,
                end: (offset + i + ch.len_utf8()) as u32,
                label,
                style,
                face: ts.face,
                kind,
            });
            continue;
        }
        let face = if ch.is_whitespace() || fonts.face(ts.face).covers(ch) {
            seg_start.map_or(
                ts.face,
                |(_, f)| if ch.is_whitespace() { f } else { ts.face },
            )
        } else {
            let ea = ts
                .east_asia
                .as_deref()
                .map(|f| fonts.resolve(f, ts.key))
                .filter(|&id| fonts.face(id).covers(ch));
            ea.or_else(|| fonts.fallback_for(ch, ts.key))
                .unwrap_or(ts.face)
        };
        match seg_start {
            Some((_, f)) if f == face => {}
            _ => {
                flush(plan, &mut seg_start, i);
                seg_start = Some((i, face));
            }
        }
    }
    flush(plan, &mut seg_start, text.len());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GKind {
    Text,
    Space,
    Tab,
    LineBreak,
    PageBreak,
    /// Index into `ParaPlan::segs` of the object segment.
    Object(u32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PGlyph {
    pub id: u32,
    pub face: FaceId,
    pub style: u16,
    /// Byte offset in the paragraph text, or [`LABEL`].
    pub cluster: u32,
    pub adv: f32,
    pub dx: f32,
    pub dy: f32,
    pub kind: GKind,
}

pub fn shape(plan: &ParaPlan, text: &str, shapers: &ShaperCache, fonts: &FontDb) -> Vec<PGlyph> {
    let mut out = Vec::with_capacity(text.len() + plan.label.len());
    let mut buf: Vec<ShapedGlyph> = Vec::new();
    for (si, seg) in plan.segs.iter().enumerate() {
        let style = &plan.styles[seg.style as usize];
        let cluster = |c: u32| if seg.label { LABEL } else { c };
        let simple = |kind: GKind, adv: f32| PGlyph {
            id: 0,
            face: seg.face,
            style: seg.style,
            cluster: cluster(seg.start),
            adv,
            dx: 0.0,
            dy: 0.0,
            kind,
        };
        match &seg.kind {
            SegKind::Tab => out.push(simple(GKind::Tab, 0.0)),
            SegKind::LineBreak => out.push(simple(GKind::LineBreak, 0.0)),
            SegKind::PageBreak => out.push(simple(GKind::PageBreak, 0.0)),
            SegKind::Object { w, .. } => out.push(simple(GKind::Object(si as u32), *w)),
            SegKind::Alt(s) => {
                buf.clear();
                shapers.get(seg.face).session().shape(s, &mut buf);
                let upem = f32::from(fonts.face(seg.face).metrics.units_per_em);
                let scale = style.size / upem;
                for g in &buf {
                    let ch = s[g.cluster as usize..].chars().next().unwrap_or('0');
                    out.push(PGlyph {
                        id: g.id,
                        face: seg.face,
                        style: seg.style,
                        cluster: seg.start,
                        adv: g.advance as f32 * scale,
                        dx: g.x_offset as f32 * scale,
                        dy: -(g.y_offset as f32) * scale,
                        kind: if ch == ' ' { GKind::Space } else { GKind::Text },
                    });
                }
            }
            SegKind::Text => {
                let src = if seg.label { &plan.label } else { text };
                let s = &src[seg.start as usize..seg.end as usize];
                buf.clear();
                shapers.get(seg.face).session().shape(s, &mut buf);
                let upem = f32::from(fonts.face(seg.face).metrics.units_per_em);
                let scale = style.size / upem;
                for g in &buf {
                    let c = seg.start + g.cluster;
                    let ch = src[c as usize..].chars().next().unwrap_or(' ');
                    let kind = if ch == ' ' || ch == '\u{3000}' {
                        GKind::Space
                    } else {
                        GKind::Text
                    };
                    out.push(PGlyph {
                        id: g.id,
                        face: seg.face,
                        style: seg.style,
                        cluster: cluster(c),
                        adv: g.advance as f32 * scale,
                        dx: g.x_offset as f32 * scale,
                        dy: -(g.y_offset as f32) * scale,
                        kind,
                    });
                }
            }
        }
    }
    out
}
