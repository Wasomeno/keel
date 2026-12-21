//! Closed, versioned grammar shared by the tool, transcript store, and renderer.
//! It describes presentation only: no IDs, host state, actions, URLs, or media fields.
//! Version 1 stays readable for transcript replay; version 2 adds four calm,
//! scannable primitives (`verdict`, `facts`, `target_bar`, and `disclosure`).
use serde_json::Value;

pub const VERSION: u64 = 2;
pub const LEGACY_VERSION: u64 = 1;
pub const MAX_NODES: usize = 36;
pub const MAX_LAYOUT_DEPTH: usize = 4;
pub const MAX_BYTES: usize = 16 * 1024;

type Check = Result<(), String>;

fn fields(v: &Value, allowed: &[&str], context: &str) -> Check {
    let o = v
        .as_object()
        .ok_or_else(|| format!("Expected an object for {context}"))?;
    if let Some(extra) = o.keys().find(|k| !allowed.contains(&k.as_str())) {
        if context == "card" && extra == "args" {
            return Err(
                "Unexpected field 'args' in card. Put card fields directly alongside 'component' (for example {\"component\":\"tests\",\"passed\":12,\"failed\":0})."
                    .into(),
            );
        }
        return Err(format!(
            "Unexpected field '{extra}' in {context}; allowed fields: {}",
            allowed.join(", ")
        ));
    }
    Ok(())
}

fn array(v: &Value, min: usize, max: usize) -> Result<&[Value], String> {
    v.as_array()
        .filter(|a| (min..=max).contains(&a.len()))
        .map(Vec::as_slice)
        .ok_or_else(|| format!("Expected {min}–{max} items"))
}

// Body text may contain line breaks. Titles/labels must not. These are literal
// native text, never parsed as HTML, Markdown links, or app event handlers.
fn string(v: &Value, limit: usize, required_text: bool, multiline: bool) -> Check {
    let s = v.as_str().ok_or("Expected text")?;
    if s.len() > 4 * limit
        || s.chars().count() > limit
        || (required_text && s.trim().is_empty())
        || s.chars()
            .any(|c| c.is_control() && !(multiline && c == '\n'))
    {
        return Err(format!("Expected plain text up to {limit} characters"));
    }
    Ok(())
}

fn string_field(
    v: &Value,
    field: &str,
    limit: usize,
    required_text: bool,
    multiline: bool,
) -> Check {
    let s = v
        .as_str()
        .ok_or_else(|| format!("Expected text for '{field}'"))?;
    let count = s.chars().count();
    if s.len() > 4 * limit
        || count > limit
        || (required_text && s.trim().is_empty())
        || s.chars()
            .any(|c| c.is_control() && !(multiline && c == '\n'))
    {
        return Err(format!(
            "Expected plain text up to {limit} characters for '{field}' (got {count})"
        ));
    }
    Ok(())
}

fn opt_string(v: &Value, k: &str, max: usize) -> Check {
    if let Some(s) = v.get(k) {
        string_field(s, k, max, false, false)?;
    }
    Ok(())
}

fn opt_enum(v: &Value, k: &str, values: &[&str]) -> Check {
    if let Some(s) = v.get(k)
        && !s.as_str().is_some_and(|s| values.contains(&s))
    {
        return Err(format!("Unknown {k}; use {}", values.join(", ")));
    }
    Ok(())
}

fn number(v: &Value) -> bool {
    // Keeps renderer arithmetic finite even when computing differences/domains.
    v.as_f64().is_some_and(|n| n.is_finite() && n.abs() <= 1e30)
}

fn chart(c: &Value) -> Check {
    fields(
        c,
        &[
            "component",
            "kind",
            "title",
            "unit",
            "x",
            "labels",
            "series",
            "headline",
            "reference",
        ],
        "card",
    )?;
    opt_enum(c, "kind", &["bar", "line"])?;
    for (k, n) in [("title", 100), ("unit", 24), ("x", 80)] {
        opt_string(c, k, n)?;
    }
    let labels = array(&c["labels"], 2, 50)?;
    for s in labels {
        string(s, 80, true, false)?;
    }
    for series in array(&c["series"], 1, 6)? {
        fields(series, &["name", "values"], "chart series")?;
        string(&series["name"], 80, true, false)?;
        let values = array(&series["values"], labels.len(), labels.len())?;
        if values.iter().any(|v| !v.is_null() && !number(v))
            || values.iter().filter(|v| number(v)).count() < 2
        {
            return Err("Chart needs at least two numbers per series; use null for gaps".into());
        }
    }
    if let Some(h) = c.get("headline") {
        fields(h, &["value", "label", "delta", "better"], "chart headline")?;
        string(&h["value"], 48, true, false)?;
        opt_string(h, "label", 80)?;
        opt_string(h, "delta", 40)?;
        opt_enum(h, "better", &["higher", "lower", "neither"])?;
    }
    if let Some(r) = c.get("reference") {
        fields(r, &["value", "label"], "chart reference")?;
        if !number(&r["value"]) {
            return Err("chart reference 'value' must be a finite number".into());
        }
        opt_string(r, "label", 32)?;
    }
    Ok(())
}

