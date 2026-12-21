//! Definitions and validation for the richer transcript cards.
use super::*;
use std::path::Path;

pub(super) fn definitions(names: [&str; 5]) -> [Value; 5] {
    let [model, video, statistics, table, dashboard] = names;
    let title = json!({"type":"string","maxLength":100});
    let metrics = json!({"type":"array","minItems":1,"maxItems":8,"items":{
        "type":"object","required":["label","value"],"properties":{
            "label":title,"value":{"type":"string","description":"Formatted observed value, including unit"},
            "badge":{"type":"string","description":"Optional measured change or share, including sign"},
            "tone":{"enum":["neutral","success","danger","accent","warning"]},
            "icon":{"enum":["trend","bars","time","issue","check","network","views","none"]},
            "chart":{"enum":["line","bar","none"]},
            "points":{"type":"array","maxItems":64,"items":{"type":"number"},"description":"Only actual ordered observations. Omit when unavailable."}
        }
    }});
    let columns = json!({"type":"array","minItems":2,"maxItems":12,"items":{"type":"string"}});
    let rows = json!({"type":"array","minItems":1,"maxItems":500,"items":{"type":"array","items":{"type":["string","number","boolean","null"]}}});
    [
        json!({"name":model,"description":"Show a square render of this chat's current 3D scene. Pass the PNG path returned by model_preview. Clicking opens the 3D canvas.","inputSchema":{"type":"object","required":["path","title"],"properties":{"title":title,"path":{"type":"string"}}}}),
        json!({"name":video,"description":"Present a finished local MP4, M4V or MOV in a playable card with modal playback. Supply a still image poster when available.","inputSchema":{"type":"object","required":["path"],"properties":{"title":title,"path":{"type":"string"},"poster":{"type":"string"}}}}),
        json!({"name":statistics,"description":"Use for statistics, KPI summaries, rates, totals and measured changes. Give each metric a concise label, formatted value and optional icon, badge and real trend series.","inputSchema":{"type":"object","required":["metrics"],"properties":{"metrics":metrics}}}),
        json!({"name":table,"description":"Interactive searchable, sortable table. Use for records to explore, filter or compare. Use Markdown for small static tables. tabs and filter are exact categorical column names. Defaults use low-cardinality columns.","inputSchema":{"type":"object","required":["columns","rows"],"properties":{"title":title,"columns":columns,"rows":rows,"tabs":{"type":"string"},"filter":{"type":"string"}}}}),
        json!({"name":dashboard,"description":"Only use when the user explicitly requests a dashboard or specifically references one. To combine findings with charts, test results, stats, comparisons, or tables into one cohesive answer, use show_composition instead. Each section is {component,args}, with args matching the corresponding show_* tool. Default arranges statistics, chart and table in that order (one each, at least two). Custom composes any supported sections in supplied order.","inputSchema":{"type":"object","required":["title","sections"],"properties":{"title":title,"layout":{"enum":["default","custom"]},"sections":{"type":"array","minItems":2,"maxItems":6,"items":{"type":"object","required":["component","args"],"properties":{"component":{"enum":["statistics","chart","table","tests","compare","callout","steps","model","video"]},"args":{"type":"object"}}}}}}}),
    ]
}

fn label(value: &Value, limit: usize) -> Result<&str, String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= limit && !s.contains(['\n', '\r']))
        .ok_or_else(|| format!("Expected a nonempty single line up to {limit} characters"))
}

fn media_path(raw: &Value, extensions: &[&str]) -> Result<Value, String> {
    let file = Path::new(raw.as_str().ok_or("Missing local path")?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !file.is_file()
        || !file
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| extensions.iter().any(|ext| s.eq_ignore_ascii_case(ext)))
    {
        return Err(format!("Expected a local {} file", extensions.join("/")));
    }
    Ok(json!(file))
}

