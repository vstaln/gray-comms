use serde_json::{json, Value};

const NOTES: usize = 5;

pub fn declared() -> Value {
    json!({
        "id": "messages",
        "title": "Messages",
        "description": "What your chats are doing and what they told each other",
        "icon": "inbox",
        "argv": ["page"],
    })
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
    json!({
        "version": 1,
        "about": "Your chats and the notes they send each other",
        "sections": [
            {
                "title": "Your chats right now",
                "empty": "No chat is open.",
                "rows": live(config),
            },
            {"title": "What they told each other", "rows": passed(config)},
        ],
    })
}

pub fn run(config: &Value, args: &[String]) -> Result<(), String> {
    if !args.is_empty() {
        return Err("use: page".into());
    }
    println!("{}", page(config));
    Ok(())
}
