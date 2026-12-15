# Keel Design

Keel’s native agent can use the built-in Design Bank MCP to research a design without opening a gallery or configuring another service. The agent decides whether to call the tools.

For example, ask “Build a SaaS landing page with a pricing section. First compare two indexed desktop references and use their spacing and hierarchy to inform the implementation.”

## Retrieval

1. The agent calls `design_search` with short keywords, for example `{"query":"pricing saas","platform":"web","viewport":"desktop","scope":"bank"}`. Search reads metadata locally. It ranks keyword matches and favors visual references on ties. Up to 20 results are returned.
2. The agent calls `design_view` with a result ID. For a bank entry it receives a JPEG, provenance, capture time and measurements. Website records include CSS value frequencies, representative element dimensions, fonts, colors, spacing, radii and shadows when present. These are observations at a particular viewport. They do not recover the original token names or every component state.
3. When a reference is missing or outdated, agents can navigate to the source and call `design_inspect` to sample visible web styles. This live step requires a browser. A directory entry is only a lead.
4. On request, `design_save` stores a viewport or numbered image attachment as a project reference. Identical bytes replace the previous title and tags.

The search scopes are `bank`, `saved`, `directory` and `all` (default). Platforms are `web`, `ios` and `android`. Use the optional viewport filter for indexed captures only. A narrow website uses `mobile-web`, and a native store listing uses `mobile`. Store promotions can include marketing artwork. The palette is estimated from the whole image. Native CSS, precise fonts, interaction flows and internal app states cannot be inferred reliably from those images.

## Storage and privacy

The application includes six captures of the Keel website. An optional local index at `<profile>/design/bank-v1/index.json` adds references across projects in the same profile. The app reads the current index on each search. Images and measurements are addressed by SHA-256 and checked on retrieval. Third-party captures stay outside the repository.

Project saves use separate SQLite files under `<profile>/design/`, keyed by working directory. Each has a 256 MiB preview budget. A preview is at most 1,600 pixels on the longest side. There is no automatic eviction. Viewing or saving in a chat can send an image to the configured model provider. Browser visits contact the source site.

## Maintaining the bank

The [ingestion tool](../tools/design-bank/ingest.cjs) runs separately from the app. It uses Node.js, Playwright and Chromium. It opens fresh unauthenticated contexts for the [configured sources](../tools/design-bank/sources.json). It records desktop and narrow web views and up to four promotional images per store listing. It does not use the user's Keel session or cookies.

From the repository root on macOS, with Playwright available to Node and its Chromium installed, run the following to populate the debug profile.

```sh
bank="$HOME/Library/Application Support/Keel Debug/profiles/local/design/bank-v1"
node tools/design-bank/ingest.cjs "$bank"
```

An optional last argument selects `web`, `ios` or `android`. Set `DESIGN_BROWSER` to an alternative Chromium executable if necessary. Run one writer at a time. Each successful capture atomically replaces its index entry. Failed sources retain their previous records. Review the log and screenshots for cookie walls, redirects, missing assets and misleading promotions. Reviewed mobile keyword annotations are tied to an image digest so that listing changes do not inherit outdated labels. Repeated refreshes can leave old assets on disk. The tool does not schedule itself or publish assets.

For the first-party seed, run `node tools/design-bank/ingest.cjs --seed`. This regenerates the seed index, assets and Rust lookup. Review changes before committing. The optional `KEEL_TEST_DESIGN_BANK` environment variable points the focused `design_generated_bank` test at the local bank. Follow the repository build budget policy before running Cargo.
