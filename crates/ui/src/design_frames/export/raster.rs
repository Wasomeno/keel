//! Render the selected subtree in design units, not the window or the current zoom.
//! The SVG here is private drawing data: the only text comes through XML escaping,
//! and the image resolver accepts only in-memory resources from this job.
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use keel_proto::design_frames::{PREVIEW_PNG_BYTES, PreviewArgs, PreviewCrop};
use serde_json::{Value, json};
use std::sync::Arc;

use gpui::{FontWeight, RenderImage, TextRun, TextSystem, WindowTextSystem, px};
use image::{ExtendedColorType, ImageEncoder};
use resvg::{tiny_skia, usvg};

use super::super::appearance::{TextAlignment, TextWeight};
use super::super::model::{Document, Id, Kind, Node, Resolved};
use super::super::viewport::{Rect, image_fit_rect};
use super::super::{SAMPLE_IMAGE, decode_board_image, render_image, valid_image_key, vp_rect};
use super::{FileExport, Format, Output, SaveDestination};
use crate::icons::HERO_BYTES;
use crate::style::SANS;

const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_BATCH_PIXELS: u64 = 256 * 1024 * 1024;

pub(super) fn dimensions(r: Rect, scale: u32) -> Result<(u32, u32), String> {
    let w = (r.w * scale as f32).ceil() as u32;
    let h = (r.h * scale as f32).ceil() as u32;
    if !(1..=16384).contains(&w)
        || !(1..=16384).contains(&h)
        || u64::from(w) * u64::from(h) > MAX_PIXELS
    {
        return Err("Export is limited to 16 megapixels and 16,384 px per side. Try a smaller frame or scale.".into());
    }
    Ok((w, h))
}

pub(super) fn export(
    doc: &Document,
    selected: &HashSet<Id>,
    images: &HashMap<String, Arc<RenderImage>>,
    fonts: Arc<TextSystem>,
    scale: u32,
    format: Format,
    destination: Option<&SaveDestination>,
) -> Result<Output, String> {
    let layers = doc.resolve();
    let nodes: HashMap<_, _> = doc.nodes.iter().map(|n| (n.id, n)).collect();
    let frames: Vec<_> = layers
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.hidden && selected.contains(&r.id) && nodes[&r.id].kind == Kind::Frame)
        .collect();
    let total_files = frames.len();
    if total_files == 0
        || (!matches!(destination, Some(SaveDestination::Folder(_))) && total_files != 1)
    {
        return Err("Select one visible frame for a single-file or clipboard export.".into());
    }

    let mut total_pixels = 0;
    for (_, frame) in &frames {
        let (w, h) = dimensions(vp_rect(frame.rect), scale)?;
        total_pixels += u64::from(w) * u64::from(h);
        if total_pixels > MAX_BATCH_PIXELS {
            return Err("Batch too large. Export fewer frames or use 1×.".into());
        }
    }

    // A separate layout cache avoids touching the live window's layout state.
    let shaper = WindowTextSystem::new(fonts);
    let mut assets = Assets::default();
    let mut last_file = None;
    for (done, &(index, root)) in frames.iter().enumerate() {
        let end = index
            + 1
            + layers[index + 1..]
                .iter()
                .take_while(|r| r.depth > root.depth)
                .count();
        let bytes = match render(
            &layers[index..end],
            &nodes,
            images,
            &mut assets,
            &shaper,
            scale,
            format,
        ) {
            Ok(bytes) => bytes,
            Err(error) => return export_failure(last_file, done, total_files, error),
        };
        let Some(destination) = destination else {
            return Ok(Output::Clipboard(gpui::Image::from_bytes(
                format.native(),
                bytes,
            )));
        };
        match destination.write(&nodes[&root.id].name, scale, format, &bytes) {
            Ok(path) => last_file = Some(path),
            Err(error) => return export_failure(last_file, done, total_files, error),
        }
    }
    let last_file = last_file.ok_or("No files were exported.")?;
    Ok(Output::Files(FileExport {
        saved: total_files,
        total: total_files,
        last_file,
        error: None,
    }))
}

fn export_failure(
    last_file: Option<std::path::PathBuf>,
    done: usize,
    total: usize,
    error: String,
) -> Result<Output, String> {
    if let Some(last_file) = last_file {
        Ok(Output::Files(FileExport {
            saved: done,
            total,
            last_file,
            error: Some(error),
        }))
    } else {
        Err(error)
    }
}

