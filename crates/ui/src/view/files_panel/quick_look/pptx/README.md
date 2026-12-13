# PowerPoint preview

Keel embeds shell.html and renderer.min.js at compile time. The renderer runs
inside a dedicated offscreen CEF page. The shell denies network access, and
the host locks navigation before sending the presentation in chunks. Only the
current slide is captured for the native pager. No Node installation is needed
to run Keel or build the Rust app.

After editing renderer.js or updating dependencies, use Node 20+ in this directory.

```sh
npm ci --ignore-scripts
npm run build
node smoke.mjs /path/to/deck.pptx 8
```

The optional last argument checks the expected slide count. The smoke test
uses installed Chrome offline. Set OUTPUT_DIR to an existing directory to
inspect PNGs. Commit the rebuilt script including its license notices.