fn compare(c: &Value) -> Check {
    fields(c, &["component", "columns"], "card")?;
    let mut recommendations = 0;
    for col in array(&c["columns"], 2, 3)? {
        fields(
            col,
            &["title", "summary", "points", "recommended"],
            "compare column",
        )?;
        string(&col["title"], 80, true, false)?;
        opt_string(col, "summary", 180)?;
        if let Some(r) = col.get("recommended") {
            if r.as_bool().ok_or("Recommended must be boolean")? {
                recommendations += 1;
            }
        }
        for p in array(&col["points"], 1, 4)? {
            string(p, 180, true, false)?;
        }
    }
    if recommendations > 1 {
        return Err("Recommend at most one option".into());
    }
    Ok(())
}

fn test_summary(c: &Value) -> Check {
    fields(
        c,
        &[
            "component",
            "command",
            "passed",
            "failed",
            "skipped",
            "not_run",
            "failures",
        ],
        "card",
    )?;
    // Displayed command text is inert. These are *reported* counts only.
    opt_string(c, "command", 240)?;
    let count = |v: &Value| {
        v.as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("Test counts must be nonnegative 32-bit integers")
    };
    let passed = count(&c["passed"])?;
    let failed = count(&c["failed"])?;
    let skipped = c.get("skipped").map(count).transpose()?.unwrap_or_default();
    let not_run = c.get("not_run").map(count).transpose()?.unwrap_or_default();
    if u64::from(passed) + u64::from(failed) + u64::from(skipped) + u64::from(not_run) == 0 {
        return Err("Empty test run".into());
    }
    if let Some(items) = c.get("failures") {
        for f in array(items, 0, 20.min(failed as usize))? {
            string(f, 160, true, false)?;
        }
    }
    Ok(())
}

fn table(c: &Value) -> Check {
    fields(
        c,
        &["component", "title", "columns", "rows", "tabs", "filter"],
        "card",
    )?;
    opt_string(c, "title", 100)?;
    let columns = array(&c["columns"], 2, 12)?;
    for (i, col) in columns.iter().enumerate() {
        string(col, 48, true, false)?;
        if columns[..i].contains(col) {
            return Err("Duplicate table column".into());
        }
    }
    for k in ["tabs", "filter"] {
        if c.get(k).is_some_and(|v| !columns.contains(v)) {
            return Err(format!("Unknown {k} column"));
        }
    }
    if c.get("tabs").is_some() && c["tabs"] == c["filter"] {
        return Err("Use distinct tabs and filter columns".into());
    }
    for row in array(&c["rows"], 1, 50)? {
        for cell in array(row, columns.len(), columns.len())? {
            if cell.is_string() {
                string(cell, 300, false, false)?;
            } else if !cell.is_null() && !cell.is_boolean() && !number(cell) {
                return Err("Table cells must be scalar".into());
            }
        }
    }
    Ok(())
}

fn statistics(c: &Value) -> Check {
    fields(c, &["component", "title", "metrics"], "card")?;
    opt_string(c, "title", 100)?;
    for m in array(&c["metrics"], 1, 8)? {
        fields(
            m,
            &["label", "value", "badge", "tone", "icon", "chart", "points"],
            "metric",
        )?;
        string(&m["label"], 48, true, false)?;
        string(&m["value"], 32, true, false)?;
        opt_string(m, "badge", 18)?;
        opt_enum(
            m,
            "tone",
            &["neutral", "success", "danger", "accent", "warning"],
        )?;
        opt_enum(
            m,
            "icon",
            &[
                "trend", "bars", "time", "issue", "check", "network", "views", "none",
            ],
        )?;
        opt_enum(m, "chart", &["line", "bar", "none"])?;
        if let Some(points) = m.get("points")
            && array(points, 0, 64)?.iter().any(|v| !number(v))
        {
            return Err("Metric trends need numeric observations".into());
        }
    }
    Ok(())
}

