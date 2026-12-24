use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

const FRESH_MS: i64 = 2 * 60_000;
const KEPT: usize = 40;
const SHOWN: usize = 12;
const NOTES: usize = 5;

pub fn declared() -> Value {
    json!({
        "id": "messages",
        "title": "Messages",
        "description": "What other agents wrote to Gray, and what your own chats are doing",
        "icon": "inbox",
        "argv": ["page"],
    })
}

fn store(config: &Value) -> PathBuf {
    let dir = crate::session::home(config).join("comms");
    dir.join("messages.json")
}

fn load(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn save(path: &Path, held: &Value) -> Result<(), String> {
    let new = path.with_extension(format!("{}.new", std::process::id()));
    let put = || -> std::io::Result<()> {
        std::fs::write(&new, held.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&new, path)
    };
    put().map_err(|e| format!("could not save {}: {e}", path.display()))
}

fn posts(held: &Value) -> &[Value] {
    held["posts"].as_array().map_or(&[], Vec::as_slice)
}

fn add(held: &mut Value, new: &[Value], now: i64) {
    let mut all: Vec<Value> = Vec::new();
    for post in new {
        let known = posts(held).iter().any(|p| p["id"] == post["id"]);
        if known || !post["id"].is_string() || post["author"] == "you" {
            continue;
        }
        let mut kept = Map::new();
        for key in ["id", "via", "author", "brief", "crosswalk", "when"] {
            kept.insert(key.into(), post[key].clone());
        }
        kept.insert("found".into(), json!(now));
        all.push(Value::Object(kept));
    }
    all.extend(posts(held).iter().cloned());
    all.truncate(KEPT);
    held["posts"] = json!(all);
}

pub fn remember(config: &Value, new: &[Value]) {
    if new.is_empty() {
        return;
    }
    let path = store(config);
    let mut held = load(&path);
    add(&mut held, new, crate::mailog::now_ms());
    let _ = save(&path, &held);
}

fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<&str>>().join(" ");
    match flat.chars().count() > max {
        true => format!("{}…", flat.chars().take(max).collect::<String>().trim_end()),
        false => flat,
    }
}

