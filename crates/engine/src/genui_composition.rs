//! The agent chooses a reading order and scannable native primitives; Keel
//! owns the grammar, validation invariants, and every widget.
use super::{cards, chart_spec, compare_spec, tests_spec};
use keel_proto::mcp::composition::{VERSION, validate_input_root, validate_spec};
use serde_json::{Value, json};

pub(super) fn definition(name: &str) -> Value {
    let chart_schema = json!({
        "type": "object", "additionalProperties": false,
        "required": ["component", "x", "labels", "series"],
        "properties": {
            "component": { "const": "chart" },
            "kind": { "type": "string", "enum": ["bar", "line"] },
            "title": { "type": "string", "maxLength": 100 },
            "unit": { "type": "string", "maxLength": 24 },
            "x": { "type": "string", "maxLength": 80 },
            "labels": { "type": "array", "minItems": 2, "maxItems": 50, "items": { "type": "string" } },
            "series": {
                "type": "array", "minItems": 1, "maxItems": 6,
                "items": {
                    "type": "object", "additionalProperties": false,
                    "required": ["name", "values"],
                    "properties": {
                        "name": { "type": "string", "maxLength": 80 },
                        "values": { "type": "array", "items": { "type": ["number", "null"] } }
                    }
                }
            },
            "headline": {
                "type": "object", "additionalProperties": false,
                "required": ["value"],
                "properties": {
                    "value": { "type": "string", "maxLength": 48 },
                    "label": { "type": "string", "maxLength": 80 },
                    "delta": { "type": "string", "maxLength": 40 },
                    "better": { "type": "string", "enum": ["higher", "lower", "neither"] }
                }
            },
            "reference": {
                "type": "object", "additionalProperties": false,
                "required": ["value"],
                "properties": {
                    "value": { "type": "number" },
                    "label": { "type": "string", "maxLength": 32 }
                }
            }
        }
    });
    let tests_schema = json!({
        "type": "object", "additionalProperties": false,
        "required": ["component", "passed", "failed"],
        "properties": {
            "component": { "const": "tests" },
            "command": { "type": "string", "maxLength": 240 },
            "passed": { "type": "integer", "minimum": 0 },
            "failed": { "type": "integer", "minimum": 0 },
            "skipped": { "type": "integer", "minimum": 0 },
            "not_run": { "type": "integer", "minimum": 0 },
            "failures": { "type": "array", "maxItems": 20, "items": { "type": "string", "maxLength": 160 } }
        }
    });
    let compare_schema = json!({
        "type": "object", "additionalProperties": false,
        "required": ["component", "columns"],
        "properties": {
            "component": { "const": "compare" },
            "columns": {
                "type": "array", "minItems": 2, "maxItems": 3,
                "items": {
                    "type": "object", "additionalProperties": false,
                    "required": ["title", "points"],
                    "properties": {
                        "title": { "type": "string", "maxLength": 80 },
                        "summary": { "type": "string", "maxLength": 180 },
                        "points": { "type": "array", "minItems": 1, "maxItems": 4, "items": { "type": "string", "maxLength": 180 } },
                        "recommended": { "type": "boolean" }
                    }
                }
            }
        }
    });
    let table_schema = json!({
        "type": "object", "additionalProperties": false,
        "required": ["component", "columns", "rows"],
        "properties": {
            "component": { "const": "table" },
            "title": { "type": "string", "maxLength": 100 },
            "columns": { "type": "array", "minItems": 2, "maxItems": 12, "items": { "type": "string", "maxLength": 48 } },
            "rows": { "type": "array", "minItems": 1, "maxItems": 50, "items": { "type": "array", "items": { "type": ["string", "number", "boolean", "null"] } } },
            "tabs": { "type": "string" },
            "filter": { "type": "string" }
        }
    });
    let stats_schema = json!({
        "type": "object", "additionalProperties": false,
        "required": ["component", "metrics"],
        "properties": {
            "component": { "const": "statistics" },
            "title": { "type": "string", "maxLength": 100 },
            "metrics": {
                "type": "array", "minItems": 1, "maxItems": 8,
                "items": {
                    "type": "object", "additionalProperties": false,
                    "required": ["label", "value"],
                    "properties": {
                        "label": { "type": "string", "maxLength": 48 },
                        "value": { "type": "string", "maxLength": 32 },
                        "badge": { "type": "string", "maxLength": 18 },
                        "tone": { "type": "string", "enum": ["neutral", "success", "danger", "accent", "warning"] },
                        "icon": { "type": "string", "enum": ["trend", "bars", "time", "issue", "check", "network", "views", "none"] },
                        "chart": { "type": "string", "enum": ["line", "bar", "none"] },
                        "points": { "type": "array", "maxItems": 64, "items": { "type": "number" } }
                    }
                }
            }
        }
    });
    let card_schema = json!({
        "description": "Set component plus that card's fields directly on this object (NOT inside args).",
        "anyOf": [chart_schema, tests_schema, compare_schema, table_schema, stats_schema]
    });
    let child = json!({
        "type": "object", "required": ["kind"], "additionalProperties": false,
        "properties": {
            "kind": { "type": "string", "enum": ["stack", "row", "text", "card", "verdict", "facts", "target_bar", "disclosure", "tabs", "timeline", "matrix"] },
            "role": { "type": "string", "enum": ["heading", "body", "caption"], "description": "text only; default body." },
            "text": { "type": "string", "maxLength": 1000, "description": "Plain literal text (no backticks or Markdown) for text or verdict takeaway (verdict max 220)." },
            "tone": { "type": "string", "enum": ["pass", "hold", "incomplete", "insufficient", "info", "neutral"], "description": "verdict status tone." },
            "label": { "type": "string", "maxLength": 64, "description": "Short status label for verdict (max 48) or measure label for target_bar (max 64)." },
            "scope": { "type": "string", "maxLength": 160, "description": "Optional verdict scope caveat." },
            "items": { "type": "array", "minItems": 1, "maxItems": 10, "items": { "type": "object" }, "description": "facts (1-8: {label,value,delta?,tone?,note?}), tabs (2-4: {label,badge?,children:[1-6]}), or timeline (2-10: {label,title,detail?,tone?})." },
            "value": { "type": "number", "description": "target_bar observed nonnegative number." },
            "target": { "type": "number", "description": "target_bar positive target/limit number." },
            "max": { "type": "number", "description": "Optional target_bar axis max (>= value, target, baseline)." },
            "unit": { "type": "string", "maxLength": 16, "description": "Optional target_bar unit (e.g. s, ms, %)." },
            "direction": { "type": "string", "enum": ["lower_is_better", "higher_is_better"], "description": "target_bar direction." },
            "delta": { "type": "string", "maxLength": 32, "description": "Optional target_bar delta vs baseline/target." },
            "baseline": { "type": "number", "description": "Optional target_bar reference tick." },
            "baseline_label": { "type": "string", "maxLength": 32 },
            "status": { "type": "string", "enum": ["met", "failed", "not_run", "unknown"], "description": "Optional target_bar status; must match value vs target." },
            "title": { "type": "string", "maxLength": 80, "description": "disclosure summary title." },
            "columns": { "type": "array", "minItems": 1, "maxItems": 4, "items": { "type": "object" }, "description": "matrix only: 1–4 {label, recommended?} columns." },
            "rows": { "type": "array", "minItems": 1, "maxItems": 10, "items": { "type": "object" }, "description": "matrix only: 1–10 {label, role?, cells:[{value, status?, note?}]} rows matching columns length." },
            "badge": { "type": "string", "maxLength": 24, "description": "Optional disclosure right-side count/status tag." },
            "default_open": { "type": "boolean", "description": "disclosure initial state; default false." },
            "card": card_schema,
            "children": { "type": "array", "minItems": 1, "maxItems": 8, "items": { "type": "object", "description": "Nested composition node." }, "description": "stack (1–8), row (1–2, must include visual/structured content), or disclosure (1–6)." }
        }
    });
    let root_schema = json!({
        "type": "object", "required": ["kind", "children"], "additionalProperties": false,
        "properties": {
            "kind": { "type": "string", "enum": ["row", "stack"] },
            "children": { "type": "array", "minItems": 1, "maxItems": 8, "items": child }
        },
        "description": "Up to 4 layout levels, 36 nodes, 16 KiB. Example: {\"kind\":\"stack\",\"children\":[{\"kind\":\"verdict\",\"tone\":\"hold\",\"label\":\"Hold Candidate\",\"text\":\"Faster and under the 75 s limit, but one required check failed.\"},{\"kind\":\"target_bar\",\"label\":\"Build time\",\"value\":61,\"target\":75,\"baseline\":92,\"baseline_label\":\"Baseline\",\"unit\":\"s\",\"direction\":\"lower_is_better\",\"delta\":\"-31 s vs Baseline\",\"status\":\"met\"},{\"kind\":\"card\",\"card\":{\"component\":\"tests\",\"passed\":11,\"failed\":1,\"failures\":[\"keyboard_focus_visible\"]}},{\"kind\":\"disclosure\",\"title\":\"Details & notes\",\"badge\":\"2 items\",\"children\":[{\"kind\":\"text\",\"role\":\"body\",\"text\":\"Baseline took 92 s. Rerun focus check after fix.\"}]}]}"
    });
    json!({
        "name": name,
        "description": "Compose one sleek, scannable native answer whenever the reader needs two or more kinds of information together (takeaway + evidence + optional collapsible detail). Always wrap the tree in {\"root\": {\"kind\": \"stack\"|\"row\", \"children\": [...]}}. Use `verdict` to lead with a clear state + takeaway; `target_bar` (compact bullet bar) instead of a huge chart when comparing a value against a target/limit; `facts` for 1–8 crisp key-value metrics; `disclosure` to collapse secondary details/logs; `tabs` (2–4) to switch alternate slices without stacking tall panels; `timeline` (2–10) for ordered events or Was -> Now corrections; `matrix` for 1–4 candidate comparison grids with required/context rows and status cells; and `card` for charts (supports optional `reference` threshold line), tests (supports `not_run`), tables, stats, or compare. Prefer this over show_dashboard unless the user explicitly asks for a dashboard. Never put two plain text columns in a row. All text is plain literal (no backticks/Markdown). Do not add a caption repeating that data is agent-reported/unverified; Keel appends one provenance footer automatically when cards/metrics are present. Keep simple answers in prose and single views in their standalone card.",
        "inputSchema": {
            "type": "object", "required": ["root"], "additionalProperties": false,
            "properties": { "root": root_schema }
        }
    })
}

