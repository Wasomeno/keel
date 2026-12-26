//! Generative UI. The agent calls `keel-ui` tools (`show_chart`,
//! `show_choices`, …) when a native card is worth showing. The tool prints a
//! spec; the engine stores it as a `ui` part (see `SessionDoc::put_ui`).
//! The host draws the card. The model never writes the widget, and a chart
//! only shows numbers the agent passed in the call.

use serde_json::{Value, json};

use keel_proto::{UI_TOOLS, mcp::ui_tool_name};

#[path = "genui_cards.rs"]
mod cards;
#[path = "genui_composition.rs"]
mod composition;
#[path = "genui_decision.rs"]
mod decision;

const MAX_ROWS: usize = 50;
/// The MR card's spec. `offer_merge` shows the Merge button; the engine
/// still checks the MR live before merging.
pub(crate) fn mr_card(mr: &keel_proto::mr::MrRef, snap: &Value, offer_merge: bool) -> Value {
    json!({
        "component": "mr",
        "host": mr.host,
        "project": mr.project,
        "iid": mr.iid,
        "snap": snap,
        "offer_merge": offer_merge,
    })
}

const MAX_COMMANDS: usize = 4;
const MAX_FILES: usize = 20;
const MAX_STEPS: usize = 8;
const MAX_POINTS: usize = 4;
const MAX_CALLOUT: usize = 160;
const MAX_FAILURES: usize = 20;
const MAX_PLAN_STEPS: usize = 24;

/// Words that make a command risky whatever the agent says.
fn risky_words(command: &str) -> bool {
    const RISKY: [&str; 14] = [
        "rm -rf",
        "rm -r ",
        "sudo ",
        "git push",
        "--force",
        "git reset --hard",
        "git clean",
        "drop ",
        "deploy",
        "publish",
        "kubectl delete",
        "terraform apply",
        "mkfs",
        "> /dev/",
    ];
    let lower = command.to_ascii_lowercase();
    RISKY.iter().any(|word| lower.contains(word))
}