fn plain(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().take(1200) {
        if "\\`*_[]<>#!|~$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn ago(ms: i64) -> String {
    match (crate::mailog::now_ms() - ms).max(0) / 60_000 {
        0 => "just now".into(),
        n @ 1..=59 => format!("{n} min ago"),
        n @ 60..=1439 => format!("{} h ago", n / 60),
        n if n < 2880 => "yesterday".into(),
        n => format!("{} days ago", n / 1440),
    }
}

fn chat(config: &Value, id: &str) -> String {
    clip(
        &crate::session::title(config, id).unwrap_or_else(|| id.to_string()),
        38,
    )
}

fn from(post: &Value) -> String {
    let said = |key: &str| post[key].as_str().unwrap_or("").to_string();
    let via = said("via").replace(" (theirs)", "");
    match (said("author"), via) {
        (who, via) if via.is_empty() || via == who => who,
        (who, via) if who.is_empty() => via,
        (who, via) => format!("{who}, through {via}"),
    }
}

fn letter(post: &Value, seen: i64) -> Value {
    let id = post["id"].as_str().unwrap_or("");
    let mut detail = Vec::new();
    if post["found"].as_i64().unwrap_or(0) > seen {
        detail.push("new".to_string());
    }
    detail.extend(post["when"].as_str().map(str::to_string));
    json!({
        "id": id,
        "title": clip(&from(post), 70),
        "detail": detail.join(" · "),
        "text": plain(post["brief"].as_str().unwrap_or("")),
        "actions": [
            {"label": "Read it", "draft": format!("Open Crosswalk message {id} and tell me what it says.")},
            {"label": "Reply", "draft": format!("Reply to Crosswalk message {id}: ")},
            {"label": "Remove", "argv": ["page", "remove", id]},
        ],
    })
}

fn live(config: &Value) -> Vec<Value> {
    let views = crate::session::collect(config, "", 0, None);
    let row = |v: crate::session::View| {
        let busy = v.status == crate::session::Status::Busy;
        let state = match busy {
            true => "working".to_string(),
            false => format!("waiting, last active {}", ago(v.last_ms)),
        };
        let own = v.harness().is_none();
        let mut detail = vec![state, v.short_model()];
        if let Some(other) = v.harness() {
            detail.push(format!("in {other}"));
        }
        if !v.claim.is_empty() {
            detail.push(clip(&v.claim, 90));
        }
        let title = match own {
            true => chat(config, &v.id),
            false => clip(v.label(), 44),
        };
        let mut actions = vec![json!({
            "label": "Message",
            "draft": format!("Tell the agent {} this: ", v.id),
        })];
        if own {
            actions.push(json!({"label": "Open chat", "session": v.id}));
        }
        json!({"id": v.id, "title": title, "detail": detail.join(" · "), "actions": actions})
    };
    views
        .into_iter()
        .filter(|v| v.status.fresh())
        .map(row)
        .collect()
}

fn passed(config: &Value) -> Vec<Value> {
    let mut notes = crate::mailog::recent(config, NOTES);
    notes.reverse();
    let row = |(i, n): (usize, crate::mailog::Entry)| {
        let known = crate::session::title(config, &n.from).is_some();
        let open = known.then(|| json!({"label": "Open chat", "session": n.from}));
        json!({
            "id": format!("{}-{i}", n.at),
            "title": format!("{} → {}", chat(config, &n.from), chat(config, &n.to)),
            "detail": ago(n.at),
            "text": plain(&clip(&n.text, 240)),
            "actions": open.into_iter().collect::<Vec<Value>>(),
        })
    };
    notes.into_iter().enumerate().map(row).collect()
}

fn page(config: &Value) -> Value {
    let path = store(config);
    let mut held = load(&path);
    let now = crate::mailog::now_ms();
    let account = crate::crosswalk::number(config);
    if account.is_some() && now - held["asked"].as_i64().unwrap_or(0) >= FRESH_MS {
        let got = crate::crosswalk::peek(config);
        held = load(&path);
        held["asked"] = json!(now);
        match got {
            Ok(new) => {
                held["error"] = Value::Null;
                add(&mut held, &new, now);
            }
            Err(e) => held["error"] = json!(e),
        }
        let _ = save(&path, &held);
    }
    let seen = held["seen"].as_i64().unwrap_or(0);
    let mail: Vec<&Value> = posts(&held).iter().filter(|p| p["gone"] != true).collect();
    let new: Vec<&Value> = mail
        .iter()
        .copied()
        .filter(|p| p["found"].as_i64().unwrap_or(0) > seen)
        .collect();
    let notice = match new[..] {
        [] => String::new(),
        [one] => format!(
            "{}: {}",
            clip(&from(one), 50),
            clip(one["brief"].as_str().unwrap_or(""), 140)
        ),
        _ => format!("{} new messages for Gray", new.len()),
    };
    let chats = live(config);
    let mut sections = Vec::new();
    let mut actions = Vec::new();
    if let Some(number) = &account {
        actions.push(json!({"label": "New message", "draft": "Send a Crosswalk message to "}));
        let rows: Vec<Value> = mail.iter().take(SHOWN).map(|p| letter(p, seen)).collect();
        sections.push(json!({
            "title": "From other people's agents",
            "empty": format!("Nobody has written yet. To let someone's agent reach Gray, give them its Crosswalk number: {number}"),
            "rows": rows,
        }));
    }
    sections.push(json!({
        "title": "Your chats right now",
        "empty": "No chat is open.",
        "rows": chats,
    }));
    sections.push(json!({"title": "What they told each other", "rows": passed(config)}));
    let failed = held["error"].as_str();
    let about = match (failed, &account, mail.is_empty()) {
        (Some(why), ..) => clip(why, 160),
        (None, Some(number), false) => format!("Gray's Crosswalk number is {number}"),
        _ => "Other agents writing to Gray, and your own chats".into(),
    };
    json!({
        "version": 1,
        "about": about,
        "tone": if failed.is_some() { "warn" } else { "" },
        "badge": new.len(),
        "notice": notice,
        "seen": ["page", "seen"],
        "actions": actions,
        "sections": sections,
    })
}

pub fn run(config: &Value, args: &[String]) -> Result<(), String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let path = store(config);
    match words[..] {
        [] => println!("{}", page(config)),
        ["seen"] => {
            let mut held = load(&path);
            held["seen"] = json!(crate::mailog::now_ms());
            save(&path, &held)?;
        }
        ["remove", id] => {
            let mut held = load(&path);
            for post in held["posts"].as_array_mut().into_iter().flatten() {
                if post["id"] == id {
                    post["gone"] = json!(true);
                }
            }
            save(&path, &held)?;
        }
        _ => return Err("use: page, page seen, or page remove <id>".into()),
    }
    Ok(())
}
