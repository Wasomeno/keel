//! Consume GPUI's shaped IDs in the very same platform font namespace. Bitmap
//! tiles are positioned on the output pixel grid and composited as native text
//! layers, not re-shaped by SVG or captured from the live window.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    FontWeight, PlatformTextSystem, RenderGlyphParams, SUBPIXEL_VARIANTS_X, SUBPIXEL_VARIANTS_Y,
    TextRun, WindowTextSystem, point, px,
};
use resvg::tiny_skia::Pixmap;

use super::{RasterTarget, Rect};
use crate::design_frames::{
    appearance::{TextAlignment, TextWeight},
    model::Node,
};
use crate::style::SANS;

const MAX_GLYPHS: usize = 100_000;
const MAX_GLYPH_PIXELS: usize = 4 * 1024 * 1024;
const MAX_GLYPH_CACHE_BYTES: usize = 32 * 1024 * 1024;

pub(super) struct GlyphRaster<'a> {
    shaper: &'a WindowTextSystem,
    platform: &'a dyn PlatformTextSystem,
    target: RasterTarget,
    cache: HashMap<RenderGlyphParams, Arc<GlyphBitmap>>,
    glyph_count: usize,
    cache_bytes: usize,
}

pub(super) struct TextTile {
    pub(super) rect: Rect,
    pub(super) png: Vec<u8>,
}

#[derive(Clone, Copy)]
struct PixelRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl PixelRect {
    fn intersect(self, b: Self) -> Option<Self> {
        let r = Self {
            left: self.left.max(b.left),
            top: self.top.max(b.top),
            right: self.right.min(b.right),
            bottom: self.bottom.min(b.bottom),
        };
        (r.left < r.right && r.top < r.bottom).then_some(r)
    }

    fn union(self, b: Self) -> Self {
        Self {
            left: self.left.min(b.left),
            top: self.top.min(b.top),
            right: self.right.max(b.right),
            bottom: self.bottom.max(b.bottom),
        }
    }

    fn width(self) -> u32 {
        (self.right - self.left) as u32
    }

    fn height(self) -> u32 {
        (self.bottom - self.top) as u32
    }
}

struct GlyphBitmap {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    bytes: Vec<u8>,
    color: bool,
}

impl GlyphBitmap {
    fn at(&self, x: i32, y: i32) -> PixelRect {
        let left = x.saturating_add(self.x);
        let top = y.saturating_add(self.y);
        PixelRect {
            left,
            top,
            right: left.saturating_add(self.w),
            bottom: top.saturating_add(self.h),
        }
    }
}

impl<'a> GlyphRaster<'a> {
    pub(super) fn new(
        shaper: &'a WindowTextSystem,
        platform: &'a dyn PlatformTextSystem,
        target: RasterTarget,
    ) -> Self {
        Self {
            shaper,
            platform,
            target,
            cache: HashMap::new(),
            glyph_count: 0,
            cache_bytes: 0,
        }
    }