#[derive(Default)]
struct Assets {
    // Numeric hrefs are generated here. A board can never request a path or URL.
    by_key: HashMap<String, (usize, f32, f32)>,
    data: Vec<usvg::ImageKind>,
    bytes: usize,
    source_folder: Option<PathBuf>,
}

impl Assets {
    fn image(
        &mut self,
        key: &str,
        images: &HashMap<String, Arc<RenderImage>>,
    ) -> Result<(usize, f32, f32), String> {
        if let Some(hit) = self.by_key.get(key) {
            return Ok(*hit);
        }
        let (data, w, h) = if key == SAMPLE_IMAGE {
            // Use the full photo, not the editor's small display thumbnail.
            let (w, h) = image::ImageReader::with_format(
                std::io::Cursor::new(HERO_BYTES),
                image::ImageFormat::Jpeg,
            )
            .into_dimensions()
            .map_err(|e| e.to_string())?;
            (usvg::ImageKind::JPEG(Arc::new(HERO_BYTES.to_vec())), w, h)
        } else {
            // A preview can arrive while the editor is still decoding its
            // images. Reuse the cache when ready, otherwise read only the
            // expected file under this board's existing image directory.
            let loaded = if images.contains_key(key) {
                None
            } else if let Some(folder) = &self.source_folder
                && valid_image_key(key)
            {
                Some(render_image(decode_board_image(folder, key)?))
            } else {
                None
            };
            let image = images
                .get(key)
                .or(loaded.as_ref())
                .ok_or("An image is missing or still loading. Retry after it appears.")?;
            let size = image.size(0);
            let (w, h) = (size.width.0 as u32, size.height.0 as u32);
            let mut rgba = image
                .as_bytes(0)
                .ok_or("Image pixels are unavailable.")?
                .to_vec();
            // GPUI stores Keel's decoded images in BGRA order.
            for p in rgba.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
            let mut png = Vec::new();
            image::codecs::png::PngEncoder::new(&mut png)
                .write_image(&rgba, w, h, ExtendedColorType::Rgba8)
                .map_err(|e| e.to_string())?;
            self.bytes += png.len();
            if self.bytes > 64 * 1024 * 1024 {
                return Err("Too many image assets. Export a smaller selection.".into());
            }
            (usvg::ImageKind::PNG(Arc::new(png)), w, h)
        };
        let entry = (self.data.len(), w as f32, h as f32);
        self.data.push(data);
        self.by_key.insert(key.into(), entry);
        Ok(entry)
    }
}

fn render(
    layers: &[Resolved],
    nodes: &HashMap<Id, &Node>,
    images: &HashMap<String, Arc<RenderImage>>,
    assets: &mut Assets,
    shaper: &WindowTextSystem,
    scale: u32,
    format: Format,
) -> Result<Vec<u8>, String> {
    let root = vp_rect(layers[0].rect);
    let (w, h) = dimensions(root, scale)?;
    let view = Rect::new(0., 0., root.w, root.h);
    let target = RasterTarget {
        view,
        scale: scale as f32,
        w,
        h,
    };
    let tree = render_tree(layers, nodes, images, assets, shaper, target)?;
    encode(&tree, target, format)
}

#[derive(Clone, Copy)]
struct RasterTarget {
    /// Local to the exported root frame, in design units.
    view: Rect,
    scale: f32,
    w: u32,
    h: u32,
}

impl RasterTarget {
    fn preview(view: Rect, scale: f32, limit: u32) -> Self {
        let pixels = |length: f32| ((length * scale).ceil() as u32).clamp(1, limit);
        Self {
            view,
            scale,
            w: pixels(view.w),
            h: pixels(view.h),
        }
    }
}

