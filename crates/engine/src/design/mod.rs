//! Offline product discovery and project-local reference previews.
//! MCP imports only resolve attachments from this send.
mod bank;
mod relevance;
mod seed;

use std::io::Cursor;
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use keel_proto::Attachment;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const DIRECTORY: &str = include_str!("directory.txt");
const MAX_LIBRARY: i64 = 256 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Library {
    bank: PathBuf,
    db: PathBuf,
    inputs: Vec<Option<PathBuf>>,
}

impl Library {
    pub fn new(profile: &Path, root: &Path, images: &[Attachment]) -> Self {
        let key = Sha256::digest(root.as_os_str().as_encoded_bytes());
        Self {
            bank: profile.join("design/bank-v1"),
            db: profile.join("design").join(format!("{key:x}.sqlite")),
            inputs: images
                .iter()
                .map(|a| crate::attachments::path(profile, &a.id))
                .collect(),
        }
    }

    fn open(&self) -> Result<Connection> {
        std::fs::create_dir_all(self.db.parent().unwrap())?;
        let db = Connection::open(&self.db)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS screens (
            id TEXT PRIMARY KEY, title TEXT NOT NULL, tags TEXT NOT NULL,
            platform TEXT NOT NULL, source TEXT NOT NULL, preview BLOB NOT NULL
        )",
        )?;
        Ok(db)
    }

    pub fn call(&self, name: &str, args: &Value, capture: Option<String>) -> Result<Value> {
        match name {
            "design_search" => self.search(args),
            "design_save" => self.save(args, capture),
            "design_view" => {
                let id = required(args, "id")?;
                if id.starts_with("bank-") {
                    return self.bank_view(id);
                }
                if !Attachment::valid_id(id) {
                    return Err("Invalid design reference id".into());
                }
                let db = self.open()?;
                let (title, tags, platform, source, image) = db.query_row(
                    "SELECT title,tags,platform,source,preview FROM screens WHERE id=?1",
                    [id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, Vec<u8>>(4)?,
                        ))
                    },
                )?;
                Ok(
                    json!({"id":id,"title":title,"tags":tags,"platform":platform,"source":source,
                    "image_mime":"image/jpeg","image_base64":STANDARD.encode(image)}),
                )
            }
            _ => Err("Unknown design tool".into()),
        }
    }

    fn save(&self, args: &Value, capture: Option<String>) -> Result<Value> {
        let title = required(args, "title")?;
        let tags = args["tags"].as_str().unwrap_or("").trim();
        let platform = required(args, "platform")?;
        let source = required(args, "source")?;
        if title.len() > 160 || tags.len() > 512 || !matches!(platform, "web" | "ios" | "android") {
            return Err("Expected title up to 160 bytes, tags up to 512 bytes and platform web, ios or android".into());
        }
        let bytes = match source {
            "viewport" if platform == "web" => STANDARD.decode(capture.ok_or("No viewport")?)?,
            "attachment" => {
                let index = args["attachment"]
                    .as_u64()
                    .and_then(|n| n.checked_sub(1))
                    .ok_or("Specify the attachment number starting at 1")?;
                let file = self
                    .inputs
                    .get(index as usize)
                    .and_then(Option::as_ref)
                    .ok_or(
                        "Attach the screenshot in this message and use its number starting at 1",
                    )?;
                if file.metadata()?.len() > crate::attachments::MAX_BYTES {
                    return Err("Image too large".into());
                }
                std::fs::read(file)?
            }
            _ => return Err("Use viewport for web only, or attachment for any platform".into()),
        };
        let preview = preview(&bytes)?;
        let id = format!("{:x}", Sha256::digest(&bytes));
        let mut db = self.open()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT OR REPLACE INTO screens VALUES (?1,?2,?3,?4,?5,?6)",
            params![id, title, tags, platform, source, preview],
        )?;
        let size: i64 =
            tx.query_row("SELECT sum(length(preview)) FROM screens", [], |r| r.get(0))?;
        if size > MAX_LIBRARY {
            return Err("Project reference previews exceed 256 MiB".into());
        }
        tx.commit()?;
        Ok(
            json!({"id":id,"title":title,"platform":platform,"source":source,"image_mime":"image/jpeg","image_base64":STANDARD.encode(preview)}),
        )
    }

    fn search(&self, args: &Value) -> Result<Value> {
        let platform = args["platform"].as_str().unwrap_or("");
        let scope = args["scope"].as_str().unwrap_or("all");
        let viewport = args["viewport"].as_str().unwrap_or("");
        if !matches!(scope, "all" | "saved" | "bank" | "directory") {
            return Err("Unknown search scope".into());
        }
        let limit = args["limit"].as_u64().unwrap_or(8).clamp(1, 20) as usize;
        let query = args["query"].as_str().unwrap_or("").to_lowercase();
        let words: Vec<_> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| {
                !matches!(
                    *w,
                    "" | "a" | "the" | "for" | "and" | "with" | "page" | "app" | "an" | "of" | "ui"
                )
            })
            .take(20)
            .collect();
        let mut hits = Vec::new();
        let mut add = |title: &str, tags: &str, platforms: &str, data: Value| {
            if !viewport.is_empty() && data["viewport"] != viewport {
                return;
            }
            if !platform.is_empty() && !platforms.split_whitespace().any(|p| p == platform) {
                return;
            }
            let score = if data["kind"] == "bank" {
                relevance::bank_score(
                    &query,
                    &words,
                    title,
                    tags,
                    data["screen"].as_str().unwrap_or_default(),
                    data["screen_annotation"].as_str(),
                )
            } else {
                let name = title.to_lowercase();
                let keywords = tags.to_lowercase();
                words
                    .iter()
                    .map(|w| {
                        if name.contains(*w) {
                            3
                        } else if keywords
                            .split(|c: char| !c.is_alphanumeric())
                            .any(|t| t.starts_with(w))
                        {
                            1
                        } else {
                            0
                        }
                    })
                    .sum()
            };
            if score > 0 || words.is_empty() {
                let priority = match data["kind"].as_str() {
                    Some("saved") => 3,
                    Some("bank") => 2,
                    _ => 1,
                };
                let desktop = data["viewport"] == "desktop";
                hits.push((std::cmp::Reverse((score, priority, desktop)), data));
            }
        };
        if matches!(scope, "bank" | "all") {
            for row in self.entries()? {
                let product = required(&row, "product")?;
                // The capture can be useful through its screen label alone.
                let tags = row["tags"].as_str().unwrap_or_default();
                let p = required(&row, "platform")?;
                let screen = row["screen"].as_str().unwrap_or("");
                let annotation = relevance::screen_annotation(&row);
                let mut hit = json!({
                    "kind":"bank","id":row["id"],"product":product,"title":format!("{product} · {screen}"),
                    "screen":screen,"tags":tags,"platform":p,"source":row["source"],"url":row["url"],
                    "viewport":row["viewport"],"captured":row["captured"]
                });
                if let Some(annotation) = annotation {
                    hit["screen_annotation"] = json!(annotation);
                }
                add(product, tags, p, hit);
            }
        }
        if matches!(scope, "saved" | "all") && self.db.is_file() {
            let db = self.open()?;
            let mut statement = db
                .prepare("SELECT id,title,tags,platform,source FROM screens ORDER BY rowid DESC")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let [id, title, tags, p, source] = [0, 1, 2, 3, 4].map(|i| row.get::<_, String>(i));
                let (id, title, tags, p, source) = (id?, title?, tags?, p?, source?);
                add(
                    &title,
                    &tags,
                    &p,
                    json!({"kind":"saved","id":id,"title":title,"tags":tags,"platform":p,"source":source}),
                );
            }
        }
        if matches!(scope, "all" | "directory") {
            for line in DIRECTORY.lines() {
                let mut fields = line.split('|');
                if let (Some(title), Some(domain), Some(platforms), Some(tags)) =
                    (fields.next(), fields.next(), fields.next(), fields.next())
                {
                    let mut product = json!({"kind":"product","title":title,"url":format!("https://{domain}/"),"platforms":platforms,"tags":tags});
                    let listing = match platform {
                        "ios" => Some("apps.apple.com"),
                        "android" => Some("play.google.com"),
                        _ => None,
                    };
                    if let Some(store) = listing {
                        product["listing_search"] =
                            json!(format!("site:{store} {title} app screenshots"));
                    }
                    add(title, tags, platforms, product);
                }
            }
        }
        // Break relevance ties by showing one screen per product first.
        let mut seen = std::collections::HashSet::new();
        hits.sort_by_cached_key(|(rank, row)| {
            let repeat = row["product"]
                .as_str()
                .is_some_and(|product| !seen.insert((*rank, product.to_owned())));
            (*rank, repeat)
        });
        Ok(
            json!({"matches":hits.len(),"results":hits.into_iter().take(limit).map(|(_,v)|v).collect::<Vec<_>>()}),
        )
    }
}

fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing {key}").into())
}

fn preview(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() as u64 > crate::attachments::MAX_BYTES {
        return Err("Image exceeds 20 MiB".into());
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    let image = reader.decode()?;
    let reduced = image
        .thumbnail(1600.min(image.width()), 1600.min(image.height()))
        .to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88).encode_image(&reduced)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_directory() {
        let mut domains = std::collections::HashSet::new();
        for line in DIRECTORY.lines() {
            let parts: Vec<_> = line.split('|').collect();
            assert_eq!(parts.len(), 4);
            assert!(domains.insert(parts[1]));
            assert!(
                parts[2]
                    .split_whitespace()
                    .all(|p| matches!(p, "ios" | "android" | "web"))
            );
        }
        let lib = Library::new(Path::new("."), Path::new("test"), &[]);
        let results = lib.search(&json!({"query":"banking onboarding","scope":"directory","platform":"ios","limit":3})).unwrap();
        assert_eq!(results["results"].as_array().unwrap().len(), 3);
        assert!(
            results["results"][0]["tags"]
                .as_str()
                .unwrap()
                .contains("banking")
        );
        assert_eq!(
            lib.search(&json!({"query":"vercel","platform":"android","scope":"directory"}))
                .unwrap()["matches"],
            0
        );
    }

    #[test]
    fn design_mobile_listing_queries() {
        let lib = Library::new(Path::new("."), Path::new("test"), &[]);
        for (platform, store) in [("ios", "apps.apple.com"), ("android", "play.google.com")] {
            let result = lib
                .search(&json!({"query":"Airbnb","scope":"directory","platform":platform}))
                .unwrap();
            assert_eq!(
                result["results"][0]["listing_search"],
                format!("site:{store} Airbnb app screenshots")
            );
        }
    }

    #[test]
    fn design_roundtrip() {
        let profile = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&profile).unwrap();
        let file = profile.join("screen.png");
        image::RgbImage::new(50, 90).save(&file).unwrap();
        let attachment = crate::attachments::attach_file(&profile, &file, None).unwrap();
        let lib = Library::new(&profile, Path::new("one"), &[attachment]);
        let args = json!({"title":"Checkout","tags":"payment sheet","platform":"ios","source":"attachment","attachment":1});
        let saved = lib.call("design_save", &args, None).unwrap();
        let id = &saved["id"];
        let again = lib.call("design_save", &args, None).unwrap();
        assert_eq!(id, &again["id"]);
        let reopened = Library::new(&profile, Path::new("one"), &[]);
        assert!(reopened.call("design_save", &args, None).is_err());
        let hits = reopened
            .search(&json!({"query":"sheet","scope":"saved","platform":"ios"}))
            .unwrap();
        assert_eq!(hits["matches"], 1);
        assert_eq!(&hits["results"][0]["id"], id);
        let view = reopened
            .call("design_view", &json!({"id":id}), None)
            .unwrap();
        assert_eq!(view["image_base64"], saved["image_base64"]);
        let other = Library::new(&profile, Path::new("two"), &[]);
        assert!(other.call("design_view", &json!({"id":id}), None).is_err());
        assert!(preview(b"bad").is_err());
        let capture = STANDARD.encode(std::fs::read(file).unwrap());
        let web = other
            .call(
                "design_save",
                &json!({"title":"Home","platform":"web","source":"viewport"}),
                Some(capture),
            )
            .unwrap();
        assert_eq!(web["source"], "viewport");
        std::fs::remove_dir_all(profile).unwrap();
    }
}