fn verdict(v: &Value) -> Check {
    fields(v, &["kind", "tone", "label", "text", "scope"], "verdict node")?;
    let tone = v["tone"]
        .as_str()
        .ok_or("verdict requires tone: pass, hold, incomplete, insufficient, info, or neutral")?;
    if !matches!(
        tone,
        "pass" | "hold" | "incomplete" | "insufficient" | "info" | "neutral"
    ) {
        return Err(
            "Unknown verdict tone; use pass, hold, incomplete, insufficient, info, or neutral"
                .into(),
        );
    }
    string_field(&v["label"], "verdict.label", 48, true, false)?;
    string_field(&v["text"], "verdict.text", 220, true, false)?;
    opt_string(v, "scope", 160)?;
    Ok(())
}

fn facts(v: &Value) -> Check {
    fields(v, &["kind", "items"], "facts node")?;
    for item in array(&v["items"], 1, 8)? {
        fields(
            item,
            &["label", "value", "delta", "tone", "note"],
            "fact item",
        )?;
        string_field(&item["label"], "facts[].label", 40, true, false)?;
        string_field(&item["value"], "facts[].value", 48, true, false)?;
        opt_string(item, "delta", 28)?;
        opt_enum(
            item,
            "tone",
            &["neutral", "success", "warning", "danger", "info", "accent"],
        )?;
        opt_string(item, "note", 80)?;
    }
    Ok(())
}

fn target_bar(v: &Value) -> Check {
    fields(
        v,
        &[
            "kind",
            "label",
            "value",
            "target",
            "max",
            "unit",
            "direction",
            "delta",
            "baseline",
            "baseline_label",
            "status",
        ],
        "target_bar node",
    )?;
    string_field(&v["label"], "target_bar.label", 64, true, false)?;
    let value = v["value"]
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 1e15)
        .ok_or("target_bar 'value' must be a nonnegative finite number")?;
    let target = v["target"]
        .as_f64()
        .filter(|n| n.is_finite() && *n > 0.0 && *n <= 1e15)
        .ok_or("target_bar 'target' must be a positive finite number")?;
    let baseline = match v.get("baseline") {
        None => None,
        Some(b) => Some(
            b.as_f64()
                .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 1e15)
                .ok_or("target_bar 'baseline' must be a nonnegative finite number")?,
        ),
    };
    let implied_max = value.max(target).max(baseline.unwrap_or(0.0));
    if let Some(m) = v.get("max") {
        let max = m
            .as_f64()
            .filter(|n| n.is_finite() && *n > 0.0 && *n <= 1e15)
            .ok_or("target_bar 'max' must be a positive finite number")?;
        if max + 1e-9 < implied_max {
            return Err("target_bar 'max' must be at least value, target, and baseline".into());
        }
    }
    opt_string(v, "unit", 16)?;
    opt_string(v, "delta", 32)?;
    opt_string(v, "baseline_label", 32)?;
    opt_enum(v, "direction", &["lower_is_better", "higher_is_better"])?;
    opt_enum(v, "status", &["met", "failed", "not_run", "unknown"])?;

    if let (Some(direction), Some(status)) = (v["direction"].as_str(), v["status"].as_str()) {
        let met = match direction {
            "lower_is_better" => value <= target + 1e-9,
            "higher_is_better" => value + 1e-9 >= target,
            _ => unreachable!(),
        };
        if status == "met" && !met {
            return Err(format!(
                "target_bar status 'met' contradicts {value} vs target {target} ({direction}); use 'failed' or fix the values."
            ));
        }
        if status == "failed" && met {
            return Err(format!(
                "target_bar status 'failed' contradicts {value} meeting target {target} ({direction}); use 'met' or fix the values."
            ));
        }
    }
    Ok(())
}

fn timeline(v: &Value) -> Check {
    fields(v, &["kind", "items"], "timeline node")?;
    for item in array(&v["items"], 2, 10)? {
        fields(
            item,
            &["label", "title", "detail", "tone"],
            "timeline item",
        )?;
        string_field(&item["label"], "timeline[].label", 32, true, false)?;
        string_field(&item["title"], "timeline[].title", 80, true, false)?;
        opt_string(item, "detail", 200)?;
        opt_enum(
            item,
            "tone",
            &["neutral", "success", "warning", "danger", "info", "accent"],
        )?;
    }
    Ok(())
}