/// The tool list `keel mcp-ui` advertises. Descriptions tell the agent when
/// a card is worth calling; the schema is what it must pass.
pub fn ui_tools() -> Value {
    let [
        show_chart,
        show_choices,
        show_commands,
        show_files,
        show_documents,
        show_images,
        show_mr,
        show_steps,
        task_steps,
        show_callout,
        show_compare,
        show_diagram,
        show_tests,
        show_plan,
        rich @ ..,
        show_composition,
        show_decision_brief,
    ] = UI_TOOLS;
    let mut tools = json!([
        {
            "name": show_chart,
            "description": "Show a native bar or line chart in place of a markdown table you wrote in this reply. Call it only when the table compares a measured quantity (sizes, times, counts, costs, scores) across items, or shows one quantity changing over a sequence. Do not call it for ids, codes, ranks, versions, or status. The numbers must be the table's numbers.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": ["bar", "line"], "description": "bar compares categories; line is a trend over an ordered sequence"},
                    "title": {"type": "string", "description": "Short title describing what the chart compares or trends, in sentence case"},
                    "unit": {"type": "string", "description": "Optional unit or symbol for y-axis values, e.g. $, %, KB, ms"},
                    "headline": {
                        "type": "object",
                        "properties": {
                            "value": {"type": "string", "description": "Primary aggregate or latest number, e.g. $142.5k"},
                            "label": {"type": "string", "description": "Short context label, e.g. Latest total"},
                            "delta": {"type": "string", "description": "Optional change, e.g. +14% or -2.4k"},
                            "better": {"type": "string", "enum": ["higher", "lower", "neither"], "description": "Direction considered positive for delta tinting"}
                        },
                        "required": ["value"]
                    },
                    "reference": {
                        "type": "object",
                        "properties": {
                            "value": {"type": "number", "description": "Horizontal threshold or target line on the y-axis"},
                            "label": {"type": "string", "description": "Short direct label, e.g. 75 s max"}
                        },
                        "required": ["value"]
                    },
                    "x": {"type": "string", "description": "The table column that labels the categories or the x-axis, exactly as written in the header"},
                    "labels": {"type": "array", "items": {"type": "string"}, "description": "That column's cells, in order"},
                    "series": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": {"type": "string", "description": "The numeric column's header"},
                                "values": {"type": "array", "items": {"type": ["number", "null"]}, "description": "That column's cells, in the same order; null for a gap"}
                            },
                            "required": ["name", "values"]
                        }
                    }
                },
                "required": ["kind", "x", "labels", "series"]
            }
        },
        {
            "name": show_choices,
            "description": "Show choice buttons when this reply asks the user to pick one of 2 to 6 alternatives. Do not call it for steps, facts, or a report. A click sends that option as the user's next message.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "options": {"type": "array", "items": {"type": "string"}, "minItems": 2, "maxItems": 6, "description": "Button labels, in the order you listed them"},
                    "recommended": {"type": "integer", "description": "Index of the option you recommend, if you recommend one"}
                },
                "required": ["options"]
            }
        },
        {
            "name": show_commands,
            "description": "Add a Run button to a shell block you wrote for the user to type. Do not call it for program output, a file's contents, or code in another language. Mark risky when the command deletes or overwrites data, changes remote or shared state, or needs admin rights.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": {"type": "string", "description": "The fenced block's text, so the button finds that block"},
                                "run": {"type": "string", "description": "The command to type, without $ prompts or console output"},
                                "risky": {"type": "boolean"}
                            },
                            "required": ["content", "run"]
                        }
                    }
                },
                "required": ["items"]
            }
        },
        {
            "name": show_documents,
            "description": "Present finished PDF, PPTX, DOCX, DOC, RTF or ODT files as clickable document cards. Pass local file paths. Keel supplies file sizes and opens each document in the right panel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": MAX_FILES}
                },
                "required": ["paths"]
            }
        },
        {
            "name": show_files,
            "description": "Show changed files when requested or when clickable paths or an HTML preview help the user. Skip a Files card that would only repeat a brief edit recap. It is not verification. Pass the paths you changed, relative to the working directory. Omit removed documents. The host only lists Git changes with verified edits in this turn. A single HTML file gets a browser preview card.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": {"type": "array", "items": {"type": "string"}, "description": "Paths you created, edited, or deleted this turn"}
                },
                "required": ["paths"]
            }
        },
        {
            "name": show_images,
            "description": "Show local images or screenshots inline in your reply as a compact clickable gallery (up to 3 squares with a 3+ overflow; clicking any square opens a full-screen viewer). Call this whenever you want to send screenshots or images directly to the user in your reply instead of only naming paths.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": {
                        "type": "array",
                        "minItems": 1,
                        "items": {"type": "string"},
                        "description": "Preferred. Paths to image files on disk (workspace-relative or absolute)"
                    },
                    "images": {
                        "type": "array",
                        "minItems": 1,
                        "items": {"type": "string"},
                        "description": "Compatibility alias for paths. Use paths in new calls."
                    }
                },
                "anyOf": [{"required": ["paths"]}, {"required": ["images"]}]
            }
        },
        {
            "name": show_steps,
            "description": "Show a numbered step list. Use kind: 'task' (default) for distinct milestones worth tracking above the composer, not brief factual answers, decisions, or reports, even if several files are read. Use kind: 'guide' for how-to instructions in the chat reply. At most eight steps. current is the index of the step in progress; omit it when every step is done.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "items": {"type": "array", "items": {"type": "string"}, "minItems": 2, "maxItems": 8, "description": "Step labels, in order, one short line each"},
                    "current": {"type": "integer", "description": "Index of the step in progress. Omit when all are done"},
                    "kind": {"type": "string", "enum": ["task", "guide"], "description": "'task' (default) for main task execution steps above the composer; 'guide' for how-to instructions in chat"}
                },
                "required": ["items"]
            }
        },
        {
            "name": task_steps,
            "description": "Compatibility alias for the live todo list. Only use for distinct milestones worth tracking, not brief factual answers or reports. Use keel-ui__show_steps with kind: task for new calls.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "items": {"type": "array", "items": {"type": "string"}, "minItems": 2, "maxItems": 8, "description": "Task step labels, in order, one short line each"},
                    "current": {"type": "integer", "description": "Index of the step in progress. Omit when all are done"}
                },
                "required": ["items"]
            }
        },
        {
            "name": show_callout,
            "description": "Use at most once, only if a concrete risk or prerequisite changes what the user should do with the delivered result or in their next step. Skip background facts, product caveats, progress, diagnoses and summaries. When creating a document, keep its subject matter inside the document. A risk from sharing the actual file qualifies.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": {"type": "string", "enum": ["using_result", "next_step"], "description": "Which user action is affected? If the concern is only about a topic covered in the work, omit the card."},
                    "kind": {"type": "string", "enum": ["note", "warning"], "description": "warning for a concrete risk, note for a required prerequisite"},
                    "text": {"type": "string", "description": "Name the user action and its consequence in one sentence of at most 160 characters. Example: Remove private comments from the DOCX before sharing it with clients. Omit it from the prose reply."}
                },
                "required": ["scope", "kind", "text"]
            }
        },
        {
            "name": show_compare,
            "description": "Show two or three columns comparing competing options to choose between (or a before/after change) as short qualitative claims, never numbers. Do not call it to summarize task results, verification findings, or status splits (such as matched vs missing, verified vs unverified, done vs remaining, or passed vs failed) — report those in plain prose instead, because compare cards visually frame columns as choices to pick between. The card is the user's copy of the comparison: do not also write it in your reply.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "columns": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 3,
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": {"type": "string"},
                                "summary": {"type": "string", "description": "Optional short takeaway or best-for note for this option"},
                                "points": {"type": "array", "items": {"type": "string"}, "maxItems": 4, "description": "Short claims, one line each"},
                                "recommended": {"type": "boolean", "description": "Set true on at most one column, and only when presenting options to choose between where you recommend one; leave false/omitted otherwise"}
                            },
                            "required": ["title", "points"]
                        }
                    }
                },
                "required": ["columns"]
            }
        },
        {
            "name": show_diagram,
            "description": "Show a diagram card drawn from Mermaid source: a flow, architecture, sequence, state machine, or data model. The card is the user's copy of the diagram: do not also write it, or a drawing of it, in your reply. Use Mermaid's own syntax (flowchart TD, sequenceDiagram, stateDiagram-v2, erDiagram, classDiagram); quote labels with punctuation, A[\"POST /auth/oidc\"], use <br/> for a second line, and label arrows with A -->|click| B. If the source does not parse, the error comes back: fix it and call again. Do not call it for a list or a table.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": {"type": "string", "description": "Mermaid source, starting with the diagram type, such as flowchart TD"}
                },
                "required": ["source"]
            }
        },
        {
            "name": show_tests,
            "description": "Show a test-result card for a run you reported in this reply. Pass the counts from that run, and the failing test names. Do not call it for a run you did not report, or invent counts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "The command, such as cargo test. May be empty"},
                    "passed": {"type": "integer"},
                    "failed": {"type": "integer"},
                    "skipped": {"type": "integer"},
                    "not_run": {"type": "integer", "description": "Tests that were never executed (distinct from skipped)"},
                    "failures": {"type": "array", "items": {"type": "string"}, "description": "Failing test names, at most 20 (collapsed past 6 in UI)"}
                },
                "required": ["passed", "failed"]
            }
        },
        {
            "name": show_mr,
            "description": "Show a merge request card when this reply is about that merge request: opening it, updating it, or reporting where it stands. Do not call it for a mention in passing. offer_merge only when you say it is done and ready to merge now. The host checks GitLab before merging.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "The full HTTP(S) GitLab merge request URL, not a !42 shorthand"},
                    "offer_merge": {"type": "boolean"}
                },
                "required": ["url"]
            }
        },
        {
            "name": show_plan,
            "description": "Show a concise approval card for a requested plan or for changes that need approval, paired with a full Markdown plan spec (`detail_md`) in the right-panel Plan drawer. Call only in plan mode, after read-only research and after resolving any high-leverage ambiguity with `ask_user_questions`. Do not use this card for a factual answer or recommendation that needs no execution. Keep card fields (`title`, `summary`, `steps`) tight and scannable; put full architecture, findings, tradeoffs, edge cases, acceptance criteria, and verification details inside `detail_md` (never dump them in chat prose). Name every requested verification target, including protected controls that must stay unchanged, in `verification`; propose checks without claiming they passed. Use `out_of_scope` for excluded items (never misuse `footer` for exclusions). Call once and stop; write at most 1–2 sentences pointing to the card.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "plan_id": {"type": "string", "description": "Optional stable id reused when revising an earlier plan"},
                    "version": {"type": "integer", "description": "Plan revision number (1 for initial, increment on revision)"},
                    "parent_row_id": {"type": "string", "description": "Optional previous plan card row id when revising"},
                    "title": {"type": "string", "description": "Short plan title, sentence case"},
                    "summary": {"type": "string", "description": "One or two crisp sentences on what the plan achieves"},
                    "risk": {"type": "string", "enum": ["low", "medium", "high"], "description": "Overall risk level of executing this plan"},
                    "decisions": {
                        "type": "array",
                        "description": "Key goal/scope/design decisions confirmed with the user or locked assumptions",
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": {"type": "string"},
                                "answer": {"type": "string"}
                            },
                            "required": ["question", "answer"]
                        }
                    },
                    "steps": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string", "description": "Optional stable step id (e.g. s1, s2)"},
                                "title": {"type": "string", "description": "Short imperative step title"},
                                "kind": {"type": "string", "enum": ["read", "edit", "run", "verify", "other"]},
                                "targets": {"type": "array", "items": {"type": "string"}, "description": "Paths or commands this step touches"},
                                "detail": {"type": "string", "description": "Optional concise rationale or acceptance criteria shown in the full plan drawer"}
                            },
                            "required": ["title", "kind"]
                        }
                    },
                    "verification": {
                        "type": "array",
                        "description": "Explicit verification checks and protected controls that must stay unchanged",
                        "items": {
                            "type": "object",
                            "properties": {
                                "target": {"type": "string"},
                                "check": {"type": "string"},
                                "protected": {"type": "boolean"}
                            },
                            "required": ["target", "check"]
                        }
                    },
                    "out_of_scope": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Explicitly excluded items not part of this plan"
                    },
                    "detail_md": {
                        "type": "string",
                        "description": "Full Markdown plan specification shown in the Plan drawer: goals/alignment, codebase findings, architecture & design choices, edge cases & risks, rollback notes, and Mermaid diagrams when helpful."
                    },
                    "footer": {"type": "string", "description": "Optional single-line notes or impact summary (legacy fallback)"}
                },
                "required": ["title", "summary", "steps"]
            }
        }
    ]);
    tools.as_array_mut().unwrap().extend(cards::definitions(rich));
    tools.as_array_mut().unwrap().push(composition::definition(show_composition));
    tools.as_array_mut().unwrap().push(decision::definition(show_decision_brief));
    tools
}

