//! One offscreen Chromium page per open presentation. Only the static shell
//! is navigated to. The renderer and deck bytes travel over local DevTools IPC.
use crate::browser::NativePage;
use base64::{Engine, engine::general_purpose::STANDARD};
use gpui::{AppContext, AsyncApp, RenderImage};
use serde_json::{Value, json};
use std::{io::Read, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

const SHELL: &str = include_str!("pptx/shell.html");
const RENDERER: &str = include_str!("pptx/renderer.min.js");
const MAX_BYTES: u64 = 128 * 1024 * 1024;
const CHUNK: usize = 768 * 1024;
const OPEN_ERROR: &str = "Couldn’t read the slides. Check that the file is a valid, unencrypted PowerPoint presentation.";
const RENDER_ERROR: &str = "Couldn’t draw this slide. Refresh the preview to try again.";

pub(super) struct Deck {
    page: NativePage,
    count: usize,
    width: u64,
    height: u64,
}

// This page has no visible browser tab driving the CEF event loop.
// Schedule work only while a load or capture is in flight.
async fn pump(page: &NativePage, cx: &AsyncApp) {
    loop {
        page.spin_soon();
        cx.background_executor()
            .timer(Duration::from_millis(16))
            .await;
    }
}

async fn command(page: &NativePage, method: &str, params: Value) -> Result<Value, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    page.send_cdp(method, params, move |result| {
        let _ = tx.send(result);
    });
    rx.await
        .map_err(|_| RENDER_ERROR)?
        .map_err(|_| RENDER_ERROR.to_owned())
}

async fn evaluate(page: &NativePage, expression: &str) -> Result<Value, String> {
    let mut result = command(
        page,
        "Runtime.evaluate",
        json!({
            "expression": expression, "awaitPromise": true, "returnByValue": true
        }),
    )
    .await?;
    if result.get("exceptionDetails").is_some() {
        return Err(RENDER_ERROR.into());
    }
    Ok(result["result"]["value"].take())
}

fn read_deck(path: PathBuf) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| "Couldn’t read the PowerPoint file.")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("PowerPoint previews support files up to 128 MiB.".into());
    }
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err(OPEN_ERROR.into());
    }
    Ok(bytes)
}

impl Deck {
    pub(super) async fn open(
        path: PathBuf,
        data_dir: PathBuf,
        cx: &AsyncApp,
    ) -> Result<Rc<Self>, String> {
        let bytes = cx.background_spawn(async move { read_deck(path) }).await?;
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let page = NativePage::offscreen(tx, &data_dir)?;
        page.set_scale_factor(2.);
        page.load_html(SHELL);
        let phase = std::cell::Cell::new("starting the presentation viewer");
        let load = async {
            // Offscreen CEF can skip the title callback. Wait for the actual
            // shell, even when the initial about:blank navigation finishes late.
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                if let Ok(Value::Bool(true)) = evaluate(
                    &page,
                    "location.protocol === 'data:' && !!document.querySelector('main')",
                )
                .await
                {
                    break;
                }
            }
            phase.set("loading the renderer");
            page.lock_navigation();
            evaluate(&page, RENDERER).await?;
            phase.set("reading the presentation");
            evaluate(&page, &format!("slides.begin({})", bytes.len())).await?;
            for chunk in bytes.chunks(CHUNK) {
                evaluate(
                    &page,
                    &format!("slides.append('{}')", STANDARD.encode(chunk)),
                )
                .await?;
            }
            phase.set("parsing the presentation");
            evaluate(&page, "slides.open()")
                .await
                .map_err(|_| OPEN_ERROR.to_owned())
        };
        let details = tokio::select! {
            result = load => result?,
            _ = pump(&page, cx) => unreachable!(),
            _ = cx.background_executor().timer(Duration::from_secs(45)) => {
                return Err(format!("Timed out while {}. Refresh the preview to try again.", phase.get()));
            }
        };
        let positive = |key: &str| details[key].as_u64().filter(|n| *n > 0).ok_or(OPEN_ERROR);
        Ok(Rc::new(Self {
            page,
            count: positive("count")? as usize,
            width: positive("width")?,
            height: positive("height")?,
        }))
    }

    pub(super) fn aspect_ratio(&self) -> f32 {
        self.width as f32 / self.height as f32
    }

    pub(super) fn len(&self) -> usize {
        self.count
    }

    async fn capture(&self, index: usize) -> Result<Value, String> {
        let shown = evaluate(&self.page, &format!("slides.show({index})")).await?;
        if shown.as_u64() != Some(index as u64) {
            return Err(RENDER_ERROR.into());
        }
        command(
            &self.page,
            "Page.captureScreenshot",
            // CEF tiles the existing surface when a scaled clip exceeds its
            // backing buffer. Capture the complete native frame at 1:1.
            json!({"format": "png", "captureBeyondViewport": false}),
        )
        .await
    }
}

pub(super) async fn render(
    deck: Rc<Deck>,
    index: usize,
    cx: &AsyncApp,
) -> Result<Arc<RenderImage>, String> {
    let result = tokio::select! {
        result = deck.capture(index) => result?,
        _ = pump(&deck.page, cx) => unreachable!(),
        _ = cx.background_executor().timer(Duration::from_secs(20)) => {
            return Err("Rendering the slide timed out. Refresh the preview to try again.".into());
        }
    };
    let (width, height) = (deck.width, deck.height);
    cx.background_spawn(async move {
        let png = STANDARD
            .decode(result["data"].as_str().ok_or(RENDER_ERROR)?)
            .map_err(|_| RENDER_ERROR)?;
        let frame = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .map_err(|_| RENDER_ERROR)?;
        // The slide is anchored at (0,0). Use the actual captured pixel size
        // so the crop works independently of the display backing scale.
        let (vw, vh) = crate::browser::BACKGROUND_SIZE;
        let w = (frame.width() as f64 * width as f64 / vw).round() as u32;
        let h = (frame.height() as f64 * height as f64 / vh).round() as u32;
        let mut pixels = frame.crop_imm(0, 0, w, h).into_rgba8();
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        Ok(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
    })
    .await
}