fn render_tree(
    layers: &[Resolved],
    nodes: &HashMap<Id, &Node>,
    images: &HashMap<String, Arc<RenderImage>>,
    assets: &mut Assets,
    shaper: &WindowTextSystem,
    target: RasterTarget,
) -> Result<usvg::Tree, String> {
    let root = vp_rect(layers[0].rect);
    let RasterTarget { view, w, h, .. } = target;
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{}" height="{}">"#,
        root.w, root.h
    );
    let mut groups = Vec::<usize>::new();
    let mut i = 0;
    while i < layers.len() {
        let layer = layers[i];
        i += 1;
        while groups.last().is_some_and(|&depth| depth >= layer.depth) {
            groups.pop();
            svg.push_str("</g>");
        }
        let n = nodes[&layer.id];
        let mut r = vp_rect(layer.rect);
        r.x -= root.x;
        r.y -= root.y;
        let visible = r.intersect(view).is_some();
        if layer.hidden
            || n.appearance.opacity == 0.
            || (!visible && (n.kind != Kind::Frame || n.clip))
        {
            while i < layers.len() && layers[i].depth > layer.depth {
                i += 1;
            }
            continue;
        }
        let radius = n.appearance.radius.min(r.w.min(r.h) * 0.5);
        let rect = rect_attrs(r, radius);
        let clip = format!("c{}", n.id);
        let is_frame = n.kind == Kind::Frame;
        let clips = (is_frame && n.clip) || matches!(n.kind, Kind::Image | Kind::Text);
        // Bound the renderer's intermediate clipping buffers even on deep boards.
        if groups.len() >= 48
            || (groups.len() as u64 + 1) * (u64::from(w) * u64::from(h)) > 4 * MAX_PIXELS
            || svg.len() > 8 * 1024 * 1024
        {
            return Err("Frame too complex. Export a smaller section.".into());
        }
        if clips || n.appearance.stroke.is_some() {
            write!(svg, r#"<clipPath id="{clip}"><rect {rect}/></clipPath>"#).unwrap();
        }
        let opacity = n.appearance.opacity;
        if opacity < 1. {
            write!(svg, r#"<g opacity="{opacity}">"#).unwrap();
        }
        if n.kind == Kind::Text {
            write!(svg, r#"<g clip-path="url(#{clip})">"#).unwrap();
            draw_text(&mut svg, shaper, n, r)?;
            svg.push_str("</g>");
        } else if visible {
            write!(svg, r##"<rect {rect} fill="#{:06x}"/>"##, n.fill).unwrap();
            if n.kind == Kind::Image {
                let (index, sw, sh) = assets.image(&n.image, images)?;
                let fit = image_fit_rect(r, sw, sh, n.appearance).ok_or("Invalid image size.")?;
                write!(svg, r#"<g clip-path="url(#{clip})"><image xlink:href="{index}" x="{}" y="{}" width="{}" height="{}" preserveAspectRatio="none"/></g>"#,
                    fit.x, fit.y, fit.w, fit.h).unwrap();
            }
            if let Some(stroke) = n.appearance.stroke {
                // GPUI strokes are inset. Clip the outside half of a double stroke.
                let width = (stroke.width * 2.).min(r.w.min(r.h));
                write!(svg, r##"<rect {rect} fill="none" stroke="#{:06x}" stroke-width="{width}" clip-path="url(#{clip})"/>"##, stroke.color).unwrap();
            }
        }
        if is_frame {
            if opacity < 1. {
                groups.push(layer.depth);
            }
            if n.clip && (layer.id != layers[0].id || radius > 0.) {
                write!(svg, r#"<g clip-path="url(#{clip})">"#).unwrap();
                groups.push(layer.depth);
            }
        } else if opacity < 1. {
            svg.push_str("</g>");
        }
    }
    for _ in groups {
        svg.push_str("</g>");
    }
    svg.push_str("</svg>");
    let options = usvg::Options {
        fontdb: crate::mermaid::FONTS.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|key, _| assets.data.get(key.parse::<usize>().ok()?).cloned()),
        },
        ..Default::default()
    };
    usvg::Tree::from_str(&svg, &options).map_err(|e| format!("Could not render frame: {e}"))
}

fn encode(tree: &usvg::Tree, target: RasterTarget, format: Format) -> Result<Vec<u8>, String> {
    let RasterTarget { view, scale, w, h } = target;
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("Invalid export size.")?;
    if format == Format::Jpeg {
        pixmap.fill(tiny_skia::Color::WHITE);
    }
    let transform = tiny_skia::Transform::from_scale(scale, scale).pre_translate(-view.x, -view.y);
    resvg::render(tree, transform, &mut pixmap.as_mut());
    match format {
        // tiny-skia demultiplies RGBA before PNG encoding.
        Format::Png => pixmap.encode_png().map_err(|e| e.to_string()),
        Format::Jpeg => {
            let rgb = image::RgbaImage::from_raw(w, h, pixmap.take()).ok_or("Invalid pixels.")?;
            let rgb = image::DynamicImage::ImageRgba8(rgb).into_rgb8();
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 92)
                .encode(&rgb, w, h, ExtendedColorType::Rgb8)
                .map_err(|e| e.to_string())?;
            Ok(bytes)
        }
    }
}

pub(in crate::design_frames) fn preview(
    doc: &Document,
    args: PreviewArgs,
    images: &HashMap<String, Arc<RenderImage>>,
    source_folder: &Path,
    fonts: Arc<TextSystem>,
) -> Result<Value, String> {
    args.validate()?;
    let root = doc
        .node(args.frame_id)
        .filter(|n| n.kind == Kind::Frame && n.parent.is_none() && !n.hidden)
        .ok_or_else(|| format!("Visible top-level frame {} was not found.", args.frame_id))?;
    let resolved = doc.resolve();
    let at = resolved
        .iter()
        .position(|r| r.id == root.id)
        .ok_or("Frame geometry could not be resolved.")?;
    let root_geometry = resolved[at];
    let board = root_geometry.rect;
    if ![board.x, board.y, board.w, board.h]
        .into_iter()
        .all(f32::is_finite)
        || board.w < 1.
        || board.h < 1.
    {
        return Err("Cannot preview this frame's geometry.".into());
    }
    let crop = args.crop.unwrap_or(PreviewCrop {
        x: 0.,
        y: 0.,
        width: board.w,
        height: board.h,
    });
    // f64 checks keep a tiny off-frame sliver from rounding back into bounds.
    if f64::from(crop.x) + f64::from(crop.width) > f64::from(board.w)
        || f64::from(crop.y) + f64::from(crop.height) > f64::from(board.h)
    {
        return Err("Preview crop must be fully inside the frame.".into());
    }
    let end = at
        + 1
        + resolved[at + 1..]
            .iter()
            .take_while(|r| r.depth > 0)
            .count();
    let layers = &resolved[at..end];
    let layer_count = layers[1..].iter().filter(|r| !r.hidden).count();
    let nodes = doc.nodes.iter().map(|n| (n.id, n)).collect();
    let view = Rect::new(crop.x, crop.y, crop.width, crop.height);
    let limit = args.side();
    let initial_scale = (limit as f32 / view.w.max(view.h)).min(1.);
    let mut target = RasterTarget::preview(view, initial_scale, limit);
    let mut assets = Assets {
        source_folder: Some(source_folder.to_owned()),
        ..Default::default()
    };
    let shaper = WindowTextSystem::new(fonts);
    let tree = render_tree(layers, &nodes, images, &mut assets, &shaper, target)?;
    let mut bytes = encode(&tree, target, Format::Png)?;
    // Compact photographic PNGs by reducing pixel dimensions, never by
    // advertising JPEG bytes as PNG or sending base64 beyond the RPC frame cap.
    for _ in 0..6 {
        if bytes.len() <= PREVIEW_PNG_BYTES {
            break;
        }
        target = RasterTarget::preview(view, target.scale * 0.73, limit);
        bytes = encode(&tree, target, Format::Png)?;
    }
    if bytes.len() > PREVIEW_PNG_BYTES {
        return Err("Preview exceeds the image budget; request a smaller crop.".into());
    }

    let mut result = super::super::agent::summary(root, root_geometry, layer_count);
    result["crop"] = json!(crop);
    result["region"] = json!(if args.crop.is_some() { "crop" } else { "frame" });
    result["image_width"] = json!(target.w);
    result["image_height"] = json!(target.h);
    result["render_scale"] = json!(target.scale);
    result["downsampled"] = json!(target.scale < 1.);
    result["image_mime"] = json!("image/png");
    result["image_base64"] = json!(base64::engine::general_purpose::STANDARD.encode(bytes));
    Ok(result)
}

fn rect_attrs(r: Rect, radius: f32) -> String {
    format!(
        r#"x="{}" y="{}" width="{}" height="{}" rx="{radius}""#,
        r.x, r.y, r.w, r.h
    )
}

// Match the viewport's GPUI wrapping, explicit line breaks, weight, baseline and
// 1.25× line height. Fontdb resolves the platform sans face for vector outlines.
fn draw_text(svg: &mut String, shaper: &WindowTextSystem, n: &Node, r: Rect) -> Result<(), String> {
    if n.text.is_empty() {
        return Ok(());
    }
    if n.text.len() > 256 * 1024 || n.font_size > 16384. {
        return Err("Text is too large to export.".into());
    }
    let mut font = gpui::font(SANS);
    let (weight, value) = match n.appearance.text_weight {
        TextWeight::Regular => (FontWeight::NORMAL, 400),
        TextWeight::Semibold => (FontWeight::SEMIBOLD, 600),
        TextWeight::Bold => (FontWeight::BOLD, 700),
    };
    font.weight = weight;
    let size = n.font_size;
    let step = size * 1.25;
    let max_lines = ((r.h / step).ceil() as usize).max(1);
    let run = TextRun {
        len: n.text.len(),
        font,
        color: gpui::rgb(n.fill).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let lines = shaper
        .shape_text(
            n.text.clone().into(),
            px(size),
            &[run],
            Some(px(r.w)),
            Some(max_lines),
        )
        .map_err(|e| e.to_string())?;
    let (x, anchor) = match n.appearance.text_align {
        TextAlignment::Left => (r.x, "start"),
        TextAlignment::Center => (r.x + r.w * 0.5, "middle"),
        TextAlignment::Right => (r.x + r.w, "end"),
    };
    let mut row = 0;
    for line in lines {
        let baseline = (step + f32::from(line.ascent()) - f32::from(line.descent())) * 0.5;
        let mut start = 0;
        let breaks = line
            .wrap_boundaries()
            .iter()
            .map(|b| line.runs()[b.run_ix].glyphs[b.glyph_ix].index)
            .chain(std::iter::once(line.text.len()));
        for end in breaks {
            if row >= max_lines {
                return Ok(());
            }
            let part = line
                .text
                .get(start..end)
                .ok_or("Could not map a text line for export.")?;
            let y = r.y + row as f32 * step + baseline;
            write!(svg, r##"<text xml:space="preserve" x="{x}" y="{y}" text-anchor="{anchor}" font-family="'SF Pro', '.AppleSystemUIFont', 'Helvetica Neue', 'Segoe UI', 'DejaVu Sans', Arial, sans-serif" font-weight="{value}" font-size="{size}" fill="#{:06x}">"##, n.fill).unwrap();
            for ch in part.chars() {
                match ch {
                    '&' => svg.push_str("&amp;"),
                    '<' => svg.push_str("&lt;"),
                    '>' => svg.push_str("&gt;"),
                    c if c.is_control() => svg.push(' '),
                    c => svg.push(c),
                }
            }
            svg.push_str("</text>");
            row += 1;
            start = end;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::super::super::model::Rect as DocumentRect;
    use super::*;

    fn fonts() -> Arc<TextSystem> {
        Arc::new(TextSystem::new(Arc::new(gpui::NoopTextSystem::new())))
    }

    #[test]
    fn preview_has_real_text_and_frame_local_crop_without_neighbor_pixels() {
        let mut doc = Document::default();
        let root = doc.add(
            Kind::Frame,
            None,
            DocumentRect::new(-170., 190., 600., 400.),
        );
        let neighbor = doc.add(Kind::Rect, None, DocumentRect::new(-170., 190., 600., 400.));
        doc.node_mut(neighbor).unwrap().fill = 0xff00ff;
        let panel = doc.add(
            Kind::Rect,
            Some(root),
            DocumentRect::new(180., 130., 200., 150.),
        );
        doc.node_mut(panel).unwrap().fill = 0xccead8;
        let hidden = doc.add(
            Kind::Rect,
            Some(root),
            DocumentRect::new(190., 150., 120., 50.),
        );
        doc.node_mut(hidden).unwrap().hidden = true;
        doc.node_mut(hidden).unwrap().fill = 0xff00ff;
        let text = doc.add(
            Kind::Text,
            Some(root),
            DocumentRect::new(205., 162., 170., 60.),
        );
        let label = doc.node_mut(text).unwrap();
        label.text = "VISIBLE".into();
        label.font_size = 27.;
        label.fill = 0x14352d;
        let verify = |crop| {
            let args = PreviewArgs {
                frame_id: root,
                crop,
                max_side: Some(256),
            };
            preview(
                &doc,
                args,
                &HashMap::new(),
                Path::new("/no-preview-assets"),
                fonts(),
            )
            .unwrap()
        };
        let decode = |r: &Value| {
            let png = base64::engine::general_purpose::STANDARD
                .decode(r["image_base64"].as_str().unwrap())
                .unwrap();
            assert!(png.len() <= PREVIEW_PNG_BYTES);
            image::load_from_memory(&png).unwrap().into_rgb8()
        };

        let overview = verify(None);
        assert_eq!(overview["region"], "frame");
        assert_eq!(overview["downsampled"], true);
        assert_eq!(overview["frame"]["x"], -170.);
        assert_eq!(overview["crop"]["height"], 400.);
        assert_eq!(decode(&overview).dimensions(), (256, 171));

        let crop = PreviewCrop {
            x: 180.,
            y: 130.,
            width: 200.,
            height: 150.,
        };
        let detail = verify(Some(crop));
        assert_eq!(detail["region"], "crop");
        assert_eq!(detail["render_scale"], 1.);
        assert_eq!(detail["downsampled"], false);
        let pixels = decode(&detail);
        assert_eq!(pixels.dimensions(), (200, 150));
        assert_eq!(pixels.get_pixel(0, 0).0, [204, 234, 216]);
        assert!(
            pixels.pixels().any(|p| p[0] < 75 && p[1] < 95),
            "shaped text must rasterize"
        );
        assert!(
            !pixels.pixels().any(|p| p.0 == [255, 0, 255]),
            "hidden or unrelated art leaked"
        );
        assert!(
            preview(
                &doc,
                PreviewArgs {
                    frame_id: root,
                    crop: Some(PreviewCrop { x: 512., ..crop }),
                    max_side: None
                },
                &HashMap::new(),
                Path::new("/no-preview-assets"),
                fonts()
            )
            .is_err()
        );
    }

    #[test]
    fn high_entropy_preview_shrinks_before_base64_and_exact_crop_metadata_survives() {
        let mut doc = Document::default();
        let root = doc.add(Kind::Frame, None, DocumentRect::new(0., 0., 768., 768.));
        let image_node = doc.add(
            Kind::Image,
            Some(root),
            DocumentRect::new(0., 0., 768., 768.),
        );
        doc.node_mut(image_node).unwrap().image = "noise".into();
        let mut state = 0xf986_6799u32;
        let raster = image::RgbaImage::from_fn(768, 768, |_, _| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            image::Rgba([state as u8, (state >> 8) as u8, (state >> 16) as u8, 255])
        });
        let cached = HashMap::from([("noise".into(), render_image(raster))]);
        let preview = preview(
            &doc,
            PreviewArgs {
                frame_id: root,
                crop: None,
                max_side: None,
            },
            &cached,
            Path::new("/no-preview-assets"),
            fonts(),
        )
        .unwrap();
        assert_eq!(preview["crop"]["width"], 768.);
        assert_eq!(preview["downsampled"], true);
        let data = preview["image_base64"].as_str().unwrap();
        assert!(data.len() <= keel_proto::design_frames::PREVIEW_BASE64_BYTES);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        assert!(bytes.len() <= PREVIEW_PNG_BYTES);
        let png = image::load_from_memory(&bytes).unwrap();
        assert_eq!(
            u64::from(png.width()),
            preview["image_width"].as_u64().unwrap()
        );
        assert!(png.width() < 768);
    }

    #[test]
    fn png_and_jpeg_preserve_photo_text_scale_and_clipping() {
        let mut doc = Document::default();
        let root = doc.add(Kind::Frame, None, DocumentRect::new(-125., 45., 128., 80.));
        let frame = doc.node_mut(root).unwrap();
        frame.appearance.opacity = 0.5;
        frame.appearance.radius = 12.;
        frame.fill = 0xffffff;
        let photo = doc.add(Kind::Image, Some(root), DocumentRect::new(8., 8., 40., 20.));
        doc.node_mut(photo).unwrap().image = "asset".into();
        let text = doc.add(
            Kind::Text,
            Some(root),
            DocumentRect::new(8., 32., 112., 40.),
        );
        let label = doc.node_mut(text).unwrap();
        label.fill = 0x000000;
        label.font_size = 14.;
        label.text = "A & <B>\nFieldwork".into();
        let clip = doc.add(
            Kind::Frame,
            Some(root),
            DocumentRect::new(56., 8., 20., 20.),
        );
        let child = doc.add(Kind::Rect, Some(clip), DocumentRect::new(8., 0., 40., 20.));
        doc.node_mut(child).unwrap().fill = 0x00ff00;
        let hidden = doc.add(Kind::Rect, Some(root), DocumentRect::new(0., 0., 128., 80.));
        doc.node_mut(hidden).unwrap().hidden = true;
        doc.add(Kind::Frame, None, DocumentRect::new(-125., 45., 128., 80.));
        let source = image::RgbaImage::from_pixel(2, 1, image::Rgba([11, 33, 235, 255]));
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(source)]));
        let assets = HashMap::from([("asset".to_string(), image)]);
        for scale in [1, 2] {
            for format in [Format::Png, Format::Jpeg] {
                let output = export(
                    &doc,
                    &HashSet::from([root]),
                    &assets,
                    fonts(),
                    scale,
                    format,
                    None,
                )
                .unwrap();
                let Output::Clipboard(image) = output else {
                    panic!("expected image")
                };
                assert_eq!(image.format, format.native());
                let bytes = &image.bytes;
                match format {
                    Format::Png => assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n")),
                    Format::Jpeg => assert!(bytes.starts_with(b"\xff\xd8\xff")),
                }
                let pixels = image::load_from_memory(bytes).unwrap().into_rgba8();
                assert_eq!(pixels.dimensions(), (128 * scale, 80 * scale));
                let at = |x: u32, y: u32| pixels.get_pixel(x * scale, y * scale).0;
                if format == Format::Png {
                    assert_eq!(at(0, 0)[3], 0);
                    let [r, g, b, a] = at(20, 18);
                    assert!(
                        r > 230 && g < 40 && b < 15 && (126..=129).contains(&a),
                        "{r} {g} {b} {a}"
                    );
                    assert!(at(70, 18)[0] < 5 && at(70, 18)[1] > 250);
                    assert!(at(80, 18)[0] > 250);
                } else {
                    assert!(at(0, 0).iter().all(|v| *v > 240));
                    assert!(at(20, 18)[0] > at(20, 18)[2] + 60);
                }
                assert!(
                    (32..69).any(|y| (10..90).any(|x| at(x, y)[0] < 220)),
                    "missing text"
                );
            }
        }
    }

    #[test]
    fn sample_export_uses_real_photo_and_excludes_neighbors() {
        let doc = Document::sample();
        let output = export(
            &doc,
            &HashSet::from([doc.nodes[0].id]),
            &HashMap::new(),
            fonts(),
            1,
            Format::Png,
            None,
        )
        .unwrap();
        let Output::Clipboard(image) = output else {
            panic!("expected PNG")
        };
        let data = image::load_from_memory(&image.bytes).unwrap().into_rgb8();
        assert_eq!(data.dimensions(), (1440, 960));
        assert_ne!(data.get_pixel(140, 225), data.get_pixel(790, 335));
        assert_eq!(data.get_pixel(5, 5).0, [242, 242, 238]);
    }

    #[test]
    fn invalid_size_and_unavailable_assets_are_not_silently_exported() {
        assert!(dimensions(Rect::new(0., 0., 4096., 4096.), 2).is_err());
        assert!(dimensions(Rect::new(0., 0., f32::INFINITY, 8.), 1).is_err());
        assert!(dimensions(Rect::new(0., 0., 17000., 8.), 1).is_err());
        let mut doc = Document::default();
        let root = doc.add(Kind::Frame, None, DocumentRect::new(0., 0., 100., 100.));
        doc.add(Kind::Image, Some(root), DocumentRect::new(8., 8., 40., 20.));
        assert!(
            export(
                &doc,
                &HashSet::from([root]),
                &HashMap::new(),
                fonts(),
                1,
                Format::Png,
                None
            )
            .is_err()
        );
    }
}
