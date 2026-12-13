// node smoke.mjs path/to/deck.pptx [expected slide count]
import { chromium } from "playwright-core";
import { readFile } from "node:fs/promises";
import assert from "node:assert/strict";
const deck = await readFile(process.argv[2]);
const browser = await chromium.launch({ channel: "chrome", headless: true });
try {
  const page = await browser.newPage({ viewport: {width: 1280, height: 800}, deviceScaleFactor: 2, offline: true });
  const requests = [];
  page.on("request", r => { if (/^https?:/.test(r.url())) requests.push(r.url()); });
  const session = await page.context().newCDPSession(page);
  async function evaluate(expression) {
    const response = await session.send("Runtime.evaluate", {expression, awaitPromise: true, returnByValue: true});
    assert(!response.exceptionDetails, response.exceptionDetails?.exception?.description);
    return response.result.value;
  }
  await page.goto("data:text/html;charset=utf-8," + encodeURIComponent(await readFile("shell.html", "utf8")));
  await evaluate(await readFile("renderer.min.js", "utf8"));
  await evaluate(`slides.begin(${deck.length})`);
  for (let start = 0; start < deck.length; start += 786432) {
    await evaluate(`slides.append('${deck.subarray(start, start + 786432).toString("base64")}')`);
  }
  const {width, height, count} = await evaluate("slides.open()");
  console.log({width, height, count});
  if (process.argv[3]) assert.equal(count, Number(process.argv[3]));
  for (let i = 0; i < count; i++) {
    assert.equal(await evaluate(`slides.show(${i})`), i);
    const {data} = await session.send("Page.captureScreenshot", {
      format: "png", captureBeyondViewport: false,
    });
    const png = Buffer.from(data, "base64");
    // Headless Chrome can return CSS pixels while CEF returns device pixels.
    const scale = png.readUInt32BE(16) / 1280;
    assert(scale >= 1);
    assert.equal(png.readUInt32BE(20), 800 * scale);
    assert(width > 0 && height > 0 && width <= 1280 && height <= 800);
    if (process.env.OUTPUT_DIR) {
      const {writeFile} = await import("node:fs/promises");
      await writeFile(process.env.OUTPUT_DIR + "/slide-" + i + ".png", png);
    }
  }
  assert.deepEqual(requests, []);
} finally {
  await browser.close();
}