    pub(super) fn layer(&mut self, n: &Node, r: Rect) -> Result<Option<TextTile>, String> {
        if n.text.is_empty() {
            return Ok(None);
        }
        let Some(view) = r.intersect(self.target.view) else {
            return Ok(None);
        };
        let size = n.font_size;
        if n.text.len() > 256 * 1024 || !size.is_finite() || !(1. ..=16384.).contains(&size) {
            return Err("Text is too large or has an invalid export size.".into());
        }
        let RasterTarget {
            view: target,
            scale,
            w,
            h,
        } = self.target;
        let mask = PixelRect {
            left: (((view.x - target.x) * scale).floor() as i32).clamp(0, w as i32),
            top: (((view.y - target.y) * scale).floor() as i32).clamp(0, h as i32),
            right: (((view.x + view.w - target.x) * scale).ceil() as i32).clamp(0, w as i32),
            bottom: (((view.y + view.h - target.y) * scale).ceil() as i32).clamp(0, h as i32),
        };
        if mask.left >= mask.right || mask.top >= mask.bottom {
            return Ok(None);
        }
        let mut font = gpui::font(SANS);
        font.weight = match n.appearance.text_weight {
            TextWeight::Regular => FontWeight::NORMAL,
            TextWeight::Semibold => FontWeight::SEMIBOLD,
            TextWeight::Bold => FontWeight::BOLD,
        };
        let color = gpui::rgb(n.fill).into();
        let run = TextRun {
            len: n.text.len(),
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let step = px(size * 1.25);
        let lines = self
            .shaper
            .shape_text(
                n.text.clone().into(),
                px(size),
                &[run],
                Some(px(r.w)),
                Some(((r.h / f32::from(step)).ceil() as usize).max(1)),
            )
            .map_err(|e| e.to_string())?;
        let dilation = self.platform.glyph_dilation_for_color(color);
        let mut placements = Vec::new();
        let mut area: Option<PixelRect> = None;
        let mut line_y = px(r.y);
        for line in lines {
            // Mirror WrappedLine::paint: GPUI owns face selection, run visual
            // order, offsets, advances, line breaks and metrics. In particular
            // a wrap's first glyph is the actual boundary; slicing the UTF-8
            // text and re-shaping changes kerning, ligatures and bidi order.
            let layout = &line.unwrapped_layout;
            let baseline = (step - layout.ascent - layout.descent) / 2. + layout.ascent;
            let mut wraps = line.wrap_boundaries().iter().peekable();
            let align_x = |start, boundary: Option<&&gpui::WrapBoundary>| {
                let end = boundary.map_or(layout.width, |b| {
                    layout.runs[b.run_ix].glyphs[b.glyph_ix].position.x
                });
                let width = end - start;
                match n.appearance.text_align {
                    TextAlignment::Left => px(r.x),
                    TextAlignment::Center => (px(2. * r.x + r.w) - width) / 2.,
                    TextAlignment::Right => px(r.x + r.w) - width,
                }
            };
            let mut x = align_x(px(0.), wraps.peek());
            let mut y = line_y;
            let mut previous_x = px(0.);
            for (run_ix, run) in layout.runs.iter().enumerate() {
                for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                    x += glyph.position.x - previous_x;
                    if wraps
                        .peek()
                        .is_some_and(|b| b.run_ix == run_ix && b.glyph_ix == glyph_ix)
                    {
                        wraps.next();
                        x = align_x(glyph.position.x, wraps.peek());
                        y += step;
                    }
                    previous_x = glyph.position.x;
                    self.glyph_count += 1;
                    if self.glyph_count > MAX_GLYPHS {
                        return Err("Too much text. Export a smaller selection.".into());
                    }
                    let output_x = (f32::from(x) - target.x) * scale;
                    let output_y = (f32::from(y + baseline + glyph.position.y) - target.y) * scale;
                    let (whole_x, sub_x) = quantize(
                        output_x,
                        if glyph.is_emoji {
                            1
                        } else {
                            SUBPIXEL_VARIANTS_X
                        },
                    );
                    let (whole_y, sub_y) = quantize(
                        output_y,
                        if glyph.is_emoji {
                            1
                        } else {
                            SUBPIXEL_VARIANTS_Y
                        },
                    );
                    let params = RenderGlyphParams {
                        font_id: run.font_id,
                        glyph_id: glyph.id,
                        font_size: layout.font_size,
                        subpixel_variant: point(sub_x, sub_y),
                        scale_factor: scale,
                        is_emoji: glyph.is_emoji,
                        // PNG/JPEG pixels have no display-dependent RGB subpixels.
                        subpixel_rendering: false,
                        dilation: if glyph.is_emoji { 0 } else { dilation },
                    };
                    if let Some((bitmap, placed, visible)) =
                        self.place(params, whole_x, whole_y, mask)?
                    {
                        area = Some(area.map_or(visible, |r| r.union(visible)));
                        placements.push((bitmap, placed, visible));
                    }
                }
            }
            line_y += line.size(step).height;
            if line_y >= px(r.y + r.h) {
                break;
            }
        }

        let Some(area) = area else { return Ok(None) };
        let mut tile = Pixmap::new(area.width(), area.height()).ok_or("Invalid text tile size.")?;
        let rgb = [(n.fill >> 16) as u8, (n.fill >> 8) as u8, n.fill as u8];
        for (bitmap, at, visible) in placements {
            blend(&mut tile, area, &bitmap, at, visible, rgb);
        }
        let rect = Rect::new(
            target.x + area.left as f32 / scale,
            target.y + area.top as f32 / scale,
            area.width() as f32 / scale,
            area.height() as f32 / scale,
        );
        Ok(Some(TextTile {
            rect,
            png: tile.encode_png().map_err(|e| e.to_string())?,
        }))
    }

