//! Tool-facing definition of the native, read-only Decision Brief (v2).

use keel_proto::mcp::decision_brief::{
    MAX_LABEL, MAX_METRICS, MAX_NOTE, MAX_NOTES, MAX_TAKEAWAY, MAX_VALUE, from_args, parse,
};
use serde_json::{Value, json};

pub(super) fn definition(name: &str) -> Value {
    let plain = |max| json!({"type":"string","minLength":1,"maxLength":max});
    let id = json!({"type":"string","pattern":"^[a-z0-9][a-z0-9_-]{0,31}$"});
    let cell_schema = json!({
        "type":"object","additionalProperties":false,"required":["candidate_id","value"],
        "properties":{
            "candidate_id":id,
            "value":plain(MAX_VALUE),
            "status":{"type":"string","enum":["met","failed","not_run","unknown","context"],"description":"Use 'context' for baseline/reference cells when only the candidate is being gated."}
        }
    });
    let metric_schema = json!({
        "type":"object","additionalProperties":false,"required":["label","cells"],
        "properties":{
            "label":plain(MAX_LABEL),
            "role":{"type":"string","enum":["required","context"],"description":"Mark baseline/informational rows as context so they are not mistaken for gates."},
            "cells":{"type":"array","minItems":2,"maxItems":2,"items":cell_schema}
        }
    });
    let blocker_schema = json!({
        "type":"object","additionalProperties":false,"required":["candidate_id","description"],
        "properties":{
            "candidate_id":id,
            "description":plain(MAX_NOTE),
            "kind":{"type":"string","enum":["failed","not_run","unmet","other"]}
        }
    });
    json!({
        "name":name,
        "description":"Present one native decision brief when the user must decide whether either of two options meets concrete requirements. Lead with the practical conclusion, then compare 1–4 decisive measures bound by candidate_id. Use 'pass' when a candidate meets all stated criteria — 'pass' records qualification/recommendation only and never authorizes or triggers deployment. Use 'hold' only with a concrete blocker or failed/not-run required check (distinguish not_run from failed via blocker kind or cell status). Use 'insufficient_evidence' with concrete unknowns when a required result is missing or unattributable. When evaluating one candidate against a gate with a baseline for comparison, mark baseline cells status: 'context' (not 'failed') so baseline values are never mistaken for gate failures. Set provenance to 'user_supplied' for data given in the prompt or 'agent_reported' for tool output; Keel does not independently verify checks. Skip for simple questions, single charts, or unrelated decisions. Do not repeat the brief in prose or another card.",
        "inputSchema":{
            "type":"object","additionalProperties":false,"required":["decision","takeaway","candidates","metrics"],
            "properties":{
                "decision":{"type":"string","enum":["pass","hold","insufficient_evidence"],"description":"pass = meets stated criteria (recommendation only, not deploy permission). hold = concrete blocker or not-run required check. insufficient_evidence = missing/unattributable required evidence."},
                "selected_candidate_id":{"type":"string","pattern":"^[a-z0-9][a-z0-9_-]{0,31}$","description":"Required for pass; omit for hold and insufficient_evidence. Must match a declared candidate ID with no blockers or failed/not_run/unknown required cells."},
                "takeaway":plain(MAX_TAKEAWAY),
                "provenance":{"type":"string","enum":["user_supplied","agent_reported"],"description":"user_supplied when numbers/results come from the prompt; agent_reported otherwise. Never claims host verification."},
                "candidates":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"object","additionalProperties":false,"required":["id","label"],"properties":{"id":id,"label":plain(MAX_LABEL)}}},
                "metrics":{"type":"array","minItems":1,"maxItems":MAX_METRICS,"items":metric_schema},
                "blockers":{"type":"array","maxItems":MAX_NOTES,"items":blocker_schema},
                "unknowns":{"type":"array","maxItems":MAX_NOTES,"items":plain(MAX_NOTE),"description":"Specific missing or conflicting facts. At least one for insufficient_evidence."}
            }
        }
    })
}