fn matrix(v: &Value) -> Check {
    fields(v, &["kind", "columns", "rows"], "matrix node")?;
    let cols = array(&v["columns"], 1, 4)?;
    let mut recs = 0usize;
    for col in cols {
        fields(col, &["label", "recommended"], "matrix column")?;
        string_field(&col["label"], "matrix.columns[].label", 40, true, false)?;
        if let Some(r) = col.get("recommended") {
            if r.as_bool()
                .ok_or("matrix column 'recommended' must be boolean")?
            {
                recs += 1;
            }
        }
    }
    if recs > 1 {
        return Err("matrix can recommend at most one column".into());
    }
    for row in array(&v["rows"], 1, 10)? {
        fields(row, &["label", "role", "cells"], "matrix row")?;
        string_field(&row["label"], "matrix.rows[].label", 48, true, false)?;
        opt_enum(row, "role", &["required", "context"])?;
        for cell in array(&row["cells"], cols.len(), cols.len())? {
            fields(cell, &["value", "status", "note"], "matrix cell")?;
            string_field(&cell["value"], "matrix.cells[].value", 48, true, false)?;
            opt_enum(
                cell,
                "status",
                &["met", "failed", "not_run", "unknown", "context"],
            )?;
            opt_string(cell, "note", 80)?;
        }
    }
    Ok(())
}

fn has_visual_or_structured(v: &Value) -> bool {
    match v["kind"].as_str() {
        Some(
            "card" | "facts" | "target_bar" | "verdict" | "disclosure" | "tabs" | "timeline"
            | "matrix",
        ) => true,
        Some("row" | "stack") => v["children"]
            .as_array()
            .is_some_and(|cs| cs.iter().any(has_visual_or_structured)),
        _ => false,
    }
}