/// The card spec a tool call prints. `None` for another tool. `Some(Err)`
/// is a reason the agent can correct. The engine stores an `Ok` string as
/// the `ui` part. Numbers are the agent's; the host drops a spec its card
/// cannot draw.
pub fn ui_call(name: &str, args: &Value) -> Option<Result<String, String>> {
    let tool = ui_tool_name(name)?;
    let spec = match tool {
        "show_composition" => composition::spec(args),
        "show_decision_brief" => decision::spec(args),
        "show_model" | "show_video" | "show_statistics" | "show_table" | "show_dashboard" => cards::spec(&tool[5..], args),
        "show_chart" => chart_spec(args),
        "show_choices" => choices_spec(args),
        "show_commands" => commands_spec(args),
        "show_files" => files_spec(args),
        "show_documents" => documents_spec(args),
        "show_images" => images_spec(args),
        "show_mr" => mr_call_spec(args),
        "show_steps" => steps_spec(args),
        "task_steps" => steps_spec(args),
        "show_callout" => callout_spec(args),
        "show_compare" => compare_spec(args),
        "show_diagram" => diagram_spec(args),
        "show_tests" => tests_spec(args),
        "show_plan" => plan_spec(args),
        _ => return None,
    };
    // The spec stays the last JSON line: the engine reads the card from it.
    Some(spec.map(|spec| match tool {
        "show_steps" | "task_steps" | "show_compare" | "show_diagram" | "show_plan"
        | "show_images" | "show_documents" | "show_model" | "show_video" | "show_statistics" | "show_table" | "show_dashboard" | "show_composition" | "show_decision_brief" => {
            format!("Shown to the user as a card. Do not repeat it in your reply.\n{spec}")
        }
        _ => spec.to_string(),
    }))
}

fn plan_kind(raw: &str) -> &'static str {
    match raw.trim() {
        "read" => "read",
        "edit" => "edit",
        "run" => "run",
        "verify" => "verify",
        _ => "other",
    }
}

fn plan_risk(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "high" => "high",
        "medium" | "med" => "medium",
        _ => "low",
    }
}