pub(super) fn spec(kind: &str, a: &Value) -> Result<Value, String> {
    if a.to_string().len() > 256 * 1024 {
        return Err("Card exceeds 256 KiB. Summarize or select fewer rows.".into());
    }
    let mut out = json!({"component":kind});
    if a.get("title").is_some() || matches!(kind, "dashboard" | "model") {
        out["title"] = json!(label(&a["title"], 100)?);
    }
    match kind {
        "model" => out["path"] = media_path(&a["path"], &["png"])?,
        "video" => {
            out["path"] = media_path(&a["path"], &["mp4", "mov", "m4v"])?;
            if let Some(p) = a.get("poster") {
                out["poster"] = media_path(p, &["png", "jpg", "jpeg", "webp"])?;
            }
        }
        "statistics" => {
            let metrics = a["metrics"]
                .as_array()
                .filter(|v| (1..=8).contains(&v.len()))
                .ok_or("Supply 1–8 metrics")?;
            for m in metrics {
                label(&m["label"], 48)?;
                label(&m["value"], 32)?;
                if let Some(b) = m.get("badge") {
                    label(b, 18)?;
                }
                if let Some(p) = m.get("points")
                    && !p
                        .as_array()
                        .is_some_and(|v| v.len() <= 64 && v.iter().all(Value::is_number))
                {
                    return Err("Supply up to 64 numeric observations".into());
                }
                for (field, allowed) in [
                    (
                        "icon",
                        &[
                            "trend", "bars", "time", "issue", "check", "network", "views", "none",
                        ][..],
                    ),
                    (
                        "tone",
                        &["neutral", "success", "danger", "accent", "warning"],
                    ),
                    ("chart", &["line", "bar", "none"]),
                ] {
                    if let Some(v) = m.get(field)
                        && !v.as_str().is_some_and(|s| allowed.contains(&s))
                    {
                        return Err(format!("Unknown {field}"));
                    }
                }
            }
            out["metrics"] = a["metrics"].clone();
        }
        "table" => {
            let cols = a["columns"]
                .as_array()
                .filter(|v| (2..=12).contains(&v.len()))
                .ok_or("Supply 2–12 columns")?;
            for (i, col) in cols.iter().enumerate() {
                label(col, 48)?;
                if cols[..i].contains(col) {
                    return Err("Duplicate column".into());
                }
            }
            let rows = a["rows"]
                .as_array()
                .filter(|v| (1..=500).contains(&v.len()))
                .ok_or("Supply 1–500 rows")?;
            if !rows.iter().all(|r| {
                r.as_array().is_some_and(|r| {
                    r.len() == cols.len() && r.iter().all(|v| !(v.is_array() || v.is_object()))
                })
            }) {
                return Err("Each row needs one scalar per column".into());
            }
            if a.get("tabs").is_some() && a["tabs"] == a["filter"] {
                return Err("Use distinct columns for tabs and filter".into());
            }
            for key in ["tabs", "filter"] {
                if let Some(v) = a.get(key) {
                    if !cols.contains(v) {
                        return Err(format!("Unknown {key} column"));
                    }
                    out[key] = v.clone();
                }
            }
            out["columns"] = a["columns"].clone();
            out["rows"] = a["rows"].clone();
        }
        "dashboard" => {
            let layout = a
                .get("layout")
                .map_or(Some("default"), Value::as_str)
                .ok_or("Invalid layout")?;
            let sections = a["sections"]
                .as_array()
                .filter(|s| (2..=6).contains(&s.len()))
                .ok_or("Supply 2–6 sections")?;
            let mut cards = Vec::new();
            let order = ["statistics", "chart", "table"];
            for section in sections {
                let k = section["component"]
                    .as_str()
                    .ok_or("Missing section component")?;
                if layout == "default" {
                    if !order.contains(&k) || cards.iter().any(|c: &Value| c["component"] == k) {
                        return Err("Default layout takes one each of statistics, chart and table. Use custom for other combinations.".into());
                    }
                } else if layout != "custom" {
                    return Err("Use default or custom layout".into());
                }
                let args = &section["args"];
                cards.push(match k {
                    "statistics" | "table" | "model" | "video" => spec(k, args)?,
                    "chart" => chart_spec(args)?,
                    "tests" => tests_spec(args)?,
                    "compare" => compare_spec(args)?,
                    "callout" => callout_spec(args)?,
                    "steps" => {
                        let mut s = steps_spec(args)?;
                        s["kind"] = json!("guide");
                        s
                    }
                    _ => return Err("Unsupported dashboard section".into()),
                });
            }
            if layout == "default" {
                cards.sort_by_key(|c| order.iter().position(|k| c["component"] == *k));
            }
            out["layout"] = json!(layout);
            out["sections"] = Value::Array(cards);
        }
        _ => return Err("Unsupported component".into()),
    }
    // The engine extracts the final JSON line from the harness output tail.
    if out.to_string().len() >= keel_proto::OUTPUT_TAIL - 512 {
        return Err("Card exceeds the tool output limit. Select fewer rows or sections.".into());
    }
    Ok(out)
}

#[cfg(test)]
mod rich_cards {
    use super::*;
    #[test]
    fn tools_round_trip_and_dashboard_layouts() {
        let tools = ui_tools();
        for name in UI_TOOLS {
            assert!(tools.as_array().unwrap().iter().any(|t| t["name"] == name));
        }
        let metrics = json!({"metrics":[{"label":"Requests","value":"48,320","badge":"+18.4%","icon":"network","chart":"line","points":[1,4,2]}]});
        let table =
            json!({"columns":["Service","Time"],"rows":[["A",2],["B",10]],"tabs":"Service"});
        let mut args = json!({"title":"Traffic","sections":[{"component":"table","args":table},{"component":"statistics","args":metrics}]});
        let output = ui_call("mcp__keel-ui__show_dashboard", &args)
            .unwrap()
            .unwrap();
        let card: Value = serde_json::from_str(output.lines().last().unwrap()).unwrap();
        assert_eq!(card["sections"][0]["metrics"], metrics["metrics"]);
        args["layout"] = json!("custom");
        assert_eq!(
            spec("dashboard", &args).unwrap()["sections"][0]["component"],
            "table"
        );
        args["sections"][0]["component"] = json!("dashboard");
        assert!(spec("dashboard", &args).is_err());
    }

    #[test]
    fn reject_bad_inputs() {
        for (k, a) in [
            (
                "statistics",
                json!({"metrics":[{"label":"Rate","value":"99%","points":[true]}]}),
            ),
            ("table", json!({"columns":["A","B"],"rows":[[1]]})),
            (
                "table",
                json!({"columns":["A","B"],"rows":[[1,2]],"tabs":"C"}),
            ),
            ("video", json!({"path":"https://example.com/a.mp4"})),
            ("model", json!({"path":"Cargo.toml","title":"Cube"})),
        ] {
            assert!(spec(k, &a).is_err());
        }
        assert!(ui_call("show_stats", &json!({})).is_none());
    }
}
