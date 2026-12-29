use serde_json::Value;
use std::path::PathBuf;

use crate::session::{short_for, tilde, View};

pub const MAX_CHARS: usize = 1400;
pub const MAX_SESSIONS: usize = 6;

fn entry_head(v: &View) -> String {
    let status = if v.done() {
        "finished"
    } else {
        v.status.label()
    };
    match v.harness() {
        Some(h) => format!(
            "• {} {} · {} · {} · {}",
            v.handle(),
            status,
            h,
            v.short_model(),
            tilde(&v.cwd)
        ),
        None => format!(
            "• {} {} · {} · {}",
            v.handle(),
            status,
            v.short_model(),
            tilde(&v.cwd)
        ),
    }
}

fn entry_recap(v: &View) -> Option<String> {
    let r = v.recap();
    if r.is_empty() {
        None
    } else {
        Some(format!("  {r}"))
    }
}

fn footer(me: &str, overflow: usize) -> String {
    let mut out = String::new();
    if overflow > 0 {
        out.push_str(&format!(
            "…and {overflow} more live session(s); gray-comms crew lists them all.\n"
        ));
    }
    out.push_str(&format!(
        "Message one: `kit comms_send --to <name> --text ...` (the name shown, a short id, a pid or a cwd substring all resolve; add `--mode kickstart` to direct), but only when it must act or answer: every message costs it a turn, so send no thanks or status updates. A finished one cannot be messaged. Claim what you are editing: `kit comms_status --text ...`. You are {me}."
    ));
    out
}

pub fn block(config: &Value, me_id: &str, tail: usize, dir: Option<&str>) -> Option<String> {
    let views = crate::session::collect(config, me_id, tail, dir);
    let current = views.iter().find(|v| v.me);
    let nearby = |v: &View| {
        current.is_some_and(|own| {
            !own.cwd.is_empty() && !v.cwd.is_empty() && {
                let here = std::path::Path::new(&own.cwd);
                here.starts_with(&v.cwd) || std::path::Path::new(&v.cwd).starts_with(here)
            }
        })
    };
    let mut others: Vec<&View> = views
        .iter()
        .filter(|v| !v.me && (!v.done() || !v.claim.is_empty()) && nearby(v))
        .collect();
    if others.is_empty() {
        return None;
    }
    others.sort_by_key(|v| (v.claim.is_empty(), &v.id));
    let me = current
        .map(|v| v.handle())
        .unwrap_or_else(|| short_for(config, me_id));
    let header = format!(
        "comms: {} other session(s) live in this project. Check them before overlapping work; `gray-comms crew` for the full view.",
        others.len()
    );
    let mut lines: Vec<String> = vec![header];
    let mut shown = 0usize;
    for (i, v) in others.iter().take(MAX_SESSIONS).enumerate() {
        let rest = others.len().min(MAX_SESSIONS).saturating_sub(i + 1);
        let reserve: usize = rest * 74;
        let mut candidate: Vec<String> = vec![entry_head(v)];
        if !v.claim.is_empty() {
            candidate.push(format!("  claim: {}", v.claim));
        }
        if let Some(r) = entry_recap(v) {
            candidate.push(r);
        }
        let mut accepted = false;
        for line in candidate {
            let used = render(&lines, &me, others.len().saturating_sub(shown)).len();
            if used + line.len() + 1 + reserve > MAX_CHARS {
                break;
            }
            lines.push(line);
            accepted = true;
        }
        if accepted {
            shown += 1;
        } else {
            break;
        }
    }
    let mut text = render(&lines[1..], &me, others.len().saturating_sub(shown));
    loop {
        let total = lines[0].len() + 1 + text.len();
        if total <= MAX_CHARS || lines.len() <= 2 {
            break;
        }
        lines.pop();
        text = render(&lines[1..], &me, others.len().saturating_sub(shown));
    }
    Some(format!("{}\n{text}", lines[0]))
}

fn render(lines: &[String], me: &str, overflow: usize) -> String {
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&footer(me, overflow));
    out
}

pub fn state_dir(config: &Value) -> PathBuf {
    crate::session::home(config).join("comms/seen")
}

fn hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn gist(text: &str) -> String {
    text.lines()
        .filter_map(|line| {
            if let Some(head) = line.strip_prefix("• ") {
                return head.split(' ').next();
            }
            let claim = line.strip_prefix("  claim: ")?;
            let age = |s: &str| {
                s.strip_suffix("m)")
                    .is_some_and(|n| n.parse::<u64>().is_ok())
            };
            Some(match claim.rsplit_once(" (") {
                Some((said, rest)) if age(rest) => said,
                _ => claim,
            })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn changed(config: &Value, session_id: &str, text: &str) -> bool {
    let dir = state_dir(config);
    let path = dir.join(format!("{session_id}.json"));
    let digest = format!("{:016x}", hash(&gist(text)));
    let prev = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("hash").and_then(Value::as_str).map(str::to_string));
    if prev.as_deref() == Some(digest.as_str()) {
        return false;
    }
    if std::fs::create_dir_all(&dir).is_err() {
        return true;
    }
    let record = serde_json::json!({
        "session": session_id,
        "hash": digest,
        "chars": text.chars().count(),
        "at": chrono::Local::now().to_rfc3339(),
    });
    crate::config::atomic_json(&path, &record).is_ok() || true
}