    fn place(
        &mut self,
        params: RenderGlyphParams,
        x: i32,
        y: i32,
        mask: PixelRect,
    ) -> Result<Option<(Arc<GlyphBitmap>, PixelRect, PixelRect)>, String> {
        let bitmap = if let Some(bitmap) = self.cache.get(&params) {
            bitmap.clone()
        } else {
            let bounds = self
                .platform
                .glyph_raster_bounds(&params)
                .map_err(|e| e.to_string())?;
            let ox = bounds.origin.x.0;
            let oy = bounds.origin.y.0;
            let bw = bounds.size.width.0;
            let bh = bounds.size.height.0;
            if bw <= 0 || bh <= 0 {
                return Ok(None);
            }
            // GPUI may append one antialiasing pixel for the subpixel phase.
            let est_w = bw.saturating_add(1);
            let est_h = bh.saturating_add(1);
            let left = x.saturating_add(ox);
            let top = y.saturating_add(oy);
            let estimate = PixelRect {
                left,
                top,
                right: left.saturating_add(est_w),
                bottom: top.saturating_add(est_h),
            };
            if estimate.intersect(mask).is_none() {
                return Ok(None);
            }
            if est_w as usize * est_h as usize > MAX_GLYPH_PIXELS {
                return Err("A text glyph is too large to export.".into());
            }
            let channels = if params.is_emoji { 4 } else { 1 };
            let estimated_bytes = est_w as usize * est_h as usize * channels;
            if self.cache_bytes.saturating_add(estimated_bytes) > MAX_GLYPH_CACHE_BYTES {
                return Err("Too much text. Export a smaller selection.".into());
            }
            let (size, bytes) = self
                .platform
                .rasterize_glyph(&params, bounds)
                .map_err(|e| e.to_string())?;
            let w = size.width.0;
            let h = size.height.0;
            if w <= 0
                || h <= 0
                || (w as usize)
                    .checked_mul(h as usize)
                    .and_then(|p| p.checked_mul(channels))
                    != Some(bytes.len())
            {
                return Err("The platform returned an invalid text glyph.".into());
            }
            self.cache_bytes += bytes.len();
            if self.cache_bytes > MAX_GLYPH_CACHE_BYTES {
                return Err("Too much text. Export a smaller selection.".into());
            }
            let bitmap = Arc::new(GlyphBitmap {
                x: ox,
                y: oy,
                w,
                h,
                bytes,
                color: params.is_emoji,
            });
            self.cache.insert(params, bitmap.clone());
            bitmap
        };
        let at = bitmap.at(x, y);
        Ok(at.intersect(mask).map(|visible| (bitmap, at, visible)))
    }
}

// GPUI's pinned glyph painter takes the nearest subpixel phase, with a
// halfway position assigned to the lower pixel. Use the same rule in crops
// (including negative positions for a glyph that straddles an edge).
fn quantize(value: f32, variants: u8) -> (i32, u8) {
    let whole = value.floor();
    let steps = (((value - whole) * f32::from(variants)) - 0.5).ceil() as u8;
    (
        (whole as i32).saturating_add(i32::from(steps / variants)),
        steps % variants,
    )
}

fn blend(
    tile: &mut Pixmap,
    area: PixelRect,
    glyph: &GlyphBitmap,
    at: PixelRect,
    visible: PixelRect,
    rgb: [u8; 3],
) {
    let stride = tile.width() as usize * 4;
    let target = tile.data_mut();
    for y in visible.top..visible.bottom {
        let offset = (y - area.top) as usize * stride;
        let row = (y - at.top) as usize * glyph.w as usize;
        for x in visible.left..visible.right {
            let source = row + (x - at.left) as usize;
            let (rgb, alpha) = if glyph.color {
                // Platform color glyphs, like Keel's decoded image sprites,
                // are supplied in straight-alpha BGRA.
                let p = &glyph.bytes[source * 4..source * 4 + 4];
                ([p[2], p[1], p[0]], p[3])
            } else {
                (rgb, glyph.bytes[source])
            };
            if alpha == 0 {
                continue;
            }
            let index = offset + (x - area.left) as usize * 4;
            let dst = &mut target[index..index + 4];
            let mix = |color: u8, old: u8| {
                ((u32::from(color) * u32::from(alpha)
                    + u32::from(old) * u32::from(255 - alpha)
                    + 127)
                    / 255) as u8
            };
            dst[0] = mix(rgb[0], dst[0]);
            dst[1] = mix(rgb[1], dst[1]);
            dst[2] = mix(rgb[2], dst[2]);
            dst[3] = mix(255, dst[3]);
        }
    }
}
