//! File-backed automations store, 5-field cron & preset scheduler, and per-automation memory.
//!
//! Layout under `{profile}` (e.g. `~/Library/Application Support/Keel/profiles/local`):
//! ```text
//! {profile}/automations/<slug>/automation.toml
//! {profile}/automations/<slug>/MEMORY.md
//! ```

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{Datelike, Duration, Local, TimeZone, Timelike};
use keel_proto::automations::{
    AUTOMATION_SCHEMA_VERSION, AutomationConfig, AutomationSchedule, AutomationScheduleKind,
    validate_automation_slug,
};

const AUTOMATIONS_DIR: &str = "automations";
const CONFIG_FILE: &str = "automation.toml";
const MEMORY_FILE: &str = "MEMORY.md";
const MEMORY_CAP_BYTES: usize = 16 * 1024;

pub fn automations_root(profile: &Path) -> PathBuf {
    profile.join(AUTOMATIONS_DIR)
}

pub fn automation_dir(profile: &Path, id: &str) -> Result<PathBuf, String> {
    validate_automation_slug(id)?;
    Ok(automations_root(profile).join(id))
}

pub fn automation_config_path(profile: &Path, id: &str) -> Result<PathBuf, String> {
    Ok(automation_dir(profile, id)?.join(CONFIG_FILE))
}

pub fn automation_memory_path(profile: &Path, id: &str) -> Result<PathBuf, String> {
    Ok(automation_dir(profile, id)?.join(MEMORY_FILE))
}

/// Lists all valid automations under `{profile}/automations/`, sorted by name then id.
pub fn list_automations(profile: &Path) -> Vec<AutomationConfig> {
    let root = automations_root(profile);
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let cfg_path = path.join(CONFIG_FILE);
        let Ok(raw) = fs::read_to_string(&cfg_path) else {
            continue;
        };
        match toml::from_str::<AutomationConfig>(&raw) {
            Ok(mut cfg) => {
                if cfg.id.is_empty()
                    && let Some(dir_name) = path.file_name().and_then(|n| n.to_str())
                {
                    cfg.id = dir_name.to_string();
                }
                if validate_automation_slug(&cfg.id).is_ok() {
                    out.push(cfg);
                }
            }
            Err(err) => {
                tracing::warn!(
                    target: "keel_engine",
                    path = %cfg_path.display(),
                    error = %err,
                    "skipping malformed automation.toml"
                );
            }
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

pub fn read_automation(profile: &Path, id: &str) -> Result<AutomationConfig, String> {
    let path = automation_config_path(profile, id)?;
    let raw = fs::read_to_string(&path).map_err(|e| format!("automation not found: {e}"))?;
    toml::from_str(&raw).map_err(|e| format!("invalid automation.toml: {e}"))
}

pub fn save_automation(profile: &Path, config: &AutomationConfig) -> Result<(), String> {
    validate_automation_slug(&config.id)?;
    if config.name.trim().is_empty() {
        return Err("automation name cannot be empty".to_string());
    }
    if config.prompt.trim().is_empty() {
        return Err("automation prompt cannot be empty".to_string());
    }
    validate_schedule(&config.schedule)?;

    let dir = automation_dir(profile, &config.id)?;
    fs::create_dir_all(&dir).map_err(|e| format!("create automation dir: {e}"))?;

    let mut normalized = config.clone();
    if normalized.schema == 0 {
        normalized.schema = AUTOMATION_SCHEMA_VERSION;
    }
    let body =
        toml::to_string_pretty(&normalized).map_err(|e| format!("serialize automation: {e}"))?;
    write_atomic(&dir.join(CONFIG_FILE), body.as_bytes())
}

pub fn delete_automation(profile: &Path, id: &str) -> Result<(), String> {
    let dir = automation_dir(profile, id)?;
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("delete automation dir: {e}"))?;
    }
    Ok(())
}

pub fn read_memory(profile: &Path, id: &str) -> Option<String> {
    let path = automation_memory_path(profile, id).ok()?;
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= MEMORY_CAP_BYTES {
        Some(trimmed.to_string())
    } else {
        let mut end = MEMORY_CAP_BYTES;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        Some(format!(
            "{}\n\n(Automation memory truncated at {} bytes.)",
            &trimmed[..end],
            MEMORY_CAP_BYTES
        ))
    }
}

