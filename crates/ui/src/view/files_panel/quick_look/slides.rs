use std::{
    fs,
    io::Read,
    ops::Range,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
};

use gpui::{AppContext, AsyncApp, RenderImage};
use tempfile::TempDir;

use super::native;

const PRESENTATION: &str = "ppt/presentation.xml";
const PRESENTATION_NS: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const STRICT_NS: &str = "http://purl.oclc.org/ooxml/presentationml/main";
const MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;
const RENDER_ERROR: &str =
    "Quick Look couldn’t render this slide. Try again or open the presentation in its default app.";

pub(super) struct Deck {
    path: PathBuf,
    xml: String,
    slides: Vec<Range<usize>>,
}

fn parse_slides(xml: &str) -> Option<Vec<Range<usize>>> {
    let document = roxmltree::Document::parse(xml).ok()?;
    let root = document.root_element();
    let namespace = root.tag_name().namespace()?;
    if !matches!(namespace, PRESENTATION_NS | STRICT_NS) {
        return None;
    }
    let list = root
        .children()
        .find(|node| node.has_tag_name((namespace, "sldIdLst")))?;
    let slides: Vec<_> = list
        .children()
        .filter(|node| node.has_tag_name((namespace, "sldId")))
        .map(|node| node.range())
        .collect();
    (!slides.is_empty()).then_some(slides)
}

fn slide_xml(xml: &str, slides: &[Range<usize>], selected: usize) -> Option<String> {
    let selected = slides.get(selected)?;
    let mut out = String::with_capacity(xml.len());
    let mut cursor = 0;
    for range in slides {
        if range != selected {
            out.push_str(&xml[cursor..range.start]);
            cursor = range.end;
        }
    }
    out.push_str(&xml[cursor..]);
    Some(out)
}

impl Deck {
    pub(super) fn open(path: PathBuf) -> Option<Self> {
        let mut process = Command::new("/usr/bin/unzip")
            .env_remove("UNZIP")
            .env_remove("UNZIPOPT")
            .args(["-p"])
            .arg(&path)
            .arg(PRESENTATION)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut xml = String::new();
        let read = process
            .stdout
            .take()
            .expect("unzip stdout is piped")
            .take(MAX_MANIFEST_BYTES + 1)
            .read_to_string(&mut xml);
        if read.is_err() || xml.len() as u64 > MAX_MANIFEST_BYTES {
            let _ = process.kill();
            let _ = process.wait();
            return None;
        }
        if !process.wait().ok()?.success() {
            return None;
        }

        let slides = parse_slides(&xml)?;
        Some(Self { path, xml, slides })
    }

    pub(super) fn len(&self) -> usize {
        self.slides.len()
    }

    /// Leave all resources, masters, and relationships in the package. Quick
    /// Look renders just the one entry in its ordered presentation slide list.
    fn single_slide(&self, index: usize) -> Option<(TempDir, PathBuf)> {
        let xml = slide_xml(&self.xml, &self.slides, index)?;

        let temp = tempfile::Builder::new()
            .prefix("keel-slide-")
            .tempdir()
            .ok()?;
        fs::create_dir(temp.path().join("ppt")).ok()?;
        fs::write(temp.path().join(PRESENTATION), xml).ok()?;
        let preview = temp.path().join("slide.pptx");
        fs::copy(&self.path, &preview).ok()?;
        let updated = Command::new("/usr/bin/zip")
            .env_remove("ZIPOPT")
            .current_dir(temp.path())
            .args(["-q", "-X"])
            .arg(&preview)
            .arg(PRESENTATION)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()?;
        updated.success().then_some((temp, preview))
    }
}

pub(super) async fn render(
    deck: Arc<Deck>,
    index: usize,
    cx: &AsyncApp,
) -> Result<Arc<RenderImage>, String> {
    // Keep the temporary package alive until Quick Look completes its request.
    let (_temp, path) = if deck.len() == 1 {
        (None, deck.path.clone())
    } else {
        let (temp, path) = cx
            .background_spawn(async move { deck.single_slide(index) })
            .await
            .ok_or(RENDER_ERROR)?;
        (Some(temp), path)
    };
    let image = native::thumbnail(&path).ok_or(RENDER_ERROR)?;
    let png = tokio::select! {
        result = image => result.ok().flatten().ok_or(RENDER_ERROR)?,
        _ = cx.background_executor().timer(std::time::Duration::from_secs(10)) => {
            return Err(RENDER_ERROR.into());
        }
    };
    cx.background_spawn(async move {
        let mut pixels = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .map_err(|_| RENDER_ERROR)?
            .into_rgba8();
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        Ok(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRANSITIONAL: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
    const STRICT: &str = "http://purl.oclc.org/ooxml/presentationml/main";

    fn deck_xml(namespace: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="{namespace}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>
    <p:sldId id="256" r:id="rId2"/>
    <p:sldId id="257" r:id="rId3"/>
    <p:sldId id="258" r:id="rId4"/>
  </p:sldIdLst>
  <p:notesSz cx="6858000" cy="9144000"/>
</p:presentation>"#
        )
    }

    #[test]
    fn parses_transitional_and_strict_slide_lists() {
        for namespace in [TRANSITIONAL, STRICT] {
            let xml = deck_xml(namespace);
            let slides = parse_slides(&xml).expect("slide list");
            assert_eq!(slides.len(), 3);
            assert_eq!(
                &xml[slides[0].clone()],
                r#"<p:sldId id="256" r:id="rId2"/>"#
            );
            assert_eq!(
                &xml[slides[1].clone()],
                r#"<p:sldId id="257" r:id="rId3"/>"#
            );
            assert_eq!(
                &xml[slides[2].clone()],
                r#"<p:sldId id="258" r:id="rId4"/>"#
            );
        }
    }

    #[test]
    fn rewrites_only_the_selected_slide_entries() {
        let xml = deck_xml(TRANSITIONAL);
        let slides = parse_slides(&xml).unwrap();

        for selected in 0..slides.len() {
            let rewritten = slide_xml(&xml, &slides, selected).unwrap();
            let reparsed = parse_slides(&rewritten).unwrap();
            assert_eq!(reparsed.len(), 1, "selected index {selected}");
            assert_eq!(
                &rewritten[reparsed[0].clone()],
                &xml[slides[selected].clone()]
            );
            assert!(rewritten.contains("<p:notesSz"));
        }
        assert!(slide_xml(&xml, &slides, slides.len()).is_none());
    }

    #[test]
    fn rejects_wrong_namespaces_and_empty_lists() {
        let xml = deck_xml("urn:not-presentationml");
        assert!(parse_slides(&xml).is_none());
        let xml =
            format!(r#"<p:presentation xmlns:p="{TRANSITIONAL}"><p:sldIdLst/></p:presentation>"#);
        assert!(parse_slides(&xml).is_none());
    }
}
