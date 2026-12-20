//! Render the selected subtree in design units, not the window or the current zoom.
//! The SVG here contains drawing data only. Text is rasterized from GPUI glyphs;
//! the image resolver accepts only in-memory resources from this job.
mod glyphs;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use keel_proto::design_frames::{PREVIEW_PNG_BYTES, PreviewArgs, PreviewCrop};
use serde_json::{Value, json};
use std::sync::Arc;

use gpui::{PlatformTextSystem, RenderImage, WindowTextSystem};
use image::{ExtendedColorType, ImageEncoder};
use resvg::{tiny_skia, usvg};

use super::super::model::{Document, Id, Kind, Node, Resolved};
use super::super::viewport::{Rect, image_fit_rect};
use super::super::{SAMPLE_IMAGE, decode_board_image, render_image, valid_image_key, vp_rect};
use super::{ExportFonts, FileExport, Format, Output, SaveDestination};
use crate::icons::HERO_BYTES;

const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_BATCH_PIXELS: u64 = 256 * 1024 * 1024;
const MAX_TEXT_TILE_BYTES: usize = 32 * 1024 * 1024;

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
    fonts: ExportFonts,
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
    let shaper = WindowTextSystem::new(fonts.text);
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
            fonts.platform.as_ref(),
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
    platform: &dyn PlatformTextSystem,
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
    let tree = render_tree(layers, nodes, images, assets, shaper, platform, target)?;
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
    platform: &dyn PlatformTextSystem,
    target: RasterTarget,
) -> Result<usvg::Tree, String> {
    let root = vp_rect(layers[0].rect);
    let RasterTarget { view, w, h, .. } = target;
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{}" height="{}">"#,
        root.w, root.h
    );
    let mut text_images = Vec::new();
    let mut text_bytes = 0;
    let mut glyphs = glyphs::GlyphRaster::new(shaper, platform, target);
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
            if let Some(tile) = glyphs.layer(n, r)? {
                text_bytes += tile.png.len();
                if text_bytes > MAX_TEXT_TILE_BYTES {
                    return Err("Too much text. Export a smaller selection.".into());
                }
                let index = text_images.len();
                text_images.push(usvg::ImageKind::PNG(Arc::new(tile.png)));
                let Rect { x, y, w, h } = tile.rect;
                // Pre-rasterized tiles already match the output pixel grid.
                write!(svg, r#"<g clip-path="url(#{clip})"><image xlink:href="t{index}" x="{x}" y="{y}" width="{w}" height="{h}" preserveAspectRatio="none" image-rendering="optimizeSpeed"/></g>"#).unwrap();
            }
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
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|key, _| {
                if let Some(index) = key.strip_prefix('t') {
                    text_images.get(index.parse::<usize>().ok()?).cloned()
                } else {
                    assets.data.get(key.parse::<usize>().ok()?).cloned()
                }
            }),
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
    fonts: ExportFonts,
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
    let shaper = WindowTextSystem::new(fonts.text);
    let mut render_png = |target| {
        let tree = render_tree(
            layers,
            &nodes,
            images,
            &mut assets,
            &shaper,
            fonts.platform.as_ref(),
            target,
        )?;
        encode(&tree, target, Format::Png)
    };
    let mut bytes = render_png(target)?;
    // Compact photographic PNGs by reducing pixel dimensions, never by
    // advertising JPEG bytes as PNG or sending base64 beyond the RPC frame cap.
    for _ in 0..6 {
        if bytes.len() <= PREVIEW_PNG_BYTES {
            break;
        }
        target = RasterTarget::preview(view, target.scale * 0.73, limit);
        bytes = render_png(target)?;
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

#[cfg(test)]
mod tests {
    use super::super::super::model::Rect as DocumentRect;
    use super::*;

    fn fonts() -> ExportFonts {
        #[cfg(target_os = "macos")]
        let platform = Arc::new(gpui_apple::AppleTextSystem::new()) as Arc<dyn PlatformTextSystem>;
        #[cfg(not(target_os = "macos"))]
        let platform = Arc::new(gpui::NoopTextSystem::new()) as Arc<dyn PlatformTextSystem>;
        let text = Arc::new(gpui::TextSystem::new(platform.clone()));
        // These tests bypass app startup, where style::load_fonts registers Geist.
        #[cfg(target_os = "macos")]
        text.add_fonts(vec![
            std::borrow::Cow::Borrowed(include_bytes!("../../../assets/fonts/Geist-Regular.ttf")),
            std::borrow::Cow::Borrowed(include_bytes!("../../../assets/fonts/Geist-SemiBold.ttf")),
            std::borrow::Cow::Borrowed(include_bytes!("../../../assets/fonts/Geist-Bold.ttf")),
        ])
        .expect("register bundled export fonts");
        ExportFonts { text, platform }
    }

    #[cfg(target_os = "macos")]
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

    #[cfg(target_os = "macos")]
    #[test]
    fn export_preserves_native_weights_shaping_and_crop_pixels() {
        use crate::design_frames::appearance::{TextAlignment, TextWeight};

        let mut doc = Document::default();
        let root = doc.add(Kind::Frame, None, DocumentRect::new(-90., 120., 296., 272.));
        doc.node_mut(root).unwrap().fill = 0xffffff;
        let text = "WiWi Fieldnote Café";
        for (i, weight) in [TextWeight::Regular, TextWeight::Semibold, TextWeight::Bold]
            .into_iter()
            .enumerate()
        {
            let id = doc.add(
                Kind::Text,
                Some(root),
                DocumentRect::new(19.25, 7. + 46. * i as f32, 254., 44.),
            );
            let n = doc.node_mut(id).unwrap();
            n.text = text.into();
            n.font_size = 25.;
            n.fill = 0x101010;
            n.appearance.text_weight = weight;
        }
        let multiline = doc.add(
            Kind::Text,
            Some(root),
            DocumentRect::new(20., 148., 232., 114.),
        );
        let n = doc.node_mut(multiline).unwrap();
        // Explicit break, a second line that wraps, fallback glyphs, emoji,
        // and a fractional baseline share one native render path.
        n.text = "Café 🌿 ﬁ\u{0301} — 好\nWide words that wrap in this native text box".into();
        n.font_size = 21.;
        n.fill = 0x101010;
        n.appearance.text_align = TextAlignment::Center;
        let images = HashMap::new();
        let clipboard = |scale| {
            let Output::Clipboard(image) = export(
                &doc,
                &HashSet::from([root]),
                &images,
                fonts(),
                scale,
                Format::Png,
                None,
            )
            .unwrap() else {
                panic!("expected PNG");
            };
            image::load_from_memory(&image.bytes).unwrap().into_rgba8()
        };
        for scale in [1, 2] {
            let pixels = clipboard(scale);
            assert_eq!(pixels.dimensions(), (296 * scale, 272 * scale));
            let ink = |top: u32| -> u64 {
                (top * scale..(top + 43) * scale)
                    .flat_map(|y| (0..pixels.width()).map(move |x| (x, y)))
                    .map(|(x, y)| u64::from(255 - pixels.get_pixel(x, y)[0]))
                    .sum()
            };
            assert!(ink(7) > 10000);
            assert!(ink(53) > ink(7), "semibold must have more ink than regular");
            assert!(ink(99) > ink(53), "bold must have more ink than semibold");
            assert!(
                (148 * scale..185 * scale).any(|y| (20 * scale..252 * scale).any(|x| {
                    let [r, g, b, _] = pixels.get_pixel(x, y).0;
                    g > r.saturating_add(30) && g > b.saturating_add(10)
                })),
                "emoji fallback should keep its native color"
            );
            for top in [180, 208] {
                assert!(
                    (top * scale..(top + 25) * scale).any(|y| {
                        (20 * scale..252 * scale).any(|x| pixels.get_pixel(x, y)[0] < 110)
                    }),
                    "both explicit and automatic wrapped rows are visible"
                );
            }
            assert!(
                (148 * scale..262 * scale)
                    .all(|y| { (0..19 * scale).all(|x| pixels.get_pixel(x, y)[0] == 255) }),
                "text may not escape its clip"
            );
        }

        let crop = PreviewCrop {
            x: 28.,
            y: 47.,
            width: 212.,
            height: 174.,
        };
        let preview = preview(
            &doc,
            PreviewArgs {
                frame_id: root,
                crop: Some(crop),
                max_side: None,
            },
            &images,
            Path::new("/no-preview-assets"),
            fonts(),
        )
        .unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(preview["image_base64"].as_str().unwrap())
            .unwrap();
        let actual = image::load_from_memory(&bytes).unwrap().into_rgba8();
        let full = clipboard(1);
        let expected = image::imageops::crop_imm(&full, 28, 47, 212, 174).to_image();
        assert_eq!(
            actual, expected,
            "integer crop must match the clipboard PNG's pixels"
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
                #[cfg(target_os = "macos")]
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
