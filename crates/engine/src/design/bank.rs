//! Shared first-party seed plus an optional profile-local index. Only the selected
//! record's assets are read. MCP callers cannot supply a file name or source URL.
use super::*;
use std::io::Read;

const SEED: &str = include_str!("seed/index.json");

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err("Invalid design bank file".into());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("Design bank file exceeds limit".into());
    }
    Ok(bytes)
}

impl Library {
    pub(super) fn entries(&self) -> Result<Vec<Value>> {
        let mut rows: Vec<Value> = serde_json::from_str(SEED)?;
        let path = self.bank.join("index.json");
        if path.is_file() {
            let local = read_limited(&path, 16 * 1024 * 1024)
                .and_then(|bytes| Ok(serde_json::from_slice::<Vec<Value>>(&bytes)?));
            match local {
                Ok(more) => rows.extend(more.into_iter().filter(|row| {
                    row["id"]
                        .as_str()
                        .and_then(|id| id.strip_prefix("bank-"))
                        .is_some_and(Attachment::valid_id)
                        && ["image", "system"]
                            .iter()
                            .all(|k| row[*k].as_str().is_some_and(Attachment::valid_id))
                        && [
                            "product", "platform", "screen", "tags", "source", "viewport", "url",
                            "captured",
                        ]
                        .iter()
                        .all(|k| row[*k].as_str().is_some_and(|v| v.len() <= 1024))
                })),
                Err(err) => tracing::warn!(%err,"Skipping unreadable local design bank"),
            }
        }
        Ok(rows)
    }

    fn asset(&self, digest: &str, ext: &str, limit: u64) -> Result<Vec<u8>> {
        if !Attachment::valid_id(digest) {
            return Err("Invalid bank asset digest".into());
        }
        let name = format!("{digest}.{ext}");
        let data = match super::seed::asset(&name) {
            Some(bytes) => bytes.to_vec(),
            None => read_limited(&self.bank.join(name), limit)?,
        };
        if format!("{:x}", Sha256::digest(&data)) != digest {
            return Err("Design asset checksum mismatch".into());
        }
        Ok(data)
    }

    pub(super) fn bank_view(&self, id: &str) -> Result<Value> {
        let mut row = self
            .entries()?
            .into_iter()
            .find(|row| row["id"] == id)
            .ok_or("Unknown bank reference")?;
        let styles = self.asset(required(&row, "system")?, "json", 64 * 1024)?;
        let bytes = self.asset(required(&row, "image")?, "jpg", 1_500_000)?;
        if !bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            return Err("Invalid bank JPEG".into());
        }
        let obj = row.as_object_mut().ok_or("Invalid record")?;
        obj.remove("image");
        obj.remove("system");
        obj.insert("measurements".into(), serde_json::from_slice(&styles)?);
        obj.insert("image_mime".into(), json!("image/jpeg"));
        obj.insert("image_base64".into(), json!(STANDARD.encode(bytes)));
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Metadata-only fixtures: never open a source, screenshot, or user's bank.
    struct SearchFixture {
        root: PathBuf,
        lib: Library,
    }

    impl SearchFixture {
        fn new(rows: &[Value]) -> Self {
            let root =
                std::env::temp_dir().join(format!("keel-design-search-{}", uuid::Uuid::new_v4()));
            let lib = Library::new(&root, Path::new("/test"), &[]);
            std::fs::create_dir_all(&lib.bank).unwrap();
            std::fs::write(
                lib.bank.join("index.json"),
                serde_json::to_vec(rows).unwrap(),
            )
            .unwrap();
            Self { root, lib }
        }

        fn search(&self, args: Value) -> Value {
            self.lib.call("design_search", &args, None).unwrap()
        }
    }

    impl Drop for SearchFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn capture(product: &str, screen: &str, tags: &str, platform: &str, viewport: &str) -> Value {
        let id = Sha256::digest(format!("{product}/{screen}/{platform}/{viewport}"));
        json!({
            "product": product, "screen": screen, "tags": tags, "platform": platform,
            "viewport": viewport, "id": format!("bank-{id:x}"), "image": format!("{id:x}"),
            "system": format!("{id:x}"), "captured": "2026-12-13T05:25:18.612Z",
            "url": "https://example.test", "source": if platform == "web" { "website" } else { "store-promotion" },
        })
    }

