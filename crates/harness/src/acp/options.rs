//! Shared ACP config decoding for picker discovery and live admission.
use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::wire::fail;
use super::{ACP_AGENT_DEFAULT, AcpProvider, opaque};
use crate::HarnessError;

const MAX_NODES: usize = 2048;
const MAX_DEPTH: usize = 6;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpModelOptions {
    pub models: Vec<AcpOption>,
    pub reasoning: Vec<AcpOption>,
    pub current_model: Option<String>,
    pub current_reasoning: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpOption {
    pub id: String,
    pub name: String,
    /// Exact context capacity, only when the vendor catalog identifies it
    /// for this model. Not inferred from use, thinking level or model labels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// An explicitly documented display bound (such as "512K"), not a live
    /// session limit or an exact count. Only model options can have this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_upper_bound: Option<String>,
}

impl AcpModelOptions {
    pub(super) fn include_documented_context(&mut self, provider: AcpProvider) {
        if provider != AcpProvider::Antigravity {
            return;
        }
        for model in &mut self.models {
            if model.context_window.is_none()
                && matches!(
                    model.id.as_str(),
                    "gemini-4-neon"
                        | "gemini-4-neon-low"
                        | "gemini-4-neon-medium"
                        | "gemini-4-neon-high"
                        | "gemini-4-neon-xhigh"
                )
            {
                // Google gives the standalone Antigravity route "up to 512K
                // tokens". The modern ID and four exact legacy effort IDs
                // were observed in the installed 1.5.30 ACP catalog:
                // https://antigravity.google/docs/models/#gemini-4-neon
                // Keep the published display units rather than guessing how
                // the provider expands K or treating a bound as measured.
                model.context_window_upper_bound = Some("512K".into());
            }
        }
    }
}

pub(super) struct Selection {
    pub(super) id: String,
    current: Option<String>,
    choices: Vec<AcpOption>,
}

impl Selection {
    pub(super) fn offers(&self, value: &str) -> bool {
        self.choices.iter().any(|option| option.id == value)
    }

    pub(super) fn confirms(&self, value: &str) -> bool {
        self.current.as_deref() == Some(value)
    }
}

pub(super) fn report(options: &Value) -> Result<AcpModelOptions, HarnessError> {
    let model = parse(options, "model")?;
    let reasoning = parse(options, "thought_level")?;
    Ok(AcpModelOptions {
        current_model: model.as_ref().and_then(|s| s.current.clone()),
        current_reasoning: reasoning.as_ref().and_then(|s| s.current.clone()),
        models: model.map(|s| s.choices).unwrap_or_default(),
        reasoning: reasoning.map(|s| s.choices).unwrap_or_default(),
    })
}

pub(super) fn parse(options: &Value, category: &str) -> Result<Option<Selection>, HarnessError> {
    if options.is_null() {
        return Ok(None);
    }
    let raw = options
        .as_array()
        .ok_or_else(|| fail("agent returned invalid session configuration"))?;
    let mut matching = raw.iter().filter(|v| {
        v.get("category").and_then(Value::as_str) == Some(category)
            && v.get("type").and_then(Value::as_str) == Some("select")
    });
    let Some(option) = matching.next() else {
        return Ok(None);
    };
    if matching.next().is_some() {
        return Err(fail(
            "the installed agent advertised ambiguous model configuration",
        ));
    }
    let id = option
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| fail("the agent sent an invalid config option"))?;
    let id = opaque(id)?.to_owned();
    let rows = option
        .get("options")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("the agent sent an invalid config option list"))?;
    let mut choices = Vec::new();
    let mut ids = HashSet::new();
    let mut nodes = 0;
    flatten(rows, 0, &mut nodes, &mut ids, &mut choices)?;
    if category == "model" && ids.contains(ACP_AGENT_DEFAULT) {
        return Err(fail("the agent advertised a model ID reserved by Keel"));
    }
    // A currentValue alone may be stale or echoed. Only report exact live
    // values that also occur in the same offered list.
    let current = option
        .get("currentValue")
        .and_then(Value::as_str)
        .filter(|value| ids.contains(value))
        .map(str::to_owned);
    Ok(Some(Selection {
        id,
        current,
        choices,
    }))
}

fn flatten<'a>(
    rows: &'a [Value],
    depth: usize,
    nodes: &mut usize,
    ids: &mut HashSet<&'a str>,
    out: &mut Vec<AcpOption>,
) -> Result<(), HarnessError> {
    if depth > MAX_DEPTH {
        return Err(fail("the agent's model choices are nested too deeply"));
    }
    for row in rows {
        *nodes += 1;
        if *nodes > MAX_NODES {
            return Err(fail("the agent offered too many configuration choices"));
        }
        match (row.get("value"), row.get("options")) {
            (Some(Value::String(value)), None) => {
                let value = opaque(value)?;
                if !ids.insert(value) {
                    return Err(fail("the agent offered duplicate configuration values"));
                }
                let name = row
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|s| super::events::safe_text(s, 240, false))
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(|| {
                        fail("the agent offered a configuration value without a display name")
                    })?;
                out.push(AcpOption {
                    id: value.to_owned(),
                    name,
                    ..AcpOption::default()
                });
            }
            (None, Some(Value::Array(children))) => flatten(children, depth + 1, nodes, ids, out)?,
            _ => return Err(fail("the agent offered an invalid configuration choice")),
        }
    }
    Ok(())
}