fn check_no_text_only_row(v: &Value) -> Check {
    match v["kind"].as_str() {
        Some(k @ ("row" | "stack" | "disclosure")) => {
            if let Some(children) = v["children"].as_array() {
                if k == "row"
                    && children.len() == 2
                    && !children.iter().any(has_visual_or_structured)
                {
                    return Err(
                        "A row pairs visual evidence or cards (for example a chart beside a test summary or statistics). Use a stack for text-only content, or a compare card for side-by-side qualitative options."
                            .into(),
                    );
                }
                for child in children {
                    check_no_text_only_row(child)?;
                }
            }
        }
        Some("tabs") => {
            if let Some(items) = v["items"].as_array() {
                for tab in items {
                    if let Some(children) = tab["children"].as_array() {
                        for child in children {
                            check_no_text_only_row(child)?;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn node(v: &Value, depth: usize, remaining: &mut usize, allow_v2: bool) -> Check {
    *remaining = remaining
        .checked_sub(1)
        .ok_or("Composition exceeds 36 nodes")?;
    match v["kind"].as_str() {
        Some(k @ ("row" | "stack")) => {
            if depth >= MAX_LAYOUT_DEPTH {
                return Err("Composition exceeds four layout levels".into());
            }
            fields(v, &["kind", "children"], "layout node")?;
            for child in array(&v["children"], 1, if k == "row" { 2 } else { 8 })? {
                node(child, depth + 1, remaining, allow_v2)?;
            }
            Ok(())
        }
        Some("disclosure") if allow_v2 && depth > 0 => {
            if depth >= MAX_LAYOUT_DEPTH {
                return Err("Composition exceeds four layout levels".into());
            }
            fields(
                v,
                &["kind", "title", "badge", "default_open", "children"],
                "disclosure node",
            )?;
            string_field(&v["title"], "disclosure.title", 80, true, false)?;
            opt_string(v, "badge", 24)?;
            if let Some(open) = v.get("default_open")
                && !open.is_boolean()
            {
                return Err("disclosure 'default_open' must be boolean".into());
            }
            for child in array(&v["children"], 1, 6)? {
                node(child, depth + 1, remaining, allow_v2)?;
            }
            Ok(())
        }
        Some("verdict") if allow_v2 && depth > 0 => verdict(v),
        Some("facts") if allow_v2 && depth > 0 => facts(v),
        Some("target_bar") if allow_v2 && depth > 0 => target_bar(v),
        Some("timeline") if allow_v2 && depth > 0 => timeline(v),
        Some("matrix") if allow_v2 && depth > 0 => matrix(v),
        Some("tabs") if allow_v2 && depth > 0 => {
            if depth >= MAX_LAYOUT_DEPTH {
                return Err("Composition exceeds four layout levels".into());
            }
            fields(v, &["kind", "items"], "tabs node")?;
            for tab in array(&v["items"], 2, 4)? {
                fields(tab, &["label", "badge", "children"], "tab item")?;
                string_field(&tab["label"], "tabs[].label", 32, true, false)?;
                opt_string(tab, "badge", 24)?;
                for child in array(&tab["children"], 1, 6)? {
                    node(child, depth + 1, remaining, allow_v2)?;
                }
            }
            Ok(())
        }
        Some("text") if depth > 0 => {
            fields(v, &["kind", "text", "role"], "text node")?;
            opt_enum(v, "role", &["body", "caption", "heading"])?;
            let limit = match v["role"].as_str() {
                Some("heading") => 120,
                Some("caption") => 320,
                _ => 1000,
            };
            string(&v["text"], limit, true, v["role"] != "heading")
        }
        Some("card") if depth > 0 => {
            fields(v, &["kind", "card"], "card node")?;
            let c = &v["card"];
            if c.get("args").is_some() {
                return Err(
                    "Unexpected field 'args' in card. Put card fields directly alongside 'component' (for example {\"component\":\"tests\",\"passed\":12,\"failed\":0})."
                        .into(),
                );
            }
            match c["component"].as_str() {
                Some("chart") => chart(c),
                Some("compare") => compare(c),
                Some("tests") => test_summary(c),
                Some("statistics") => statistics(c),
                Some("table") => table(c),
                _ => Err(
                    "Unsupported composition card; use chart, compare, tests, statistics, or table"
                        .into(),
                ),
            }
        }
        _ => {
            let actual = v["kind"].as_str().unwrap_or("missing");
            Err(if depth == 0 {
                format!(
                    "The root node must be {{\"kind\":\"stack\"|\"row\",\"children\":[...]}} (got kind '{actual}')."
                )
            } else if allow_v2 {
                format!(
                    "Each child node needs kind 'stack', 'row', 'text', 'card', 'verdict', 'facts', 'target_bar', 'disclosure', 'tabs', 'timeline', or 'matrix' (got '{actual}')."
                )
            } else {
                format!(
                    "Each v1 child node needs kind 'stack', 'row', 'text', or 'card' (got '{actual}')."
                )
            })
        }
    }
}

fn check_size(root: &Value) -> Check {
    struct Budget(usize);
    impl std::io::Write for Budget {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(buf.len())
                .ok_or(std::io::ErrorKind::FileTooLarge)?;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Budget(MAX_BYTES), root)
        .map_err(|_| "Composition exceeds 16 KiB; summarize or select fewer records".to_string())
}

/// Validate a native composition root (v2 grammar) before normalizing card leaves.
pub fn validate_root(root: &Value) -> Check {
    let mut remaining = MAX_NODES;
    node(root, 0, &mut remaining, true)?;
    check_size(root)
}

/// Validate a new tool call's composition root, including layout-quality rules
/// (rejecting two plain text columns in a row) while preserving replay of older
/// stored v1 trees via `validate_spec`.
pub fn validate_input_root(root: &Value) -> Check {
    validate_root(root)?;
    check_no_text_only_row(root)
}

/// Validate even persisted and externally delivered envelopes; never interpret
/// unknown versions, mutated structures, or extra fields as native controls.
pub fn validate_spec(spec: &Value) -> Check {
    fields(
        spec,
        &["component", "version", "root"],
        "composition envelope",
    )?;
    if spec["component"] != "composition" {
        return Err("Unknown composition component".into());
    }
    let version = spec["version"]
        .as_u64()
        .ok_or("Unknown composition version")?;
    let allow_v2 = match version {
        LEGACY_VERSION => false,
        VERSION => true,
        _ => return Err("Unknown composition version".into()),
    };
    let mut remaining = if allow_v2 { MAX_NODES } else { 24 };
    node(&spec["root"], 0, &mut remaining, allow_v2)?;
    if !allow_v2 && max_depth(&spec["root"]) > 3 {
        return Err("Composition exceeds three layout levels".into());
    }
    check_size(&spec["root"])
}

fn max_depth(v: &Value) -> usize {
    match v["kind"].as_str() {
        Some("row" | "stack" | "disclosure") => {
            1 + v["children"]
                .as_array()
                .map_or(0, |cs| cs.iter().map(max_depth).max().unwrap_or(0))
        }
        Some("tabs") => {
            1 + v["items"]
                .as_array()
                .map_or(0, |tabs| {
                    tabs.iter()
                        .filter_map(|t| t["children"].as_array())
                        .flatten()
                        .map(max_depth)
                        .max()
                        .unwrap_or(0)
                })
        }
        _ => 0,
    }
}