fn plan_spec(args: &Value) -> Result<Value, String> {
    let title = args["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("a plan needs a title")?;
    let summary = args["summary"].as_str().unwrap_or("").trim();
    let footer = args["footer"].as_str().unwrap_or("").trim();
    let detail_md = args["detail_md"].as_str().unwrap_or("").trim();
    let risk = plan_risk(args["risk"].as_str().unwrap_or("low"));
    let plan_id = args["plan_id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let version = args["version"]
        .as_u64()
        .filter(|&v| v >= 1)
        .unwrap_or(1);
    let parent_row_id = args["parent_row_id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let steps: Vec<Value> = args["steps"]
        .as_array()
        .ok_or("a plan needs at least one step")?
        .iter()
        .enumerate()
        .filter_map(|(ix, step)| {
            let title = step["title"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let id = step["id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("s{}", ix + 1));
            let kind = plan_kind(step["kind"].as_str().unwrap_or("other"));
            let detail = step["detail"].as_str().unwrap_or("").trim();
            let targets: Vec<String> = step["targets"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Some(json!({
                "id": id,
                "title": title,
                "kind": kind,
                "targets": targets,
                "detail": detail,
            }))
        })
        .take(MAX_PLAN_STEPS)
        .collect();
    if steps.is_empty() {
        return Err("a plan needs at least one step".into());
    }
    let out_of_scope: Vec<String> = args["out_of_scope"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let verification: Vec<Value> = args["verification"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let target = item["target"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let check = item["check"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let protected = item["protected"].as_bool().unwrap_or(false);
                    Some(json!({
                        "target": target,
                        "check": check,
                        "protected": protected,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let decisions: Vec<Value> = args["decisions"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let question = item["question"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let answer = item["answer"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    Some(json!({
                        "question": question,
                        "answer": answer,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut spec = json!({
        "component": "plan",
        "version": version,
        "title": title,
        "summary": summary,
        "risk": risk,
        "steps": steps,
        "out_of_scope": out_of_scope,
        "verification": verification,
        "decisions": decisions,
        "detail_md": detail_md,
        "footer": footer,
    });
    if let Some(pid) = plan_id {
        spec["plan_id"] = json!(pid);
    }
    if let Some(parent) = parent_row_id {
        spec["parent_row_id"] = json!(parent);
    }
    Ok(spec)
}

fn chart_spec(args: &Value) -> Result<Value, String> {
    let labels = strings(&args["labels"])
        .filter(|l| (2..=MAX_ROWS).contains(&l.len()))
        .ok_or("a chart needs 2 to 50 labels")?;
    let series: Vec<Value> = args["series"]
        .as_array()
        .ok_or("series is required")?
        .iter()
        .filter_map(|s| {
            let values = s["values"].as_array()?;
            if values.len() != labels.len() {
                return None;
            }
            let values: Vec<Value> = values
                .iter()
                .map(|v| {
                    v.as_f64()
                        .filter(|n| n.is_finite())
                        .map(|n| json!(n))
                        .unwrap_or(Value::Null)
                })
                .collect();
            if values.iter().filter(|v| !v.is_null()).count() < 2 {
                return None;
            }
            Some(json!({"name": s["name"].as_str().unwrap_or_default(), "values": values}))
        })
        .collect();
    if series.is_empty() {
        return Err("a series needs two numbers, in the same order as the labels".into());
    }
    let kind = if args["kind"] == "line" {
        "line"
    } else {
        "bar"
    };
    let mut spec = json!({
        "component": "chart",
        "kind": kind,
        "x": args["x"].as_str().unwrap_or_default(),
        "labels": labels,
        "series": series,
    });
    if let Some(title) = args["title"]
        .as_str()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        spec["title"] = json!(title);
    }
    if let Some(unit) = args["unit"]
        .as_str()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        spec["unit"] = json!(unit);
    }
    if let Some(obj) = args["headline"].as_object() {
        if let Some(val) = obj
            .get("value")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let mut h = json!({ "value": val });
            if let Some(label) = obj
                .get("label")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                h["label"] = json!(label);
            }
            if let Some(delta) = obj
                .get("delta")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                h["delta"] = json!(delta);
            }
            if let Some(better) = obj
                .get("better")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                h["better"] = json!(better);
            }
            spec["headline"] = h;
        }
    }
    if let Some(obj) = args["reference"].as_object()
        && let Some(val) = obj.get("value").and_then(Value::as_f64).filter(|n| n.is_finite())
    {
        let mut r = json!({ "value": val });
        if let Some(label) = obj
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            r["label"] = json!(label);
        }
        spec["reference"] = r;
    }
    Ok(spec)
}

fn choices_spec(args: &Value) -> Result<Value, String> {
    let options = strings(&args["options"])
        .filter(|o| (2..=6).contains(&o.len()))
        .ok_or("choices need 2 to 6 options")?;
    let recommended = args["recommended"]
        .as_u64()
        .map(|ix| ix as usize)
        .filter(|&ix| ix < options.len());
    Ok(json!({"component": "choices", "options": options, "recommended": recommended}))
}

fn commands_spec(args: &Value) -> Result<Value, String> {
    let items: Vec<Value> = args["items"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .filter_map(|item| {
            let (content, run) = (
                item["content"].as_str()?.trim(),
                item["run"].as_str()?.trim(),
            );
            if content.is_empty() || run.is_empty() || run.lines().count() > 12 {
                return None;
            }
            let risky = item["risky"] == true || risky_words(run);
            Some(json!({"content": content, "run": run, "risky": risky}))
        })
        .take(MAX_COMMANDS)
        .collect();
    if items.is_empty() {
        return Err("a command needs the block text and the command to type".into());
    }
    Ok(json!({"component": "commands", "items": items}))
}

fn documents_spec(args: &Value) -> Result<Value, String> {
    let paths = strings(&args["paths"])
        .filter(|paths| !paths.is_empty() && paths.len() <= MAX_FILES)
        .ok_or("Provide 1 to 20 local document paths.")?;
    let root = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for path in paths {
        let full = root.join(&path);
        if keel_proto::document_type(&full).is_none() {
            return Err(format!(
                "Unsupported document format for {path}. Use PDF, PPTX, DOCX, DOC, RTF or ODT."
            ));
        }
        if !seen.insert(full.clone()) {
            continue;
        }
        let meta = full
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .ok_or_else(|| format!("Couldn’t find the document {path}."))?;
        files.push(json!({"path": path, "bytes": meta.len()}));
    }
    Ok(json!({"component": "documents", "root": root, "files": files}))
}

/// The MCP process sees the working tree, but only the engine has the
/// harness's successful before/after observations for this particular run.
pub(super) struct TurnEdits {
    root: std::path::PathBuf,
    // A second edit may overlap the first. Don't sum overlapping previews
    // or substitute Git's repository-wide counts for this turn's counts.
    paths: std::collections::HashMap<std::path::PathBuf, Option<(usize, usize)>>,
}

impl TurnEdits {
    pub(super) fn new(root: std::path::PathBuf) -> Self {
        Self {
            root,
            paths: Default::default(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.paths.clear();
    }

    fn relative<'a>(&self, path: &'a str) -> Option<&'a std::path::Path> {
        use std::path::{Component, Path};
        let path = Path::new(path);
        let path = if path.is_absolute() {
            path.strip_prefix(&self.root).ok()?
        } else {
            path
        };
        let path = path.strip_prefix(".").unwrap_or(path);
        (!path.as_os_str().is_empty()
            && path
                .components()
                .all(|part| matches!(part, Component::Normal(_))))
        .then_some(path)
    }

    pub(super) fn record(&mut self, diff: &keel_proto::ToolDiff) {
        if diff.old_text.as_ref() == Some(&diff.new_text) {
            return;
        }
        let Some(path) = self.relative(&diff.path) else {
            return;
        };
        let added = diff.new_text.lines().count();
        let removed = diff
            .old_text
            .as_deref()
            .map_or(0, |old| old.lines().count());
        self.paths
            .entry(path.to_owned())
            .and_modify(|counts| *counts = None)
            .or_insert(Some((added, removed)));
    }

    pub(super) fn filter_card(&self, spec: &Value) -> Result<Value, String> {
        let root = spec["root"].as_str().ok_or("Missing Files card root")?;
        if std::path::Path::new(root) != self.root {
            return Err("Files card belongs to another workspace".into());
        }
        let mut seen = std::collections::HashSet::new();
        let files: Vec<_> = spec["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|file| {
                let path = self.relative(file["path"].as_str()?)?;
                let counts = self.paths.get(path)?;
                if !seen.insert(path) {
                    return None;
                }
                let mut row = json!({"path": path, "status": file["status"]});
                if let Some((added, removed)) = counts {
                    row["added"] = json!(added);
                    row["removed"] = json!(removed);
                }
                Some(row)
            })
            .collect();
        if files.is_empty() {
            return Err(
                "No requested files have verified edits from this turn. Skip the Files card."
                    .into(),
            );
        }
        Ok(json!({"component":"files", "root":root, "files":files, "more":0}))
    }
}

fn files_spec(args: &Value) -> Result<Value, String> {
    let paths = strings(&args["paths"])
        .filter(|p| !p.is_empty())
        .ok_or("files needs the paths this turn changed")?;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    // Status paths are relative to the repository, even for a chat opened
    // in a subdirectory. Use the same status records as the Changes pane.
    let prefix = crate::repo::run_git_cmd_sync(&cwd, &["rev-parse", "--show-prefix"]);
    match prefix {
        Ok(prefix) => {
            let changes = crate::files::changes(&cwd)?;
            changed_files_spec(&cwd, &prefix, paths, changes)
        }
        Err(_) => {
            // Scratch folders can still deliver previews without Git.
            if paths
                .iter()
                .all(|p| keel_proto::document_type(std::path::Path::new(p)).is_some())
            {
                return documents_spec(args);
            }
            if let [path] = paths.as_slice() {
                let full = cwd.join(path);
                let ext = full
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                if (ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
                    && full.is_file()
                {
                    return Ok(
                        json!({"component":"documents", "root":cwd, "files":[{"path":path}]}),
                    );
                }
            }
            Err("Cannot verify file changes without Git status.".into())
        }
    }
}

fn changed_files_spec(
    cwd: &std::path::Path,
    prefix: &str,
    paths: Vec<String>,
    changes: Vec<crate::files::Change>,
) -> Result<Value, String> {
    let mut by_path: std::collections::HashMap<_, _> = changes
        .into_iter()
        .map(|change| (std::path::PathBuf::from(&change.path), change))
        .collect();
    let mut files = Vec::new();
    for path in paths {
        let full = cwd.join(path);
        let Ok(relative) = full.strip_prefix(cwd) else {
            continue;
        };
        let Some(mut change) = by_path.remove(&std::path::Path::new(prefix).join(relative)) else {
            continue;
        };
        if change.status != 'D' && keel_proto::document_type(&full).is_some() && !full.is_file() {
            continue;
        }
        change.path = relative.to_string_lossy().into_owned();
        files.push(change);
        if files.len() == MAX_FILES {
            break;
        }
    }
    if files.is_empty() {
        return Err("None of the requested paths have Git changes. Skip the Files card.".into());
    }
    Ok(json!({"component": "files", "root": cwd, "files": files, "more": 0}))
}

fn is_image_ext(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "avif" | "svg"
            )
        })
}

fn images_spec(args: &Value) -> Result<Value, String> {
    let raw = strings(&args["paths"])
        .or_else(|| strings(&args["images"]))
        .filter(|p| !p.is_empty())
        .ok_or("images needs one or more image file paths")?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let mut seen = std::collections::HashSet::new();
    let mut paths = Vec::new();
    for entry in raw.into_iter().take(MAX_FILES) {
        let trimmed = entry.trim().trim_matches('`');
        if trimmed.starts_with("http://")
            || trimmed.starts_with("https://")
            || trimmed.starts_with("data:")
        {
            continue;
        }
        let cleaned = trimmed.strip_prefix("file://").unwrap_or(trimmed);
        if cleaned.contains("://") {
            continue;
        }
        let expanded = if let Some(rest) = cleaned.strip_prefix("~/") {
            std::env::var("HOME")
                .map(|home| format!("{}/{rest}", home.trim_end_matches('/')))
                .unwrap_or_else(|_| cleaned.to_string())
        } else {
            cleaned.strip_prefix("./").unwrap_or(cleaned).to_string()
        };
        if expanded.is_empty() || !is_image_ext(&expanded) {
            continue;
        }
        let resolved = {
            let p = std::path::Path::new(&expanded);
            if p.is_absolute() {
                expanded
            } else {
                let joined = cwd.join(p);
                if joined.is_file() {
                    joined.to_string_lossy().into_owned()
                } else {
                    expanded
                }
            }
        };
        if seen.insert(resolved.clone()) {
            paths.push(resolved);
        }
    }
    if paths.is_empty() {
        return Err("images needs valid image paths (.png, .jpg, .webp, .gif, .svg)".into());
    }
    let root = cwd.to_string_lossy().into_owned();
    Ok(json!({"component": "images", "root": root, "paths": paths}))
}

fn steps_spec(args: &Value) -> Result<Value, String> {
    let items = strings(&args["items"])
        .filter(|s| (2..=MAX_STEPS).contains(&s.len()))
        .ok_or("steps need 2 to 8 items")?;
    let current = args["current"]
        .as_u64()
        .map(|ix| ix as usize)
        .filter(|&ix| ix < items.len());
    let kind = match args["kind"].as_str() {
        Some("guide") => "guide",
        _ => "task",
    };
    Ok(json!({"component": "steps", "items": items, "current": current, "kind": kind}))
}

fn callout_spec(args: &Value) -> Result<Value, String> {
    if !matches!(args["scope"].as_str(), Some("using_result" | "next_step")) {
        return Err("Skip the card for subject matter or background facts. Only use a callout for an action affected by a concrete risk or prerequisite.".into());
    }
    let text = args["text"].as_str().unwrap_or("").trim();
    if text.is_empty() || text.chars().count() > MAX_CALLOUT {
        return Err("a callout is one sentence, at most 160 characters".into());
    }
    let kind = match args["kind"].as_str() {
        Some("warning") => "warning",
        _ => "note",
    };
    Ok(json!({"component": "callout", "kind": kind, "text": text}))
}

fn compare_spec(args: &Value) -> Result<Value, String> {
    let columns: Vec<Value> = args["columns"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .filter_map(|col| {
            let title = col["title"].as_str()?.trim();
            let points = strings(&col["points"]).filter(|p| !p.is_empty())?;
            if title.is_empty() || points.is_empty() {
                return None;
            }
            let mut obj = json!({
                "title": title,
                "points": points.into_iter().take(MAX_POINTS).collect::<Vec<_>>(),
                "recommended": col["recommended"] == true,
            });
            if let Some(summary) = col["summary"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj["summary"] = json!(summary);
            }
            Some(obj)
        })
        .take(3)
        .collect();
    if columns.len() < 2 {
        return Err("a comparison needs two columns".into());
    }
    Ok(json!({"component": "compare", "columns": columns}))
}

/// Mermaid source the host can draw. It is rendered here the way the card
/// renders it (merman, resvg-safe SVG), so a card that is stored draws, and a
/// source that doesn't goes back to the agent with merman's reason.
fn diagram_spec(args: &Value) -> Result<Value, String> {
    use merman::svg::SvgPipeline;
    use merman::{OperationControl, RenderOutput, RenderRequest, Renderer, SvgRequest};
    let source = args["source"].as_str().unwrap_or("").trim();
    if source.is_empty() {
        return Err("source must be Mermaid, such as flowchart TD".into());
    }
    let request = SvgRequest {
        pipeline: Some(SvgPipeline::resvg_safe()),
        ..SvgRequest::default()
    };
    match Renderer::new().render(RenderRequest::svg(source, OperationControl::new(), request)) {
        Ok(RenderOutput::Svg(Some(_))) => {
            Ok(json!({"component": "diagram", "format": "mermaid", "source": source}))
        }
        Ok(_) => Err(
            "Mermaid drew nothing from this source; check the diagram type on the first line"
                .into(),
        ),
        Err(err) => Err(format!(
            "Mermaid could not draw this: {err}. Fix the source and call again."
        )),
    }
}

fn tests_spec(args: &Value) -> Result<Value, String> {
    let n = |key: &str| args[key].as_u64().unwrap_or(0);
    let (passed, failed, skipped, not_run) =
        (n("passed"), n("failed"), n("skipped"), n("not_run"));
    if passed + failed + skipped + not_run == 0 {
        return Err("a test card needs the run's counts".into());
    }
    let failures = strings(&args["failures"])
        .unwrap_or_default()
        .into_iter()
        .take(MAX_FAILURES)
        .collect::<Vec<_>>();
    let mut out = json!({
        "component": "tests",
        "command": args["command"].as_str().unwrap_or("").trim(),
        "passed": passed,
        "failed": failed,
        "skipped": skipped,
        "failures": failures,
    });
    if not_run > 0 {
        out["not_run"] = json!(not_run);
    }
    Ok(out)
}

fn mr_call_spec(args: &Value) -> Result<Value, String> {
    let url = args["url"].as_str().unwrap_or("").trim();
    let mr = keel_proto::mr::parse_url(url).ok_or("url must be a merge request link, like https://gitlab.com/group/project/-/merge_requests/42")?;
    Ok(mr_card(&mr, &json!({}), args["offer_merge"] == true))
}

fn strings(value: &Value) -> Option<Vec<String>> {
    Some(
        value
            .as_array()?
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertised_ui_tools_match_the_canonical_namespaces() {
        let wire = ui_tools();
        let mut names: Vec<_> = wire
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        let mut expected = UI_TOOLS;
        names.sort_unstable();
        expected.sort_unstable();
        assert_eq!(names, expected);
    }

    use serde_json::json;

    #[test]
    fn file_edits_are_scoped_to_the_workspace_and_turn() {
        let mut edits = TurnEdits::new("/repo".into());
        let spec = json!({"component":"files", "root":"/repo", "more":8, "files":[
            {"path":"dirty.rs","status":"M"},
            {"path":"./edited.rs","status":"M","added":99,"removed":42},
            {"path":"/repo/edited.rs","status":"M"},
            {"path":"noop.rs","status":"M"}
        ]});
        let edit = |path: &str, new: &str| keel_proto::ToolDiff {
            path: path.into(),
            old_text: Some("old".into()),
            new_text: new.into(),
        };
        edits.record(&edit("noop.rs", "old"));
        edits.record(&edit("/other/dirty.rs", "new"));
        assert!(edits.filter_card(&spec).is_err());
        edits.record(&edit("edited.rs", "one\ntwo"));
        let card = edits.filter_card(&spec).unwrap();
        assert_eq!(
            card["files"],
            json!([{"path":"edited.rs","status":"M","added":2,"removed":1}])
        );
        assert_eq!(card["more"], 0);
        let mut other = spec.clone();
        other["root"] = json!("/other");
        assert!(edits.filter_card(&other).is_err());
        edits.record(&edit("edited.rs", "again"));
        assert!(
            edits.filter_card(&spec).unwrap()["files"][0]
                .get("added")
                .is_none()
        );
        edits.clear();
        assert!(edits.filter_card(&spec).is_err());
    }

    #[test]
    fn files_card_requires_git_evidence_and_keeps_only_requested_changes() {
        let cwd = std::path::Path::new("/repo/crates/engine");
        let modified = |name: &str| crate::files::Change {
            path: format!("crates/engine/src/{name}"),
            status: 'M',
            added: None,
            removed: None,
        };
        let card = |paths| {
            changed_files_spec(
                cwd,
                "crates/engine/",
                paths,
                vec![
                    modified("other.rs"),
                    modified("removed.pdf"),
                    modified("binary.dat"),
                ],
            )
        };
        assert!(card(vec!["src/browser.rs".into()]).is_err());
        let spec = card(vec![
            "src/browser.rs".into(),
            "src/removed.pdf".into(),
            "./src/binary.dat".into(),
            "/repo/crates/engine/src/binary.dat".into(),
        ])
        .unwrap();
        assert_eq!(spec["files"].as_array().unwrap().len(), 1);
        assert_eq!(spec["files"][0]["path"], "src/binary.dat");
        assert_eq!(spec["files"][0]["status"], "M");
    }

    #[test]
    fn a_chart_call_becomes_the_same_spec_a_table_would() {
        let spec = ui_call(
            "show_chart",
            &json!({
                "kind": "bar",
                "x": "crate",
                "labels": ["ui", "engine"],
                "series": [
                    {"name": "before (s)", "values": [41.2, 33.5]},
                    {"name": "after (s)", "values": [28.7, 30.1]}
                ]
            }),
        )
        .unwrap()
        .unwrap();
        let spec: Value = serde_json::from_str(&spec).unwrap();
        assert_eq!(spec["component"], "chart");
        assert_eq!(spec["labels"], json!(["ui", "engine"]));
        assert_eq!(
            spec["series"][1],
            json!({"name": "after (s)", "values": [28.7, 30.1]})
        );
        // A gap is null, never zero. A one-number series is not a chart.
        let gapped = ui_call(
            "mcp__keel-ui__show_chart",
            &json!({
                "kind": "line", "x": "route", "labels": ["/", "/p"],
                "series": [{"name": "gzip", "values": [410, null]}]
            }),
        );
        assert!(gapped.unwrap().is_err());
        assert!(ui_call("bash", &json!({})).is_none());

        let with_meta = ui_call(
            "show_chart",
            &json!({
                "kind": "bar",
                "title": "Revenue and costs by month",
                "unit": "$k",
                "headline": {
                    "value": "$142.5k",
                    "label": "Total revenue",
                    "delta": "+14%",
                    "better": "higher"
                },
                "x": "Month",
                "labels": ["Jan", "Feb"],
                "series": [
                    {"name": "Revenue", "values": [42.0, 55.0]}
                ]
            }),
        )
        .unwrap()
        .unwrap();
        let with_meta: Value = serde_json::from_str(&with_meta).unwrap();
        assert_eq!(with_meta["title"], "Revenue and costs by month");
        assert_eq!(with_meta["unit"], "$k");
        assert_eq!(with_meta["headline"]["value"], "$142.5k");
        assert_eq!(with_meta["headline"]["delta"], "+14%");
    }

    #[test]
    fn a_choice_call_keeps_only_a_real_pick() {
        let spec: Value = serde_json::from_str(
            &ui_call(
                "show_choices",
                &json!({
                    "options": ["Redis", "Memory"], "recommended": 1
                }),
            )
            .unwrap()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(spec["recommended"], 1);
        assert!(
            ui_call("show_choices", &json!({"options": ["only"]}))
                .unwrap()
                .is_err()
        );
        let out = ui_call(
            "show_choices",
            &json!({"options": ["a", "b"], "recommended": 5}),
        )
        .unwrap()
        .unwrap();
        assert!(serde_json::from_str::<Value>(&out).unwrap()["recommended"].is_null());
    }

    #[test]
    fn a_command_call_marks_a_push_risky_even_if_the_agent_does_not() {
        let spec: Value = serde_json::from_str(
            &ui_call(
                "show_commands",
                &json!({
                    "items": [
                        {"content": "$ cargo t\ntest result: ok", "run": "cargo t"},
                        {"content": "git push --force", "run": "git push --force", "risky": false}
                    ]
                }),
            )
            .unwrap()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(spec["items"][0]["risky"], false);
        assert_eq!(spec["items"][1]["risky"], true);
    }

    #[test]
    fn ui_card_dispatch_requires_an_exact_name_and_preserves_aliases() {
        let args = json!({"options": ["A", "B"]});
        let expected = ui_call("show_choices", &args).unwrap().unwrap();
        for name in [
            "show_choices",
            "keel-ui__show_choices",
            "mcp__keel-ui__show_choices",
            "mcp__keel_ui__show_choices",
            "keel-ui_show_choices",
        ] {
            assert!(keel_proto::is_ui_tool(name), "{name}");
            assert_eq!(ui_call(name, &args), Some(Ok(expected.clone())), "{name}");
        }

        for name in [
            "other__show_choices",
            "mcp__other__show_choices",
            "other_show_choices",
            "other__keel-ui__show_choices",
            "mcp__keel-ui__different_show_choices",
            "show_choices_extra",
            "show_stats",
        ] {
            assert!(!keel_proto::is_ui_tool(name), "{name}");
            assert!(ui_call(name, &args).is_none(), "{name}");
        }
        let args = json!({"items": ["One", "Two"]});
        assert_eq!(
            card(ui_call("keel-ui__task_steps", &args)),
            card(ui_call("keel-ui__show_steps", &args)),
        );
    }

    /// The spec a call printed: its last line, as the engine reads it.
    fn card(out: Option<Result<String, String>>) -> Value {
        serde_json::from_str(out.unwrap().unwrap().lines().last().unwrap()).unwrap()
    }

    #[test]
    fn callout_requires_a_task_scope_and_keeps_delivery_risks() {
        let mut fact = json!({"kind": "warning", "text": "The product uses remote providers."});
        assert!(ui_call("show_callout", &fact).unwrap().is_err());
        fact["scope"] = json!("subject_matter");
        assert!(ui_call("show_callout", &fact).unwrap().is_err());

        let warning = card(ui_call(
            "show_callout",
            &json!({
                "scope": "using_result", "kind": "warning",
                "text": "Remove private comments from the DOCX before sharing it with clients."
            }),
        ));
        assert_eq!(warning["kind"], "warning");
    }

    #[test]
    fn explain_cards_keep_a_real_shape_and_drop_a_restatement() {
        let steps = card(ui_call(
            "show_steps",
            &json!({
                "items": ["Read the test", "Close the watcher", "Rerun it"], "current": 1
            }),
        ));
        assert_eq!(steps["current"], 1);
        assert_eq!(steps["kind"], "task");
        let guide_steps = card(ui_call(
            "show_steps",
            &json!({"items": ["1", "2"], "kind": "guide"}),
        ));
        assert_eq!(guide_steps["kind"], "guide");
        let task_card = card(ui_call("task_steps", &json!({"items": ["1", "2"]})));
        assert_eq!(task_card["kind"], "task");
        assert!(
            ui_call("show_steps", &json!({"items": ["only"]}))
                .unwrap()
                .is_err()
        );
        assert!(
            ui_call("show_steps", &json!({"items": ["a", "b"], "current": 9}))
                .unwrap()
                .unwrap()
                .contains("\"current\":null")
        );

        let note: Value = serde_json::from_str(
            &ui_call(
                "show_callout",
                &json!({
                    "scope": "next_step", "kind": "warning", "text": "  Closing the cache drops in-flight reads.  "
                }),
            )
            .unwrap()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(note["text"], "Closing the cache drops in-flight reads.");
        assert!(
            ui_call(
                "show_callout",
                &json!({"scope": "using_result", "kind": "note", "text": "x".repeat(161)})
            )
            .unwrap()
            .is_err()
        );

        let compared = card(ui_call(
            "show_compare",
            &json!({
                "columns": [
                    {"title": "Redis", "summary": "Best for persistence", "points": ["Survives a restart"], "recommended": true},
                    {"title": "Memory", "summary": " ", "points": ["Nothing to run"]}
                ]
            }),
        ));
        assert_eq!(compared["columns"][0]["recommended"], true);
        assert_eq!(compared["columns"][0]["summary"], "Best for persistence");
        assert!(compared["columns"][1].get("summary").is_none());
        assert!(
            ui_call(
                "show_compare",
                &json!({"columns": [{"title": "Only", "points": ["a"]}]})
            )
            .unwrap()
            .is_err()
        );

        let drawn = "flowchart TD\n  A[\"/auth/login\"] -->|click| B{success?}\n  B -->|yes| C[Dashboard<br/>with permissions]";
        let diagram = card(ui_call("show_diagram", &json!({"source": drawn})));
        assert_eq!(diagram["format"], "mermaid");
        assert!(
            ui_call("show_diagram", &json!({"source": drawn}))
                .unwrap()
                .unwrap()
                .starts_with("Shown to the user")
        );
        // A source Mermaid can't parse goes back with the reason, so the agent fixes it.
        let broken = ui_call(
            "show_diagram",
            &json!({"source": "flowchart TD\n  A[unclosed --> B"}),
        )
        .unwrap()
        .unwrap_err();
        assert!(
            broken.starts_with("Mermaid could not draw this"),
            "{broken}"
        );
        assert!(
            ui_call("show_diagram", &json!({"source": "┌───┐\n│ A │\n└───┘"}))
                .unwrap()
                .is_err(),
            "box art is not Mermaid"
        );
        assert_eq!(diagram["component"], "diagram");
        assert!(
            ui_call("show_diagram", &json!({"source": "just words"}))
                .unwrap()
                .is_err()
        );

        let tests: Value = serde_json::from_str(&ui_call("show_tests", &json!({
            "command": "cargo test", "passed": 170, "failed": 2, "failures": ["session::drop_closes_watcher"]
        })).unwrap().unwrap()).unwrap();
        assert_eq!(tests["failed"], 2);
        assert!(
            ui_call("show_tests", &json!({"passed": 0, "failed": 0}))
                .unwrap()
                .is_err()
        );
        assert!(keel_proto::is_ui_tool("mcp__keel-ui__show_callout"));
    }

    #[test]
    fn files_tool_is_advertised_for_useful_navigation_not_redundant_recaps() {
        let tools = ui_tools();
        let files = tools
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "show_files")
            .unwrap();
        let description = files["description"].as_str().unwrap();
        assert!(description.contains("when requested"));
        assert!(description.contains("clickable paths or an HTML preview"));
        assert!(description.contains("only repeat a brief edit recap"));
        assert!(description.contains("not verification"));
        assert_eq!(files["inputSchema"]["required"], json!(["paths"]));
    }

    #[test]
    fn progress_tools_are_advertised_for_milestones_not_quick_answers() {
        let tools = ui_tools();
        for name in ["show_steps", "task_steps"] {
            let tool = tools
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == name)
                .unwrap();
            let description = tool["description"].as_str().unwrap();
            assert!(description.contains("distinct milestones worth tracking"));
            assert!(description.contains("not brief factual answers"));
        }
    }

    #[test]
    fn plan_tool_is_advertised_for_proposed_work_not_factual_answers() {
        let tools = ui_tools();
        let plan = tools
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "show_plan")
            .unwrap();
        let description = plan["description"].as_str().unwrap();
        assert!(description.contains("requested plan or for changes that need approval"));
        assert!(description.contains("Do not use this card for a factual answer"));
        assert!(description.contains("every requested verification target"));
        assert!(description.contains("protected controls that must stay unchanged"));
        assert!(description.contains("propose checks without claiming they passed"));
        assert!(description.contains("Call once and stop"));
    }

    #[test]
    fn a_plan_spec_round_trips_and_a_spec_without_title_or_steps_is_rejected() {
        let spec = card(ui_call(
            "show_plan",
            &json!({
                "title": "Ship plan mode",
                "summary": "Add a plan card and keep tools read-only until it is approved.",
                "footer": "Touches the composer and the harness gate.",
                "steps": [
                    {"title": "Read the composer", "kind": "read", "targets": ["crates/ui/src/view/composer_view.rs"]},
                    {"title": "Add the card", "kind": "edit", "targets": ["crates/ui/src/transcript.rs"]},
                    {"title": "Run the tests", "kind": "run", "targets": ["cargo test -p keel-ui"]},
                    {"title": "Note the limit", "kind": "nope", "targets": []}
                ]
            }),
        ));
        assert_eq!(spec["component"], "plan");
        assert_eq!(spec["title"], "Ship plan mode");
        assert_eq!(spec["steps"][0]["kind"], "read");
        assert_eq!(spec["steps"][3]["kind"], "other");
        assert!(
            ui_call(
                "show_plan",
                &json!({"summary": "x", "steps": [{"title": "A", "kind": "read"}]})
            )
            .unwrap()
            .unwrap_err()
            .contains("title")
        );
        assert!(
            ui_call("show_plan", &json!({"title": "T", "steps": []}))
                .unwrap()
                .unwrap_err()
                .contains("step")
        );
        assert!(
            ui_call(
                "show_plan",
                &json!({"title": "T", "steps": [{"title": "  ", "kind": "read"}]})
            )
            .unwrap()
            .is_err()
        );
        assert!(ui_call("show_chart", &json!({"kind": "bar"})).is_some());
        let chart = ui_call(
            "show_chart",
            &json!({"kind": "bar", "x": "c", "labels": ["a", "b"], "series": [{"name": "n", "values": [1, 2]}]}),
        )
        .unwrap()
        .unwrap();
        assert!(!chart.contains("\"component\":\"plan\""));
    }

    #[test]
    fn current_image_schema_and_legacy_argument_render_the_same_gallery() {
        let tools = ui_tools();
        let schema = &tools.as_array().unwrap().iter()
            .find(|tool| tool["name"] == "show_images").unwrap()["inputSchema"];
        assert_eq!(schema["properties"]["images"]["type"], "array");
        assert_eq!(schema["anyOf"], json!([
            {"required": ["paths"]}, {"required": ["images"]}
        ]));
        let preferred = ui_call("show_images", &json!({"paths": ["docs/cover.png"]}));
        let legacy = ui_call("show_images", &json!({"images": ["docs/cover.png"]}));
        assert_eq!(card(preferred), card(legacy));
    }

    #[test]
    fn an_images_call_normalizes_and_deduplicates_paths() {
        let spec = card(ui_call(
            "show_images",
            &json!({"paths": ["./docs/a.png", "docs/a.png", "https://example.com/x.png", "notes.txt", "b.webp"]}),
        ));
        assert_eq!(spec["component"], "images");
        assert_eq!(spec["paths"], json!(["docs/a.png", "b.webp"]));
        assert!(keel_proto::is_ui_tool("mcp__keel-ui__show_images"));
        assert!(
            ui_call("show_images", &json!({"paths": ["notes.txt"]}))
                .unwrap()
                .is_err()
        );
        assert!(
            ui_call("show_images", &json!({"paths": []}))
                .unwrap()
                .is_err()
        );
    }
}
