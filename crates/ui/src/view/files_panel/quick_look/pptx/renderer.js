import {
  PptxViewer, RECOMMENDED_ZIP_LIMITS, parseZipLazyMedia, buildPresentation,
} from "@aiden0z/pptx-renderer";

// The host transfers bytes in bounded chunks. No file path, network access,
// or deck-supplied markup is needed to bootstrap the preview.
let bytes, offset, viewer, failed;
const stage = document.querySelector("main");

globalThis.slides = {
  begin(size) {
    bytes = new Uint8Array(size);
    offset = 0;
  },
  append(chunk) {
    const binary = atob(chunk);
    for (let i = 0; i < binary.length; i++) bytes[offset++] = binary.charCodeAt(i);
  },
  async open() {
    if (offset !== bytes.length) throw Error("Incomplete presentation");
    const files = await parseZipLazyMedia(bytes.buffer, RECOMMENDED_ZIP_LIMITS);
    bytes = null;
    const model = buildPresentation(files, { lazySlides: true });
    if (!model.slides.length || !(model.width > 0 && model.height > 0)) {
      throw Error("No slides");
    }
    viewer = new PptxViewer(stage, {
      fitMode: "contain", pdfjs: false, onSlideError() { failed = true; },
    });
    // Fit the actual slide, including portrait and custom slide sizes.
    const scale = Math.min(innerWidth / model.width, innerHeight / model.height);
    const width = Math.max(1, Math.round(model.width * scale));
    const height = Math.max(1, Math.round(model.height * scale));
    stage.style.width = width + "px";
    stage.style.height = height + "px";
    viewer.load(model);
    return { count: model.slides.length, width, height };
  },
  async show(index) {
    failed = false;
    await viewer.renderSlide(index);
    await Promise.all([...stage.querySelectorAll("img")].map(img => img.decode().catch(() => {})));
    await document.fonts.ready;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    if (failed || !stage.firstElementChild) throw Error("Slide unavailable");
    return index;
  },
};