pub fn write_memory(profile: &Path, id: &str, content: &str) -> Result<(), String> {
    let dir = automation_dir(profile, id)?;
    if !dir.exists() {
        return Err(format!("automation not found: {id}"));
    }
    let path = dir.join(MEMORY_FILE);
    let trimmed = content.trim();
    if trimmed.is_empty() {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("remove MEMORY.md: {e}"))?;
        }
        return Ok(());
    }
    if trimmed.len() > MEMORY_CAP_BYTES {
        return Err(format!(
            "memory exceeds {MEMORY_CAP_BYTES} byte limit ({} bytes)",
            trimmed.len()
        ));
    }
    write_atomic(&path, format!("{trimmed}\n").as_bytes())
}

/// Builds the full user prompt sent to the agent for an automation run.
pub fn build_run_prompt(profile: &Path, config: &AutomationConfig) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !config.skills.is_empty() {
        let skill_refs: Vec<String> = config
            .skills
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| format!("/skill:{s}"))
            .collect();
        if !skill_refs.is_empty() {
            parts.push(skill_refs.join(" "));
        }
    }
    parts.push(config.prompt.trim().to_string());

    if config.execution.memory
        && let Ok(mem_path) = automation_memory_path(profile, &config.id)
    {
        let mut mem_block = String::new();
        mem_block.push_str("\n\n---\n");
        mem_block.push_str(&format!(
            "Automation Memory (`{}`): keep this file concise and up to date with state from this run (e.g., last commit/issue reviewed) so future runs avoid duplicate work.\n",
            mem_path.display()
        ));
        if let Some(existing) = read_memory(profile, &config.id) {
            mem_block.push_str("\nCurrent saved memory:\n```markdown\n");
            mem_block.push_str(&existing);
            mem_block.push_str("\n```\n");
        }
        parts.push(mem_block);
    }

    parts.join("\n\n")
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "missing parent directory".to_string())?;
    let tmp = parent.join(format!(".tmp-{}", uuid::Uuid::new_v4()));
    let mut file = fs::File::create(&tmp).map_err(|e| format!("create temp file: {e}"))?;
    file.write_all(bytes)
        .map_err(|e| format!("write temp file: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("sync temp file: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename temp file: {e}")
    })
}

// ---------------------------------------------------------------------------
// Schedule & 5-field Cron Evaluator (local timezone)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct CronSpec {
    minute: [bool; 60],
    hour: [bool; 24],
    dom: [bool; 32],   // 1..=31
    month: [bool; 13], // 1..=12
    dow: [bool; 7],    // 0 = Sun .. 6 = Sat
    dom_wildcard: bool,
    dow_wildcard: bool,
}

impl CronSpec {
    fn parse(expr: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err("cron expression must have 5 fields: min hour dom mon dow".to_string());
        }
        let mut minute = [false; 60];
        let mut hour = [false; 24];
        let mut dom = [false; 32];
        let mut month = [false; 13];
        let mut dow = [false; 7];

        parse_field(fields[0], 0, 59, &mut minute)?;
        parse_field(fields[1], 0, 23, &mut hour)?;
        let dom_wildcard = fields[2] == "*";
        parse_field(fields[2], 1, 31, &mut dom)?;
        parse_field(fields[3], 1, 12, &mut month)?;
        let dow_wildcard = fields[4] == "*";
        parse_dow_field(fields[4], &mut dow)?;

        Ok(Self {
            minute,
            hour,
            dom,
            month,
            dow,
            dom_wildcard,
            dow_wildcard,
        })
    }

    fn matches(&self, dt: &chrono::DateTime<Local>) -> bool {
        let min = dt.minute() as usize;
        let hr = dt.hour() as usize;
        let d = dt.day() as usize;
        let mo = dt.month() as usize;
        let wd = dt.weekday().num_days_from_sunday() as usize;

        if !self.minute[min] || !self.hour[hr] || !self.month[mo] {
            return false;
        }
        let dom_ok = self.dom[d];
        let dow_ok = self.dow[wd];
        if self.dom_wildcard && self.dow_wildcard {
            true
        } else if self.dom_wildcard {
            dow_ok
        } else if self.dow_wildcard {
            dom_ok
        } else {
            dom_ok || dow_ok
        }
    }
}