// validate_input_root established a closed, bounded grammar. Reuse the
// standalone native card normalizers for card leaves and trim literal strings.
fn normalize(n: &Value) -> Result<Value, String> {
    let kind = n["kind"].as_str().ok_or("Missing node kind")?;
    match kind {
        "row" | "stack" => {
            let children = n["children"]
                .as_array()
                .ok_or("Expected child nodes")?
                .iter()
                .map(normalize)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!({"kind": kind, "children": children}))
        }
        "disclosure" => {
            let children = n["children"]
                .as_array()
                .ok_or("Expected disclosure children")?
                .iter()
                .map(normalize)
                .collect::<Result<Vec<_>, _>>()?;
            let mut out = json!({
                "kind": "disclosure",
                "title": n["title"].as_str().ok_or("Missing title")?.trim(),
                "default_open": n["default_open"].as_bool().unwrap_or(false),
                "children": children,
            });
            if let Some(badge) = n["badge"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out["badge"] = json!(badge);
            }
            Ok(out)
        }
        "verdict" => {
            let mut out = json!({
                "kind": "verdict",
                "tone": n["tone"].as_str().ok_or("Missing verdict tone")?,
                "label": n["label"].as_str().ok_or("Missing verdict label")?.trim(),
                "text": n["text"].as_str().ok_or("Missing verdict text")?.trim(),
            });
            if let Some(scope) = n["scope"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out["scope"] = json!(scope);
            }
            Ok(out)
        }
        "facts" => {
            let items: Vec<Value> = n["items"]
                .as_array()
                .ok_or("Expected fact items")?
                .iter()
                .map(|item| {
                    let mut out = json!({
                        "label": item["label"].as_str().unwrap_or_default().trim(),
                        "value": item["value"].as_str().unwrap_or_default().trim(),
                    });
                    for key in ["delta", "note"] {
                        if let Some(s) = item[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            out[key] = json!(s);
                        }
                    }
                    if let Some(tone) = item["tone"].as_str() {
                        out["tone"] = json!(tone);
                    }
                    out
                })
                .collect();
            Ok(json!({"kind": "facts", "items": items}))
        }
        "tabs" => {
            let items = n["items"]
                .as_array()
                .ok_or("Expected tab items")?
                .iter()
                .map(|tab| {
                    let children = tab["children"]
                        .as_array()
                        .ok_or("Expected tab children")?
                        .iter()
                        .map(normalize)
                        .collect::<Result<Vec<_>, _>>()?;
                    let mut out = json!({
                        "label": tab["label"].as_str().ok_or("Missing tab label")?.trim(),
                        "children": children,
                    });
                    if let Some(badge) =
                        tab["badge"].as_str().map(str::trim).filter(|s| !s.is_empty())
                    {
                        out["badge"] = json!(badge);
                    }
                    Ok(out)
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(json!({"kind": "tabs", "items": items}))
        }
        "timeline" => {
            let items: Vec<Value> = n["items"]
                .as_array()
                .ok_or("Expected timeline items")?
                .iter()
                .map(|item| {
                    let mut out = json!({
                        "label": item["label"].as_str().unwrap_or_default().trim(),
                        "title": item["title"].as_str().unwrap_or_default().trim(),
                    });
                    if let Some(detail) = item["detail"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        out["detail"] = json!(detail);
                    }
                    if let Some(tone) = item["tone"].as_str() {
                        out["tone"] = json!(tone);
                    }
                    out
                })
                .collect();
            Ok(json!({"kind": "timeline", "items": items}))
        }
        "matrix" => {
            let columns: Vec<Value> = n["columns"]
                .as_array()
                .ok_or("Expected matrix columns")?
                .iter()
                .map(|c| {
                    let mut out = json!({
                        "label": c["label"].as_str().unwrap_or_default().trim(),
                    });
                    if c["recommended"] == true {
                        out["recommended"] = json!(true);
                    }
                    out
                })
                .collect();
            let rows: Vec<Value> = n["rows"]
                .as_array()
                .ok_or("Expected matrix rows")?
                .iter()
                .map(|r| {
                    let cells: Vec<Value> = r["cells"]
                        .as_array()
                        .unwrap_or(&Vec::new())
                        .iter()
                        .map(|cell| {
                            let mut c_out = json!({
                                "value": cell["value"].as_str().unwrap_or_default().trim(),
                            });
                            if let Some(status) = cell["status"].as_str() {
                                c_out["status"] = json!(status);
                            }
                            if let Some(note) = cell["note"]
                                .as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                c_out["note"] = json!(note);
                            }
                            c_out
                        })
                        .collect();
                    let mut r_out = json!({
                        "label": r["label"].as_str().unwrap_or_default().trim(),
                        "cells": cells,
                    });
                    if let Some(role) = r["role"].as_str() {
                        r_out["role"] = json!(role);
                    }
                    r_out
                })
                .collect();
            Ok(json!({"kind": "matrix", "columns": columns, "rows": rows}))
        }
        "target_bar" => {
            let mut out = json!({
                "kind": "target_bar",
                "label": n["label"].as_str().ok_or("Missing target_bar label")?.trim(),
                "value": n["value"],
                "target": n["target"],
            });
            for key in ["max", "baseline", "direction", "status"] {
                if let Some(val) = n.get(key) {
                    out[key] = val.clone();
                }
            }
            for key in ["unit", "delta", "baseline_label"] {
                if let Some(s) = n[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    out[key] = json!(s);
                }
            }
            Ok(out)
        }
        "text" => Ok(json!({
            "kind": "text",
            "role": n["role"].as_str().unwrap_or("body"),
            "text": n["text"].as_str().ok_or("Missing text")?.trim(),
        })),
        "card" => {
            let c = &n["card"];
            let card = match c["component"].as_str() {
                Some("chart") => chart_spec(c)?,
                Some("compare") => compare_spec(c)?,
                Some("tests") => tests_spec(c)?,
                Some(k @ ("table" | "statistics")) => cards::spec(k, c)?,
                _ => return Err("Unsupported composition card".into()),
            };
            Ok(json!({"kind": "card", "card": card}))
        }
        _ => Err("Invalid node".into()),
    }
}