    #[test]
    fn design_search_prioritizes_the_requested_state_in_the_requested_viewport() {
        let fixture = SearchFixture::new(&[
            capture(
                "Selected Confirmation",
                "landing",
                "checkout hero",
                "web",
                "desktop",
            ),
            capture(
                "Workshop",
                "checkout selection",
                "choose and review",
                "web",
                "desktop",
            ),
            capture(
                "Fieldnote",
                "checkout selected confirmation",
                "",
                "web",
                "desktop",
            ),
            capture(
                "Tablet Notes",
                "checkout selected confirmation",
                "",
                "web",
                "mobile-web",
            ),
            capture(
                "Pocket Notes",
                "checkout selected confirmation",
                "",
                "ios",
                "mobile",
            ),
        ]);

        let desktop = fixture.search(json!({
            "scope": "bank", "query": "selected confirmation checkout",
            "platform": "web", "viewport": "desktop",
        }));
        assert_eq!(desktop["matches"], 3);
        assert_eq!(desktop["results"][0]["product"], "Fieldnote");
        assert_eq!(
            desktop["results"][0]["screen"],
            "checkout selected confirmation"
        );
        assert_eq!(desktop["results"][1]["product"], "Workshop");
        assert_eq!(desktop["results"][2]["product"], "Selected Confirmation");
        assert!(
            desktop["results"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["platform"] == "web" && r["viewport"] == "desktop")
        );

        let mobile_web = fixture.search(json!({
            "scope": "bank", "query": "selected confirmation checkout",
            "platform": "web", "viewport": "mobile-web",
        }));
        assert_eq!(mobile_web["results"][0]["product"], "Tablet Notes");
        let mobile = fixture.search(json!({
            "scope": "bank", "query": "selected confirmation checkout",
            "platform": "ios", "viewport": "mobile",
        }));
        assert_eq!(mobile["results"][0]["product"], "Pocket Notes");
        assert_eq!(
            fixture.search(json!({
                "scope": "bank", "query": "selected confirmation",
                "platform": "ios", "viewport": "desktop",
            }))["matches"],
            0,
        );
    }