fn parse_field(field: &str, min: usize, max: usize, out: &mut [bool]) -> Result<(), String> {
    for part in field.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(format!("empty cron token in {field:?}"));
        }
        let (range_str, step) = match part.split_once('/') {
            Some((r, s)) => {
                let step: usize = s
                    .parse()
                    .map_err(|_| format!("invalid cron step {s:?}"))?;
                if step == 0 {
                    return Err("cron step cannot be 0".to_string());
                }
                (r, step)
            }
            None => (part, 1),
        };
        let (start, end) = if range_str == "*" {
            (min, max)
        } else if let Some((a, b)) = range_str.split_once('-') {
            let a: usize = a
                .parse()
                .map_err(|_| format!("invalid cron value {a:?}"))?;
            let b: usize = b
                .parse()
                .map_err(|_| format!("invalid cron value {b:?}"))?;
            if a < min || b > max || a > b {
                return Err(format!("cron range {a}-{b} out of bounds ({min}..={max})"));
            }
            (a, b)
        } else {
            let v: usize = range_str
                .parse()
                .map_err(|_| format!("invalid cron value {range_str:?}"))?;
            if v < min || v > max {
                return Err(format!("cron value {v} out of bounds ({min}..={max})"));
            }
            if part.contains('/') {
                (v, max)
            } else {
                (v, v)
            }
        };
        let mut cur = start;
        while cur <= end {
            out[cur] = true;
            cur += step;
        }
    }
    Ok(())
}

fn parse_dow_field(field: &str, out: &mut [bool; 7]) -> Result<(), String> {
    let mut tmp = [false; 8];
    parse_field(field, 0, 7, &mut tmp)?;
    for i in 0..7 {
        out[i] = tmp[i];
    }
    if tmp[7] {
        out[0] = true; // 7 is also Sunday
    }
    Ok(())
}

/// Converts a preset or raw cron schedule into a compiled `CronSpec`.
fn schedule_to_cron(schedule: &AutomationSchedule) -> Result<Option<CronSpec>, String> {
    match schedule.kind {
        AutomationScheduleKind::Manual => Ok(None),
        AutomationScheduleKind::Hourly => Ok(Some(CronSpec::parse("0 * * * *")?)),
        AutomationScheduleKind::Daily => {
            let (h, m) = schedule
                .parse_time()
                .ok_or_else(|| format!("invalid time {:?}, expected HH:MM", schedule.time))?;
            Ok(Some(CronSpec::parse(&format!("{m} {h} * * *"))?))
        }
        AutomationScheduleKind::Weekdays => {
            let (h, m) = schedule
                .parse_time()
                .ok_or_else(|| format!("invalid time {:?}, expected HH:MM", schedule.time))?;
            Ok(Some(CronSpec::parse(&format!("{m} {h} * * 1-5"))?))
        }
        AutomationScheduleKind::Weekly => {
            let (h, m) = schedule
                .parse_time()
                .ok_or_else(|| format!("invalid time {:?}, expected HH:MM", schedule.time))?;
            // AutomationSchedule.weekday: 0=Mon..6=Sun -> cron dow: 1=Mon..6=Sat, 0=Sun
            let cron_dow = (schedule.weekday % 7 + 1) % 7;
            Ok(Some(CronSpec::parse(&format!("{m} {h} * * {cron_dow}"))?))
        }
        AutomationScheduleKind::Cron => Ok(Some(CronSpec::parse(schedule.cron.trim())?)),
    }
}

pub fn validate_schedule(schedule: &AutomationSchedule) -> Result<(), String> {
    let _ = schedule_to_cron(schedule)?;
    Ok(())
}

