use crate::view::tooltip::TooltipExt;
use super::*;
use crate::view::chat_timeline::{pdf_rail_capacity, pdf_rail_width, pdf_timeline};
use gpui::{Pixels, Point, RenderImage, ScrollEvent, ScrollHandle, Task, point};
use std::{
    cell::Cell,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

#[cfg(target_os = "macos")]
mod docx;
#[cfg(target_os = "macos")]
mod native;

#[cfg(not(target_os = "macos"))]
mod native {
    use super::{PageImage, PageSize, Path};

    pub(super) fn page_sizes(_: &Path) -> Result<Vec<PageSize>, String> {
        Err("PDF previews are available on macOS.".into())
    }

    pub(super) fn rasterize(_: &Path, _: usize, _: u32) -> PageImage {
        Err("PDF previews are available on macOS.".into())
    }
}

type PageSize = (f32, f32);
type PageImage = Result<Arc<RenderImage>, String>;

pub(super) struct Document {
    source: PathBuf,
    #[cfg(target_os = "macos")]
    _workspace: Option<docx::Workspace>,
    metrics: Arc<PageMetrics>,
}

impl Document {
    fn open(source: PathBuf) -> Result<Self, String> {
        let sizes = native::page_sizes(&source)?;
        Ok(Self {
            source,
            metrics: Arc::new(PageMetrics::new(sizes)),
            #[cfg(target_os = "macos")]
            _workspace: None,
        })
    }

    #[cfg(target_os = "macos")]
    pub(super) fn from_docx(source: &Path) -> Option<Self> {
        let (pdf, workspace) = docx::convert(source).ok()?;
        let mut document = Self::open(pdf).ok()?;
        document._workspace = Some(workspace);
        Some(document)
    }
}

struct PageMetrics {
    pages: Vec<PageGeometry>,
    widest: f32,
    tallest: f32,
}

struct PageGeometry {
    size: PageSize,
    preceding_height: f32,
    index: usize,
}

impl PageMetrics {
    fn new(sizes: Vec<PageSize>) -> Self {
        let (mut widest, mut tallest, mut height) = (1_f32, 1_f32, 0.);
        let pages = sizes
            .into_iter()
            .enumerate()
            .map(|(index, (w, h))| {
                widest = widest.max(w);
                tallest = tallest.max(h);
                let preceding_height = height;
                height += h;
                PageGeometry {
                    size: (w, h),
                    preceding_height,
                    index,
                }
            })
            .collect();
        Self {
            pages,
            widest,
            tallest,
        }
    }
}

struct Raster {
    extent: u32,
    image: PageImage,
}

struct PagePlacement {
    top: f32,
    width: f32,
    height: f32,
}

impl PagePlacement {
    fn raster_extent(&self, scale_factor: f32) -> u32 {
        let physical = (self.width.max(self.height) * scale_factor).ceil();
        (physical.clamp(256., 2048.) as u32).next_power_of_two()
    }
}

/// Fixed page positions let the scroll surface exist before any page raster arrives.
struct Layout {
    metrics: Arc<PageMetrics>,
    viewport: (f32, f32),
    zoom: Option<f32>,
    scale: f32,
    top_inset: f32,
    leading: f32,
    gap: f32,
    width: f32,
    height: f32,
}

impl Layout {
    fn fit_scale(metrics: &PageMetrics, (width, height): (f32, f32), side_inset: f32) -> f32 {
        let top_inset = f32::from(zpx(18.)).min(height * 0.25);
        ((width - 2. * side_inset).max(1.) / metrics.widest)
            .min((height - 2. * top_inset).max(1.) / metrics.tallest)
            .min(2.)
    }

    fn new(
        metrics: Arc<PageMetrics>,
        viewport: (f32, f32),
        zoom: Option<f32>,
        side_inset: f32,
    ) -> Self {
        let (vw, vh) = viewport;
        let top_inset = f32::from(zpx(18.)).min(vh * 0.25);
        let gap = f32::from(zpx(18.));
        let scale = zoom.unwrap_or_else(|| Self::fit_scale(&metrics, viewport, side_inset));
        let leading = if metrics.pages.len() == 1 {
            top_inset.max((vh - metrics.tallest * scale) * 0.5)
        } else {
            top_inset
        };
        let width = vw.max(metrics.widest * scale + 2. * side_inset);
        let mut layout = Self {
            metrics,
            viewport,
            zoom,
            scale,
            top_inset,
            leading,
            gap,
            width,
            height: vh,
        };
        let last = layout.page(layout.metrics.pages.len() - 1);
        layout.height = if layout.metrics.pages.len() == 1 {
            (last.top + last.height + top_inset).max(vh)
        } else {
            // Give the final sheet the same top-aligned jump as every other sheet.
            last.top + (last.height + top_inset).max(vh - top_inset)
        };
        layout
    }

    fn page_top(&self, page: &PageGeometry) -> f32 {
        self.leading + page.preceding_height * self.scale + page.index as f32 * self.gap
    }

    fn page(&self, index: usize) -> PagePlacement {
        let page = &self.metrics.pages[index];
        PagePlacement {
            top: self.page_top(page),
            width: page.size.0 * self.scale,
            height: page.size.1 * self.scale,
        }
    }

    fn visible(&self, scroll_y: f32) -> Range<usize> {
        let start = self
            .metrics
            .pages
            .partition_point(|page| self.page_top(page) + page.size.1 * self.scale <= scroll_y);
        let end = self
            .metrics
            .pages
            .partition_point(|page| self.page_top(page) < scroll_y + self.viewport.1);
        start..end
    }

    fn reading_position(&self, scroll_y: f32) -> (usize, f32) {
        let line = scroll_y + self.top_inset;
        let next = self
            .metrics
            .pages
            .partition_point(|page| self.page_top(page) <= line);
        let previous = next.saturating_sub(1);
        let previous_page = self.page(previous);
        let bottom = previous_page.top + previous_page.height;
        // In the gap between pages, switch at the midpoint of the gap.
        let index = if self
            .metrics
            .pages
            .get(next)
            .is_some_and(|page| self.page_top(page) - line < line - bottom)
        {
            next
        } else {
            previous
        };
        let page = self.page(index);
        (index, ((line - page.top) / page.height).clamp(0., 1.))
    }

    fn offset_for(&self, index: usize, fraction: f32, horizontal: Pixels) -> Point<Pixels> {
        let page = self.page(index);
        let y = (page.top + page.height * fraction - self.top_inset)
            .clamp(0., (self.height - self.viewport.1).max(0.));
        point(horizontal, -px(y))
    }
}

pub(super) struct Preview {
    path: String,
    document: Load<Document>,
    pages: HashMap<usize, Raster>,
    layout: Option<Layout>,
    zoom: Option<f32>,
    area: Rc<Cell<StageMeasurement>>,
    scroll: ScrollHandle,
    rail_start: f32,
    active_page: usize,
    task: Option<Task<()>>,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct StageMeasurement {
    offered_width: f32,
    size: (f32, f32),
    scroll_y: f32,
}

impl Preview {
    fn new(path: &str) -> Self {
        Self {
            path: path.into(),
            document: Load::Loading,
            pages: HashMap::new(),
            layout: None,
            zoom: None,
            area: Rc::default(),
            scroll: ScrollHandle::new(),
            rail_start: 0.,
            active_page: 0,
            task: None,
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn paginated(path: &str, document: Document) -> Self {
        let mut preview = Self::new(path);
        preview.document = Load::Ready(document);
        preview
    }

    pub(super) fn is_docx(&self) -> bool {
        Path::new(&self.path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("docx"))
    }

    pub(super) fn into_images(self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.pages.into_values().filter_map(|page| page.image.ok())
    }

    fn jump_to(&self, index: usize) {
        if let Some(layout) = &self.layout
            && index < layout.metrics.pages.len()
        {
            self.scroll
                .set_offset(layout.offset_for(index, 0., self.scroll.offset().x));
        }
    }

    fn update_layout(&mut self, viewport: (f32, f32), side_inset: f32, animated_fit: Option<f32>) {
        let zoom = self.zoom.or(animated_fit);
        if self
            .layout
            .as_ref()
            .is_some_and(|l| l.viewport == viewport && l.zoom == zoom)
        {
            return;
        }
        let Load::Ready(doc) = &self.document else {
            return;
        };
        let old_offset = self.scroll.offset();
        let (page, fraction) = self
            .layout
            .as_ref()
            .map_or((0, 0.), |l| l.reading_position(f32::from(-old_offset.y)));
        let layout = Layout::new(doc.metrics.clone(), viewport, zoom, side_inset);
        if doc.metrics.pages.len() == 1 && self.zoom.is_none() {
            self.scroll.set_offset(point(px(0.), px(0.)));
            self.layout = Some(layout);
            return;
        }
        // Preserve the point in the document under the viewport's center.
        let center = self.layout.as_ref().map_or(0., |old| {
            (f32::from(-old_offset.x) + (old.viewport.0 - old.width) * 0.5) * layout.scale
                / old.scale
        });
        let horizontal_range = (layout.width - layout.viewport.0).max(0.);
        let horizontal = -px((horizontal_range * 0.5 + center).clamp(0., horizontal_range));
        self.scroll
            .set_offset(layout.offset_for(page, fraction, horizontal));
        self.layout = Some(layout);
    }

    fn retain_pages(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<KeelWindow>,
    ) {
        self.pages.retain(|index, page| {
            if range.contains(index) {
                return true;
            }
            if let Ok(image) = &page.image {
                cx.drop_image(image.clone(), Some(window));
            }
            false
        });
    }
}

impl KeelWindow {
    pub(super) fn reopen_pdf(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .files
            .viewer
            .pdf
            .as_ref()
            .is_some_and(|pdf| pdf.path == path)
        {
            self.pdf_open(path, window, cx);
        }
    }

    fn pdf_open(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = self.files.viewer.pdf.take() {
            for image in old.into_images() {
                cx.drop_image(image, Some(window));
            }
        }
        let mut preview = Preview::new(path);
        let path = path.to_string();
        let chat = self.files.chat.clone();
        let client = self.client.clone();
        preview.task = Some(cx.spawn(async move |this, cx| {
            let source = if Path::new(&path).is_absolute() {
                Ok(PathBuf::from(&path))
            } else if let (Some(client), Some(chat)) = (client, chat) {
                client
                    .call(
                        "chat_file_info",
                        serde_json::json!({ "chat_id": chat, "path": path }),
                    )
                    .await
                    .and_then(|v| {
                        v["path"]
                            .as_str()
                            .map(PathBuf::from)
                            .ok_or_else(|| "File location unavailable.".into())
                    })
            } else {
                Err("File location unavailable.".into())
            };
            let document = match source {
                Ok(source) => {
                    cx.background_spawn(async move { Document::open(source) })
                        .await
                }
                Err(err) => Err(err),
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(pdf) = &mut this.files.viewer.pdf {
                    pdf.document = match document {
                        Ok(doc) => Load::Ready(doc),
                        Err(err) => Load::Failed(err),
                    };
                    pdf.task = None;
                    cx.notify();
                }
            });
        }));
        self.files.viewer.pdf = Some(preview);
    }

    pub(super) fn render_pdf_view(
        &mut self,
        path: &str,
        width: f32,
        t: Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self
            .files
            .viewer
            .pdf
            .as_ref()
            .is_none_or(|pdf| pdf.path != path)
        {
            self.pdf_open(path, window, cx);
        }
        let reduced = self.reduced();
        let resizing = self.right_panel_expanding();
        let fit_transition = (resizing
            && matches!(
                self.right_panel_active_kind(),
                Some(crate::view::right_panel::RightTabKind::File)
            ))
        .then(|| {
            (
                self.right_panel_width(window),
                f32::from(window.viewport_size().width),
                self.right_panel_expanded_fraction(),
            )
        });
        let pdf = self.files.viewer.pdf.as_mut().unwrap();
        let doc = match &pdf.document {
            Load::Loading => return quick_look::preview_skeleton(false, t, reduced),
            Load::Failed(err) => {
                return empty_state(Icon::Alert, "Can’t show this PDF", err.clone(), t);
            }
            Load::Ready(doc) => doc,
        };
        let count = doc.metrics.pages.len();
        let rail_width = pdf_rail_width();
        let inset = f32::from(if count > 1 { rail_width } else { zpx(16.) });
        let measurement = pdf.area.get();
        let (aw, ah) = measurement.size;
        let viewport = if aw > 0. && ah > 0. {
            // The panel offers this frame's width. Carry forward only the
            // measured difference for borders, even while the panel is moving.
            ((width + (aw - measurement.offered_width)).max(1.), ah)
        } else {
            (width.max(1.), 440.)
        };
        let animated_fit = fit_transition.map(|(docked, expanded, progress)| {
            let adjustment = viewport.0 - width;
            let fit = |panel: f32| {
                let explorer = if panel < STACK_BELOW {
                    0.
                } else {
                    f32::from(zpx(LIST_W))
                };
                Layout::fit_scale(
                    &doc.metrics,
                    (panel - explorer + adjustment, viewport.1),
                    inset,
                )
            };
            let start = fit(docked);
            let end = fit(expanded);
            // Follow the panel's curve between the two fit scales, even if
            // one endpoint is limited by width and the other by height.
            start + (end - start) * progress
        });
        pdf.update_layout(viewport, inset, animated_fit);

        let layout = pdf.layout.as_ref().unwrap();
        let scroll_y = f32::from(-pdf.scroll.offset().y);
        let visible = layout.visible(scroll_y);
        let (active, _) = layout.reading_position(scroll_y);
        let zoom = layout.scale;
        let render_range = visible.start.saturating_sub(1)..(visible.end + 1).min(count);
        let keep = visible.start.saturating_sub(3)..(visible.end + 3).min(count);
        let (doc_width, doc_height) = (layout.width, layout.height);
        let scale_factor = window.scale_factor();
        let raster_range = if resizing {
            visible.clone()
        } else {
            render_range.clone()
        };
        let next = raster_range
            .filter_map(|index| {
                let extent = layout.page(index).raster_extent(scale_factor);
                let cached = pdf.pages.get(&index);
                cached
                    .is_none_or(|page| !resizing && page.image.is_ok() && page.extent < extent)
                    .then_some((index, extent, cached.is_some()))
            })
            .min_by_key(|&(index, _, cached)| (cached, index.abs_diff(active)));
        pdf.retain_pages(keep, window, cx);
        let rail_capacity = pdf_rail_capacity(viewport.1).min(count);
        let rail_max_start = count - rail_capacity;
        pdf.rail_start = pdf.rail_start.min(rail_max_start as f32);
        let mut rail_start = pdf.rail_start as usize;
        if pdf.active_page != active {
            rail_start = rail_start.clamp((active + 1).saturating_sub(rail_capacity), active);
            pdf.rail_start = rail_start as f32;
            pdf.active_page = active;
        }
        if let (Some((index, extent, _)), None, Load::Ready(doc)) = (next, &pdf.task, &pdf.document)
        {
            let path = doc.source.clone();
            pdf.task = Some(cx.spawn(async move |this, cx| {
                let image = cx
                    .background_spawn(async move { native::rasterize(&path, index, extent) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(pdf) = &mut this.files.viewer.pdf {
                        if image.is_ok() || !pdf.pages.contains_key(&index) {
                            if let Some(old) = pdf.pages.insert(index, Raster { extent, image })
                                && let Ok(image) = old.image
                            {
                                cx.defer(move |cx| cx.drop_image(image, None));
                            }
                        } else if let Some(page) = pdf.pages.get_mut(&index) {
                            // Keep the last working raster if a higher resolution fails.
                            page.extent = extent;
                        }
                        pdf.task = None;
                        cx.notify();
                    }
                });
            }));
        }
        let layout = pdf.layout.as_ref().unwrap();
        let pages = render_range.map(|index| {
            let page = layout.page(index);
            div()
                .absolute()
                .top(px(page.top))
                .left(px((doc_width - page.width) * 0.5))
                .w(px(page.width))
                .h(px(page.height))
                .rounded(px(2.))
                .shadow_md()
                .overflow_hidden()
                .bg(gpui::white())
                .map(
                    |sheet| match pdf.pages.get(&index).map(|page| &page.image) {
                        Some(Ok(image)) => sheet.child(gpui::img(image.clone()).size_full()),
                        Some(Err(err)) => sheet
                            .flex()
                            .items_center()
                            .justify_center()
                            .p_2()
                            .text_center()
                            .t_caption()
                            .text_color(gpui::rgb(0x52525b))
                            .child(err.clone()),
                        None => sheet.bg(c(t.surface)).child(crate::motion::shimmer(
                            quick_look::sheet_lines(page.width > page.height, t),
                            ("pdf-loading-page", index),
                            0.,
                            c(t.text).opacity(0.055),
                            reduced,
                        )),
                    },
                )
        });
        let area = pdf.area.clone();
        let scroll = pdf.scroll.clone();
        let fitted = pdf.zoom.is_none();
        let stage = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .relative()
            .child(
                div()
                    .id("pdf-scroll")
                    .absolute()
                    .inset_0()
                    .overflow_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .w(px(doc_width))
                            .h(px(doc_height))
                            .children(pages),
                    ),
            )
            .child(
                gpui::canvas(
                    move |bounds, window, _| {
                        let size = bounds.size;
                        let measured = StageMeasurement {
                            offered_width: width,
                            size: (f32::from(size.width), f32::from(size.height)),
                            scroll_y: f32::from(scroll.offset().y),
                        };
                        let old = area.replace(measured);
                        let old_inset = old.size.0 - old.offered_width;
                        let inset = measured.size.0 - measured.offered_width;
                        if !resizing
                            && ((old_inset - inset).abs() > 0.5
                                || old.size.1 != measured.size.1
                                || old.scroll_y != measured.scroll_y)
                        {
                            window.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        let toolbar = div()
            .flex_none()
            .h(zpx(40.))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(c(t.border))
            .child(
                div()
                    .flex_1()
                    .t_caption()
                    .text_color(c(t.text_muted))
                    .child(format!("Page {} of {count}", active + 1)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .rounded(crate::style::r_md())
                    .border_1()
                    .border_color(c(t.border))
                    .child(pdf_zoom_button(
                        "pdf-zoom-out",
                        Icon::Minus,
                        "Zoom out",
                        (zoom > 0.025).then(|| (zoom / 1.25).max(0.025)),
                        t,
                        cx,
                    ))
                    .child(
                        div()
                            .min_w(zpx(32.))
                            .text_center()
                            .t_caption()
                            .text_color(c(t.text_muted))
                            .child(format!("{:.0}%", zoom * 100.)),
                    )
                    .child(pdf_zoom_button(
                        "pdf-zoom-in",
                        Icon::Plus,
                        "Zoom in",
                        (zoom < 4.).then(|| (zoom * 1.25).min(4.)),
                        t,
                        cx,
                    )),
            )
            .child(
                seg_item("pdf-fit", "Fit", None, fitted, t)
                    .aria_label("Fit pages to pane")
                    .focusable()
                    .tab_stop(true)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(pdf) = &mut this.files.viewer.pdf {
                            pdf.zoom = None;
                            cx.notify();
                        }
                    })),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .bg(c(t.surface))
                    .child(stage)
                    .when(count > 1, |d| {
                        let owner = cx.weak_entity();
                        d.child(
                            div()
                                .id("pdf-timeline-gutter")
                                .absolute()
                                .right_0()
                                .top_0()
                                .bottom_0()
                                .w(rail_width)
                                .when(rail_max_start > 0, |rail| {
                                    rail.on_scroll(cx.listener(
                                        move |this, event: &ScrollEvent, window, cx| {
                                            if let Some(pdf) = &mut this.files.viewer.pdf {
                                                let delta =
                                                    event.delta.pixel_delta(window.line_height()).y;
                                                pdf.rail_start = (pdf.rail_start
                                                    - f32::from(delta) / 8.)
                                                    .clamp(0., rail_max_start as f32);
                                                cx.notify();
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                })
                                .child(pdf_timeline(
                                    rail_start..rail_start + rail_capacity,
                                    count,
                                    active,
                                    viewport.1,
                                    t,
                                    reduced,
                                    move |index, _, cx| {
                                        let _ = owner.update(cx, |view, cx| {
                                            if let Some(pdf) = &view.files.viewer.pdf {
                                                pdf.jump_to(index);
                                                cx.notify();
                                            }
                                        });
                                    },
                                )),
                        )
                    }),
            )
            .into_any_element()
    }
}

fn pdf_zoom_button(
    id: &'static str,
    icon: Icon,
    label: &'static str,
    scale: Option<f32>,
    t: Tokens,
    cx: &Context<KeelWindow>,
) -> gpui::Stateful<gpui::Div> {
    if let Some(scale) = scale {
        icon_button(id, icon, t)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(c(t.selected)))
            .keel_tooltip(move |_, cx| cx.new(|_| super::super::Tip::new(label, t)).into())
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(pdf) = &mut this.files.viewer.pdf {
                    pdf.zoom = Some(scale);
                    cx.notify();
                }
            }))
    } else {
        div()
            .id(id)
            .size(zpx(26.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .text_color(c(t.text_faint).opacity(0.5))
            .child(icon.el(zpx(15.)))
    }
}