pub(super) fn spec(args: &Value) -> Result<Value, String> {
    let spec = from_args(args)?.to_spec();
    parse(&spec)?;
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genui::{ui_call, ui_tools};
    use keel_proto::mcp::decision_brief::{Decision, Provenance};

    fn fixture() -> Value {
        json!({
            "decision":"hold",
            "takeaway":"Candidate is 31 s faster, but the keyboard focus check failed.",
            "provenance":"user_supplied",
            "candidates":[{"id":"baseline","label":"Baseline"},{"id":"candidate","label":"Candidate"}],
            "metrics":[
                {"label":"Build time","role":"required","cells":[
                    {"candidate_id":"candidate","value":"61 s","status":"met"},
                    {"candidate_id":"baseline","value":"92 s","status":"context"}
                ]},
                {"label":"Keyboard focus","role":"required","cells":[
                    {"candidate_id":"baseline","value":"Passed","status":"context"},
                    {"candidate_id":"candidate","value":"Failed","status":"failed"}
                ]}
            ],
            "blockers":[{"candidate_id":"candidate","description":"Keyboard focus check failed.","kind":"failed"}]
        })
    }

    #[test]
    fn decision_brief_dispatch_and_pairing_are_stable() {
        let names = ui_tools();
        assert_eq!(
            names
                .as_array()
                .unwrap()
                .iter()
                .filter(|tool| tool["name"] == "show_decision_brief")
                .count(),
            1
        );
        let args = fixture();
        let output = ui_call("mcp__keel-ui__show_decision_brief", &args)
            .unwrap()
            .unwrap();
        let spec: Value = serde_json::from_str(output.lines().last().unwrap()).unwrap();
        let b = parse(&spec).unwrap();
        assert_eq!(spec["version"], 2);
        assert_eq!(b.decision, Decision::Hold);
        assert_eq!(b.provenance, Provenance::UserSupplied);
        assert_eq!(b.hold_subject_id(), Some("candidate"));
        assert!(!b.is_hold_incomplete_only());
        assert_eq!(b.metrics[0].cells[0].value, "92 s");
        assert_eq!(b.metrics[0].cells[1].value, "61 s");
        assert_eq!(b.metrics[1].cells[0].value, "Passed");
        assert_eq!(b.metrics[1].cells[1].value, "Failed");
        assert_eq!(b.blockers[0].candidate_id, "candidate");
        assert_eq!(spec["unknowns"], json!([]));
        assert_eq!(spec, b.to_spec());
        for rejected in [
            "other__show_decision_brief",
            "mcp__other__keel-ui__show_decision_brief",
            "show_decision_brief_extra",
        ] {
            assert!(ui_call(rejected, &args).is_none(), "{rejected}");
        }
        assert!(from_args(&spec).is_err());
    }

    #[test]
    fn decision_brief_rejects_false_hold_false_pass_and_misattribution() {
        let mut args = fixture();
        // Qualifying candidate accepts `pass` and legacy `ship`, serialized as `pass`.
        args["metrics"][1]["cells"][1]["status"] = json!("met");
        args["metrics"][1]["cells"][1]["value"] = json!("Passed");
        args["blockers"] = json!([]);
        // Reject `hold` with zero blockers and zero unmet required checks!
        let err = spec(&args).unwrap_err();
        assert!(err.contains("pass") && err.contains("deployment"), "{err}");

        args["decision"] = json!("ship");
        args["selected_candidate_id"] = json!("candidate");
        let passed = spec(&args).unwrap();
        assert_eq!(passed["decision"], "pass");
        assert_eq!(parse(&passed).unwrap().decision, Decision::Pass);

        // Cannot pass a candidate with failed/not_run/unknown required check.
        for (status, want) in [
            ("failed", "hold"),
            ("not_run", "not run"),
            ("unknown", "insufficient_evidence"),
        ] {
            let mut bad = args.clone();
            bad["decision"] = json!("pass");
            bad["metrics"][1]["cells"][1]["status"] = json!(status);
            let err = spec(&bad).unwrap_err();
            assert!(err.contains(want), "status={status} err={err}");
        }

        // Not-run required check on Candidate stays incomplete-only Hold even
        // when Baseline's reference runtime cell is marked `failed`.
        let mut incomplete = fixture();
        incomplete["metrics"][1]["cells"][1] =
            json!({"candidate_id":"candidate","value":"Not run","status":"not_run"});
        incomplete["metrics"][0]["cells"][1] =
            json!({"candidate_id":"baseline","value":"92 s","status":"failed"});
        incomplete["blockers"] = json!([
            {"candidate_id":"candidate","description":"Keyboard focus check was not run.","kind":"not_run"}
        ]);
        let b = parse(&spec(&incomplete).unwrap()).unwrap();
        assert!(b.is_hold_incomplete_only());
        assert_eq!(b.hold_subject_id(), Some("candidate"));

        // Reject missing/foreign/blocked selections & duplicate cells.
        let mut args = fixture();
        args["decision"] = json!("pass");
        assert!(spec(&args).is_err(), "missing selection");
        args["selected_candidate_id"] = json!("other");
        assert!(spec(&args).is_err(), "foreign selection");
        args["selected_candidate_id"] = json!("candidate");
        assert!(spec(&args).is_err(), "selected candidate is blocked");
        args["selected_candidate_id"] = json!("baseline");
        assert_eq!(
            parse(&spec(&args).unwrap())
                .unwrap()
                .selected_candidate_id
                .as_deref(),
            Some("baseline")
        );
        args["decision"] = json!("hold");
        assert!(spec(&args).is_err(), "hold may not select");
        args.as_object_mut()
            .unwrap()
            .remove("selected_candidate_id");
        args["decision"] = json!("insufficient_evidence");
        assert!(spec(&args).is_err(), "must say what's missing");
        args["unknowns"] = json!([" "]);
        assert!(spec(&args).is_err(), "no substantive missing condition");
        args["unknowns"] = json!([{"label":"Test summary","verified":true}]);
        assert!(spec(&args).is_err(), "no evidence object allowed");
        args["unknowns"] = json!(["No build time was supplied for the earlier run."]);
        assert!(spec(&args).is_ok());
        args["metrics"][0]["cells"][0]["candidate_id"] = json!("unrelated");
        assert!(spec(&args).is_err());
        args["metrics"][0]["cells"][0]["candidate_id"] = json!("baseline");
        assert!(spec(&args).is_err(), "duplicate candidate cells");
    }

    #[test]
    fn decision_brief_keeps_v1_replay_and_rejects_spoofed_verification_or_v3() {
        let legacy_v1 = json!({
            "component":"decision_brief","version":1,"decision":"ship",
            "selected_candidate_id":"try","takeaway":"Meets criteria.",
            "candidates":[{"id":"base","label":"Baseline"},{"id":"try","label":"Candidate"}],
            "metrics":[{"label":"Build time","cells":[
                {"candidate_id":"base","value":"92 s"},{"candidate_id":"try","value":"61 s"}
            ]}],
            "blockers":[],"unknowns":[]
        });
        let b = parse(&legacy_v1).unwrap();
        assert_eq!(b.decision, Decision::Pass);
        assert_eq!(b.provenance, Provenance::AgentReported);

        let args = fixture();
        let mut envelope = spec(&args).unwrap();
        envelope["version"] = json!(3);
        assert!(parse(&envelope).is_err());
        envelope["version"] = json!(2);
        envelope["verification"] = json!("passed");
        assert!(parse(&envelope).is_err());
        for (field, replacement) in [
            ("provenance", json!("verified")),
            ("provenance", json!("host_verified")),
            ("takeaway", json!("a".repeat(MAX_TAKEAWAY + 1))),
            ("metrics", json!([])),
            (
                "metrics",
                json!(vec![args["metrics"][0].clone(); MAX_METRICS + 1]),
            ),
            (
                "candidates",
                json!([{"id":"a","label":"One"},{"id":"b","label":"ONE"}]),
            ),
            ("unknowns", json!(vec!["Unknown"; MAX_NOTES + 1])),
            ("unknowns", Value::Null),
            ("unknowns", json!(["See https://example.invalid/builds"])),
            ("unknowns", json!(["See <a href='build'>this</a>"])),
        ] {
            let mut trial = args.clone();
            trial[field] = replacement;
            assert!(spec(&trial).is_err(), "{field}: {trial}");
        }
        let mut trial = args.clone();
        trial["metrics"][0]["cells"][0]["verified"] = json!(true);
        assert!(spec(&trial).is_err());
        let mut trial = args.clone();
        trial["blockers"][0]["action"] = json!("rerun");
        assert!(spec(&trial).is_err());
        let mut trial = args;
        trial["takeaway"] = json!("Both builds must finish <= 75 s; neither qualifies.");
        assert!(spec(&trial).is_ok());
    }
}