/// Computes the next scheduled fire time (epoch ms) strictly after `after_ms`.
pub fn next_run_after(schedule: &AutomationSchedule, after_ms: i64) -> Option<i64> {
    let spec = schedule_to_cron(schedule).ok()??;
    let base = Local.timestamp_millis_opt(after_ms).single()?;
    // Start searching at the next whole minute strictly after `after_ms`.
    let mut cur = base
        .with_second(0)?
        .with_nanosecond(0)?
        + Duration::minutes(1);

    // Search up to 366 days ahead, jumping days/hours when they don't match.
    let limit = cur + Duration::days(366);
    while cur <= limit {
        let mo = cur.month() as usize;
        if !spec.month[mo] {
            cur = (cur + Duration::days(1))
                .with_hour(0)?
                .with_minute(0)?;
            continue;
        }
        let d = cur.day() as usize;
        let wd = cur.weekday().num_days_from_sunday() as usize;
        let day_ok = if spec.dom_wildcard && spec.dow_wildcard {
            true
        } else if spec.dom_wildcard {
            spec.dow[wd]
        } else if spec.dow_wildcard {
            spec.dom[d]
        } else {
            spec.dom[d] || spec.dow[wd]
        };
        if !day_ok {
            cur = (cur + Duration::days(1))
                .with_hour(0)?
                .with_minute(0)?;
            continue;
        }
        let hr = cur.hour() as usize;
        if !spec.hour[hr] {
            cur = (cur + Duration::hours(1)).with_minute(0)?;
            continue;
        }
        if spec.matches(&cur) {
            return Some(cur.timestamp_millis());
        }
        cur += Duration::minutes(1);
    }
    None
}

/// Computes the next `n` fire times (epoch ms) strictly after `after_ms`.
pub fn next_n_runs(schedule: &AutomationSchedule, after_ms: i64, n: usize) -> Vec<i64> {
    let mut out = Vec::with_capacity(n);
    let mut cursor = after_ms;
    for _ in 0..n {
        let Some(next) = next_run_after(schedule, cursor) else {
            break;
        };
        out.push(next);
        cursor = next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use keel_proto::automations::{AutomationExecution, MissedPolicy};

    #[test]
    fn toml_store_roundtrip_and_delete() {
        let tmp = std::env::temp_dir().join(format!("keel-auto-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();

        let cfg = AutomationConfig {
            schema: 1,
            id: "morning-digest".into(),
            name: "Morning Digest".into(),
            enabled: true,
            space_id: String::new(),
            cwd: "/tmp".into(),
            prompt: "Summarize recent changes.".into(),
            skills: vec!["code-review".into()],
            harness: String::new(),
            teammate_id: Some("scout".into()),
            model: String::new(),
            reasoning: String::new(),
            schedule: AutomationSchedule {
                kind: AutomationScheduleKind::Weekdays,
                time: "09:00".into(),
                weekday: 0,
                cron: String::new(),
                missed_policy: MissedPolicy::RunOnce,
            },
            execution: AutomationExecution::default(),
            created_at: 1000,
            updated_at: 1000,
        };

        save_automation(&tmp, &cfg).unwrap();
        let listed = list_automations(&tmp);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0], cfg);

        let loaded = read_automation(&tmp, "morning-digest").unwrap();
        assert_eq!(loaded.name, "Morning Digest");

        assert_eq!(read_memory(&tmp, "morning-digest"), None);
        write_memory(&tmp, "morning-digest", "- Last reviewed SHA: abc123").unwrap();
        assert_eq!(
            read_memory(&tmp, "morning-digest").as_deref(),
            Some("- Last reviewed SHA: abc123")
        );
        write_memory(&tmp, "morning-digest", "   ").unwrap();
        assert_eq!(read_memory(&tmp, "morning-digest"), None);

        delete_automation(&tmp, "morning-digest").unwrap();
        assert!(list_automations(&tmp).is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cron_and_presets_compute_next_runs() {
        let now = Local::now().timestamp_millis();

        let manual = AutomationSchedule::default();
        assert_eq!(next_run_after(&manual, now), None);

        let hourly = AutomationSchedule {
            kind: AutomationScheduleKind::Hourly,
            ..Default::default()
        };
        let runs = next_n_runs(&hourly, now, 3);
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[1] - runs[0], 3_600_000);
        assert_eq!(runs[2] - runs[1], 3_600_000);

        let custom = AutomationSchedule {
            kind: AutomationScheduleKind::Cron,
            cron: "*/15 * * * *".into(),
            ..Default::default()
        };
        let cron_runs = next_n_runs(&custom, now, 2);
        assert_eq!(cron_runs.len(), 2);
        assert_eq!(cron_runs[1] - cron_runs[0], 15 * 60 * 1000);

        let bad = AutomationSchedule {
            kind: AutomationScheduleKind::Cron,
            cron: "99 * * * *".into(),
            ..Default::default()
        };
        assert!(validate_schedule(&bad).is_err());
    }
}