    #[test]
    fn design_search_uses_exact_digest_annotations_without_hiding_promos() {
        let mut dashboard = capture("Northstar", "store-2", "productivity", "ios", "mobile");
        // Existing digest-specific label in annotations.json. No image file is
        // needed: search reads metadata, not the screenshot.
        dashboard["image"] =
            json!("e9f38ba49f5b6f83dc373fcbf3c9b2d9a7fb47fce8db28f1fc4817caad89daa7");
        let fixture = SearchFixture::new(&[
            capture(
                "Dashboard Workflow",
                "marketing",
                "workflow dashboard demo",
                "ios",
                "mobile",
            ),
            capture(
                "Northstar",
                "store-1",
                "dashboard productivity",
                "ios",
                "mobile",
            ),
            capture("Trail", "store-3", "productivity", "ios", "mobile"),
            dashboard,
        ]);

        let workflow = fixture.search(json!({
            "scope": "bank", "query": "workflow dashboard", "platform": "ios", "viewport": "mobile",
        }));
        let results = workflow["results"].as_array().unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0]["product"], "Northstar");
        assert_eq!(results[0]["screen_annotation"], "work dashboard list");
        assert_eq!(results[0]["source"], "store-promotion");
        assert!(results[1]["screen_annotation"].is_null());
        assert_eq!(results[1]["product"], "Dashboard Workflow");

        let exact_product = fixture.search(json!({
            "scope":"bank", "query":"Dashboard Workflow", "platform":"ios",
        }));
        assert_eq!(exact_product["results"][0]["product"], "Dashboard Workflow");
        assert_eq!(
            fixture.search(json!({"scope":"bank","query":"2","platform":"ios"}))["matches"],
            0,
            "an ordinal in a store capture ID isn't a screen keyword",
        );
        assert_eq!(
            fixture.search(json!({"scope":"bank","platform":"ios","viewport":"mobile"}))["matches"],
            4,
            "no text filter still offers broad discovery",
        );
    }

    #[test]
    fn design_seed_is_self_contained() {
        let lib = Library::new(Path::new("unused"), Path::new("/test"), &[]);
        let hits=lib.search(&json!({"scope":"bank","query":"landing hero","platform":"web","viewport":"desktop"})).unwrap();
        assert_eq!(hits["results"][0]["product"], "Keel");
        assert_eq!(hits["matches"], 1);
        for row in lib.entries().unwrap() {
            let view = lib.call("design_view", &row, None).unwrap();
            assert_eq!(view["measurements"]["method"], "computed-css");
            let bytes = STANDARD
                .decode(view["image_base64"].as_str().unwrap())
                .unwrap();
            let image = image::load_from_memory(&bytes).unwrap();
            assert_eq!(
                image.width(),
                view["measurements"]["viewport"][0].as_u64().unwrap() as u32
            );
        }
    }
    // Optional end-to-end check for a maintainer's generated bank.
    #[test]
    fn design_generated_bank() {
        let Some(path) = std::env::var_os("KEEL_TEST_DESIGN_BANK") else {
            return;
        };
        let mut lib = Library::new(Path::new("unused"), Path::new("/test"), &[]);
        lib.bank = path.into();
        let rows = lib.entries().unwrap();
        assert!(rows.len() > 6);
        for row in &rows {
            let result = lib.call("design_view", row, None).unwrap();
            let bytes = STANDARD
                .decode(result["image_base64"].as_str().unwrap())
                .unwrap();
            assert!(
                image::ImageReader::new(Cursor::new(bytes))
                    .with_guessed_format()
                    .unwrap()
                    .into_dimensions()
                    .is_ok()
            );
            assert_eq!(
                result["measurements"]["method"],
                if row["platform"] == "web" {
                    "computed-css"
                } else {
                    "image-palette"
                }
            );
        }
        for (query, platform) in [
            ("landing hero", "web"),
            ("currency converter", "ios"),
            ("kanban", "android"),
        ] {
            let result = lib
                .call(
                    "design_search",
                    &json!({"query":query,"platform":platform}),
                    None,
                )
                .unwrap();
            let first = &result["results"][0];
            assert_eq!(first["kind"], "bank");
            assert_eq!(first["platform"], platform);
            assert!(first["tags"].as_str().unwrap().contains(query));
        }
    }

    #[test]
    fn design_local_bank() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let lib = Library::new(&dir, Path::new("/test"), &[]);
        std::fs::create_dir_all(&lib.bank).unwrap();
        let mut row = lib.entries().unwrap().remove(0);
        row["platform"] = json!("ios");
        row["product"] = json!("Test");
        row["viewport"] = json!("mobile");
        row["source"] = json!("store-promotion");
        row["id"] = json!(format!("bank-{}", "a".repeat(64)));
        let details = br##"{"method":"image-palette","palette":["#aaa"]}"##;
        let digest = format!("{:x}", Sha256::digest(details));
        row["system"] = json!(digest);
        let path = lib.bank.join(format!("{digest}.json"));
        std::fs::write(&path, details).unwrap();
        std::fs::write(lib.bank.join("index.json"), json!([row]).to_string()).unwrap();
        let hits = lib
            .search(&json!({"platform":"ios","query":"test"}))
            .unwrap();
        assert_eq!(hits["results"][0]["kind"], "bank");
        let view = lib.call("design_view", &hits["results"][0], None).unwrap();
        assert_eq!(view["measurements"]["method"], "image-palette");
        std::fs::write(path, b"corrupt").unwrap();
        assert!(lib.call("design_view", &row, None).is_err());
        assert!(lib.asset("../outside", "jpg", 1024).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