pub(super) fn spec(args: &Value) -> Result<Value, String> {
    let Some(obj) = args.as_object() else {
        return Err("Expected an object with a single 'root' key: {\"root\":{\"kind\":\"stack\"|\"row\",\"children\":[...]}}.".into());
    };
    if obj.len() != 1 || !obj.contains_key("root") {
        let keys: Vec<_> = obj.keys().map(String::as_str).collect();
        let got = if keys.is_empty() {
            "none".to_string()
        } else {
            keys.join(", ")
        };
        return Err(format!(
            "Wrap the layout inside a single 'root' key (got keys: {got}). Expected: {{\"root\":{{\"kind\":\"stack\"|\"row\",\"children\":[...]}}}}."
        ));
    }
    validate_input_root(&args["root"])?;
    let result = json!({"component": "composition", "version": VERSION, "root": normalize(&args["root"])?});
    validate_spec(&result)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genui::{ui_call, ui_tools};
    use keel_proto::mcp::composition::validate_root;

    fn text_node(s: &str) -> Value {
        json!({"kind":"text","text":s})
    }
    fn stack(children: Vec<Value>) -> Value {
        json!({"kind":"stack","children":children})
    }
    fn leaf(card: Value) -> Value {
        json!({"kind":"card","card":card})
    }

    #[test]
    fn composition_discovery_dispatch_and_all_native_leaves_round_trip() {
        let schemas = ui_tools();
        assert_eq!(
            schemas
                .as_array()
                .unwrap()
                .iter()
                .filter(|s| s["name"] == "show_composition")
                .count(),
            1
        );
        let leaves = [
            json!({"component":"chart","kind":"bar","x":"release","labels":["A","B"],"series":[{"name":"p95 ms","values":[30,17]}]}),
            json!({"component":"tests","passed":21,"failed":0}),
            json!({"component":"compare","columns":[{"title":"A","points":["Small change"]},{"title":"B","points":["Longer rollout"]}]}),
            json!({"component":"table","columns":["Option","Count"],"rows":[["A",3]]}),
            json!({"component":"statistics","metrics":[{"label":"Duration","value":"8s","chart":"line","points":[4,8]}]}),
        ];
        let args = json!({"root":stack(vec![text_node(" Findings "),json!({"kind":"row","children":[stack(leaves[..2].iter().cloned().map(leaf).collect()),stack(leaves[2..].iter().cloned().map(leaf).collect())]})])});
        let result = ui_call("mcp__keel-ui__show_composition", &args)
            .unwrap()
            .unwrap();
        let card: Value = serde_json::from_str(result.lines().last().unwrap()).unwrap();
        assert!(validate_spec(&card).is_ok());
        assert_eq!(card["version"], VERSION);
        assert_eq!(
            card["root"]["children"][0],
            json!({"kind":"text","role":"body","text":"Findings"})
        );
        let mut actual = Vec::new();
        for col in card["root"]["children"][1]["children"].as_array().unwrap() {
            actual.extend(
                col["children"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|n| n["card"].clone()),
            );
        }
        for (input, output) in leaves.into_iter().zip(actual) {
            let standalone = ui_call(
                &format!("show_{}", input["component"].as_str().unwrap()),
                &input,
            )
            .unwrap()
            .unwrap();
            assert_eq!(
                output,
                serde_json::from_str::<Value>(standalone.lines().last().unwrap()).unwrap()
            );
        }
        for name in [
            "other__show_composition",
            "mcp__other__keel-ui__show_composition",
            "show_composition_extra",
        ] {
            assert!(ui_call(name, &args).is_none());
        }
    }

    #[test]
    fn composition_v2_primitives_round_trip_and_enforce_target_honesty() {
        let root = stack(vec![
            json!({"kind":"verdict","tone":"hold","label":"Hold Candidate","text":"Faster and under limit, but one check failed.","scope":"Recommendation only."}),
            json!({"kind":"target_bar","label":"Build time","value":61,"target":75,"baseline":92,"baseline_label":"Baseline","unit":"s","direction":"lower_is_better","delta":"-31 s vs Baseline","status":"met"}),
            json!({"kind":"facts","items":[
                {"label":"Passed","value":"11 / 12","tone":"warning"},
                {"label":"Failed","value":"1","note":"keyboard_focus_visible","tone":"danger"}
            ]}),
            json!({"kind":"disclosure","title":"Rerun notes","badge":"1 item","children":[
                text_node("Fix focus ring and rerun.")
            ]}),
        ]);
        let out = spec(&json!({"root": root})).unwrap();
        assert_eq!(out["version"], 2);
        assert!(validate_spec(&out).is_ok());

        // Legacy v1 rejects v2-only nodes so old contracts stay exact.
        assert!(validate_spec(&json!({"component":"composition","version":1,"root":root})).is_err());

        // Contradictory target_bar status is rejected.
        let bad_met = stack(vec![json!({
            "kind":"target_bar","label":"Build time","value":92,"target":75,
            "direction":"lower_is_better","status":"met"
        })]);
        assert!(spec(&json!({"root": bad_met})).unwrap_err().contains("failed"));

        let bad_failed = stack(vec![json!({
            "kind":"target_bar","label":"Build time","value":61,"target":75,
            "direction":"lower_is_better","status":"failed"
        })]);
        assert!(spec(&json!({"root": bad_failed})).unwrap_err().contains("met"));
    }

    #[test]
    fn composition_phase2_tabs_timeline_reference_and_not_run_round_trip() {
        let root = stack(vec![
            json!({"kind":"timeline","items":[
                {"label":"Was","title":"92 s build","detail":"Old toolchain","tone":"warning"},
                {"label":"Now","title":"61 s build","detail":"1 failure remaining","tone":"info"}
            ]}),
            json!({"kind":"tabs","items":[
                {"label":"Trend","badge":"5d","children":[
                    leaf(json!({
                        "component":"chart","kind":"line","x":"Day","unit":"ms",
                        "labels":["Mon","Tue","Wed"],
                        "series":[{"name":"Median","values":[142,null,115]}],
                        "reference":{"value":130,"label":"130 ms SLA"}
                    }))
                ]},
                {"label":"Checks","badge":"1 fail","children":[
                    leaf(json!({
                        "component":"tests","passed":11,"failed":8,"skipped":1,"not_run":2,
                        "failures":["f1","f2","f3","f4","f5","f6","f7","f8"]
                    }))
                ]}
            ]}),
        ]);
        let out = spec(&json!({"root": root})).unwrap();
        assert_eq!(out["version"], 2);
        assert!(validate_spec(&out).is_ok());
        assert_eq!(out["root"]["children"][1]["items"][0]["children"][0]["card"]["reference"]["value"], 130.0);
        assert_eq!(out["root"]["children"][1]["items"][1]["children"][0]["card"]["not_run"], 2);
        assert_eq!(out["root"]["children"][1]["items"][1]["children"][0]["card"]["failures"].as_array().unwrap().len(), 8);

        // Legacy v1 rejects Phase 2 nodes too.
        assert!(validate_spec(&json!({"component":"composition","version":1,"root":root})).is_err());

        // Tabs need 2-4 items and timeline needs 2-10 items.
        assert!(spec(&json!({"root":stack(vec![json!({"kind":"tabs","items":[{"label":"Only","children":[text_node("a")]}]})])})).is_err());
        assert!(spec(&json!({"root":stack(vec![json!({"kind":"timeline","items":[{"label":"One","title":"Only"}]})])})).is_err());
        assert!(spec(&json!({"root":stack(vec![leaf(json!({"component":"chart","x":"d","labels":["a","b"],"series":[{"name":"s","values":[1,2]}],"reference":{"value":"bad"}}))])})).is_err());

        // Matrix accepts 1-4 columns and enforces matching cell count & single recommendation.
        let mat = stack(vec![json!({
            "kind":"matrix",
            "columns":[
                {"label":"A"},
                {"label":"B","recommended":true},
                {"label":"C"}
            ],
            "rows":[
                {"label":"Build time","role":"required","cells":[
                    {"value":"92 s","status":"failed"},
                    {"value":"61 s","status":"met"},
                    {"value":"74 s","status":"met"}
                ]}
            ]
        })]);
        assert!(spec(&json!({"root": mat})).is_ok());
        let mismatch = stack(vec![json!({
            "kind":"matrix",
            "columns":[{"label":"A"},{"label":"B"}],
            "rows":[{"label":"R","cells":[{"value":"1"}]}]
        })]);
        assert!(spec(&json!({"root": mismatch})).is_err());
    }

    #[test]
    fn composition_rejects_text_only_rows_and_guides_flattened_card_fields() {
        let two_text_cols = json!({"kind":"row","children":[text_node("Perf"),text_node("QA")]});
        let err = spec(&json!({"root":two_text_cols})).unwrap_err();
        assert!(err.contains("stack") && err.contains("compare"), "{err}");
        // Existing persisted v1 trees stay readable for transcript replay.
        assert!(validate_spec(&json!({"component":"composition","version":1,"root":two_text_cols})).is_ok());

        let dashboard_shape = stack(vec![leaf(json!({"component":"tests","args":{"passed":1,"failed":0}}))]);
        let err = spec(&json!({"root":dashboard_shape})).unwrap_err();
        assert!(err.contains("args") && err.contains("directly alongside"), "{err}");

        let err = spec(&json!({"kind":"stack","children":[text_node("no wrapper")]})).unwrap_err();
        assert!(err.contains("single 'root' key") && err.contains("kind, children"), "{err}");

        let err = spec(&json!({"root":text_node("no root layout")})).unwrap_err();
        assert!(err.contains("root node must be") && err.contains("text"), "{err}");
    }

    #[test]
    fn composition_fails_closed_before_presentation_or_actions() {
        let mut bad: Vec<Value> = [
            "commands",
            "choices",
            "mr",
            "plan",
            "design_frame",
            "images",
            "files",
            "video",
            "dashboard",
            "composition",
            "html",
            "verification",
        ]
        .into_iter()
        .map(|k| leaf(json!({"component":k})))
        .collect();
        bad.extend([
            json!({"kind":"text","text":"Click","onclick":"run"}),
            json!({"kind":"text","text":"See more","role":"trusted"}),
            json!({"kind":"text","text":"Title\nline","role":"heading"}),
            json!({"kind":"verdict","tone":"verified","label":"OK","text":"Nope"}),
            json!({"kind":"target_bar","label":"T","value":-1,"target":10}),
            leaf(json!({"component":"tests","passed":1,"failed":0,"verified":true})),
            leaf(json!({"component":"tests","passed":u64::MAX,"failed":1})),
            leaf(json!({"component":"tests","passed":true,"failed":1})),
            leaf(json!({"component":"tests","passed":1,"failed":0,"failures":["not run"]})),
            leaf(json!({"component":"chart","labels":["x","y"],"series":[{"name":"qty","values":["bad",4]}]})),
            leaf(json!({"component":"table","columns":["A","B"],"rows":[[{"url":"https://example.test"},3]]})),
            leaf(json!({"component":"statistics","metrics":[{"label":"One","value":"1","action":"publish"}]})),
            leaf(json!({"component":"compare","columns":[{"title":"A","points":["a"],"href":"file:///a"},{"title":"B","points":["b"]}]})),
            json!({"kind":"row","children":[text_node("1"),text_node("2"),text_node("3")]}),
        ]);
        for n in bad {
            let root = stack(vec![n]);
            let persisted = json!({"component":"composition","version":VERSION,"root":root});
            assert!(validate_spec(&persisted).is_err(), "{persisted}");
            assert!(spec(&json!({"root":root})).is_err());
        }
        for arg in [
            json!({"root":text_node("no root layout")}),
            json!({"root":stack(vec![])}),
            json!({"root":stack(vec![text_node("body")]),"script":"x"}),
        ] {
            assert!(spec(&arg).is_err());
        }
    }

    #[test]
    fn composition_rejects_unreadable_sizes_and_future_versions() {
        let line = text_node(&"x".repeat(1000));
        let mut deep = line.clone();
        for _ in 0..5 {
            deep = stack(vec![deep]);
        }
        assert!(validate_root(&deep).is_err());
        let wide = stack(vec![line.clone(); 9]);
        assert!(validate_root(&wide).is_err());
        let many = stack(vec![stack(vec![text_node("x"); 7]); 5]);
        assert!(validate_root(&many).is_err());
        let over_bytes = stack(vec![stack(vec![line.clone(); 6]); 3]);
        assert!(validate_root(&over_bytes).is_err());
        let mut at_limit = json!({"component":"composition","version":VERSION,"root":stack(vec![stack(vec![text_node("x");7]),stack(vec![text_node("y");7]),stack(vec![text_node("z");6])])});
        assert!(validate_spec(&at_limit).is_ok());
        at_limit["version"] = json!(3);
        assert!(validate_spec(&at_limit).is_err());
        at_limit["version"] = json!(VERSION);
        at_limit["approved"] = json!(true);
        assert!(validate_spec(&at_limit).is_err());
    }
}
