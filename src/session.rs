use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const TAIL_MIN: u64 = 128 * 1024;
const TAIL_MAX: u64 = 8 * 1024 * 1024;
const RECAP_CHARS: usize = 90;
const LINE_CHARS: usize = 88;
const MIN_SHORT: usize = 5;
pub const STALE_SECS: u64 = 30 * 60;
const DONE_SECS: u64 = 4 * 60;
const NAME_MAX: usize = 48;
const FROM: &str = "\u{21b3} from ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Busy,
    Idle,
    Stale,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Busy => "busy",
            Status::Idle | Status::Stale => "idle",
        }
    }

    pub fn fresh(self) -> bool {
        match self {
            Status::Busy | Status::Idle => true,
            Status::Stale => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Tool,
    Result,
    Said,
    Asked,
}

impl Glyph {
    pub fn ch(self) -> char {
        match self {
            Glyph::Tool => '⚙',
            Glyph::Result => '⟲',
            Glyph::Said => '‹',
            Glyph::Asked => '›',
        }
    }
}

#[derive(Debug, Clone)]
pub struct Line {
    pub clock: String,
    pub glyph: Glyph,
    pub text: String,
    pub tool: String,
}

#[derive(Debug, Clone)]
pub struct View {
    pub id: String,
    pub short: String,
    pub pid: Option<u32>,
    pub cwd: String,
    pub model: String,
    pub origin: String,
    pub status: Status,
    pub ended: bool,
    pub idle_secs: u64,
    pub want: String,
    pub did: String,
    pub tail: Vec<Line>,
    pub claim: String,
    pub me: bool,
    pub last_ms: i64,
    pub run: String,
    pub ctx_used: u64,
    pub started_ms: i64,
}

impl View {
    pub fn short_model(&self) -> String {
        let m = self
            .model
            .rsplit('/')
            .next()
            .unwrap_or(&self.model)
            .to_string();
        if m.is_empty() {
            "?".to_string()
        } else {
            m
        }
    }

    pub fn recap(&self) -> String {
        match (self.want.is_empty(), self.did.is_empty()) {
            (false, false) => format!("{} ⇒ {}", self.want, self.did),
            (false, true) => self.want.clone(),
            (true, false) => self.did.clone(),
            (true, true) => String::new(),
        }
    }

    pub fn harness(&self) -> Option<&str> {
        match self.origin.as_str() {
            "claude" | "codex" | "opencode" => Some(self.origin.as_str()),
            _ => None,
        }
    }

    pub fn cwd_short(&self) -> String {
        tilde(&self.cwd)
    }

    pub fn handle(&self) -> String {
        if self.run.is_empty() {
            self.short.clone()
        } else {
            self.run.clone()
        }
    }

    pub fn label(&self) -> &str {
        if self.run.is_empty() || self.run == self.id {
            &self.short
        } else {
            &self.run
        }
    }
}

enum Block {
    Text(String),
    Tool { name: String, input: String },
    Result(String),
}

struct Entry {
    at: i64,
    role: String,
    injected: bool,
    blocks: Vec<Block>,
}

pub fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn home(config: &Value) -> PathBuf {
    if let Some(p) = config
        .get("gray_home")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("GRAY_USER_HOME").or_else(|| std::env::var_os("GRAY_HOME")) {
        return PathBuf::from(p);
    }
    user_home().join(".gray")
}

pub fn root(config: &Value) -> PathBuf {
    home(config).join("sessions")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

pub fn inbox_dir(config: &Value, id: &str) -> PathBuf {
    home(config).join("cron").join("inbox").join(id)
}

pub fn pending_mail(config: &Value, id: &str) -> usize {
    let Ok(rd) = std::fs::read_dir(inbox_dir(config, id)) else {
        return 0;
    };
    let fresh_ms = 24 * 60 * 60 * 1000;
    rd.flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") || name.starts_with('.') {
                return false;
            }
            e.metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .map(|age| (age.as_millis() as i64) < fresh_ms)
                .unwrap_or(true)
        })
        .count()
}

pub fn pending_inboxes(config: &Value) -> Vec<(String, usize)> {
    let root = home(config).join("cron").join("inbox");
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out: Vec<(String, usize)> = rd
        .flatten()
        .filter_map(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            if !e.path().is_dir() {
                return None;
            }
            let n = pending_mail(config, &id);
            (n > 0).then_some((id, n))
        })
        .collect();
    out.sort();
    out
}

pub fn tilde(path: &str) -> String {
    let home = user_home();
    let home = home.to_string_lossy();
    if path == home {
        return "~".to_string();
    }
    match path.strip_prefix(&format!("{home}/")) {
        Some(rest) => format!("~/{rest}"),
        None => path.to_string(),
    }
}

fn clip(s: &str, n: usize) -> String {
    let flat: String = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .trim_start_matches(['#', '-', '*', '>', ' '])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if flat.chars().count() <= n {
        return flat;
    }
    let mut out: String = flat.chars().take(n).collect();
    out.push('…');
    out
}

fn clock(at: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_millis_opt(at).single() {
        Some(t) => t.format("%H:%M").to_string(),
        None => "--:--".to_string(),
    }
}

fn lock_held(path: &Path) -> bool {
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
    else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => false,
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(std::fs::TryLockError::Error(_)) => false,
    }
}

fn holder_pid(path: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    v.get("pid").and_then(Value::as_u64).map(|p| p as u32)
}

fn header(path: &Path) -> Option<(String, String, String, i64)> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; 8192];
    let n = f.read(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    let line = text.lines().next()?;
    let v: Value = serde_json::from_str(line).ok()?;
    Some((
        v.get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        v.get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        v.get("origin")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        v.get("timestamp")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
    ))
}

fn tool_input(name: &str, v: &Value) -> String {
    if v.is_null() || v.as_object().is_some_and(|o| o.is_empty()) {
        return String::new();
    }
    for key in [
        "command",
        "cmd",
        "file_path",
        "path",
        "pattern",
        "query",
        "url",
        "prompt",
        "text",
    ] {
        if let Some(s) = v.get(key).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return clip(s, LINE_CHARS);
            }
        }
    }
    clip(&v.to_string(), LINE_CHARS)
        .trim_start_matches(name)
        .to_string()
}

fn result_text(v: &Value) -> String {
    if let Some(s) = v.get("text").and_then(Value::as_str) {
        return clip(s, LINE_CHARS);
    }
    if let Some(a) = v.get("content").and_then(Value::as_array) {
        for b in a {
            if let Some(s) = b.get("text").and_then(Value::as_str) {
                if !s.trim().is_empty() {
                    return clip(s, LINE_CHARS);
                }
            }
        }
    }
    if let Some(s) = v.as_str() {
        return clip(s, LINE_CHARS);
    }
    clip(&v.to_string(), LINE_CHARS)
}

fn parse_entry(v: &Value) -> Option<Entry> {
    let m = v.get("message")?;
    let role = m.get("role").and_then(Value::as_str)?.to_string();
    let injected = m.get("injected").and_then(Value::as_bool).unwrap_or(false);
    let at = v
        .get("timestamp")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    let mut blocks = Vec::new();
    for b in m
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match b.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(t) = b.get("text").and_then(Value::as_str) {
                    if !t.trim().is_empty() {
                        blocks.push(Block::Text(t.to_string()));
                    }
                }
            }
            "tool_use" => blocks.push(Block::Tool {
                name: b
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
                input: tool_input(
                    b.get("name").and_then(Value::as_str).unwrap_or("?"),
                    b.get("input").unwrap_or(&Value::Null),
                ),
            }),
            "tool_result" => blocks.push(Block::Result(result_text(
                b.get("content").unwrap_or(&Value::Null),
            ))),
            _ => {}
        }
    }
    Some(Entry {
        at,
        role,
        injected,
        blocks,
    })
}

fn read_window(path: &Path, len: u64, window: u64) -> Vec<Entry> {
    let start = len.saturating_sub(window);
    let Ok(mut f) = std::fs::File::open(path) else {
        return Vec::new();
    };
    if f.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if f.take(len - start).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    buf.split(|b| *b == b'\n')
        .skip(usize::from(start > 0))
        .filter_map(|l| serde_json::from_slice::<Value>(l).ok())
        .filter_map(|v| parse_entry(&v))
        .collect()
}

fn entries(path: &Path) -> Vec<Entry> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Vec::new();
    };
    let len = meta.len();
    let mut window = TAIL_MIN;
    loop {
        let got = read_window(path, len, window);
        if got.len() >= 4 || window >= len || window >= TAIL_MAX {
            return got;
        }
        window *= 2;
    }
}

pub fn last_ctx(config: &Value, id: &str) -> u64 {
    let path = root(config).join(format!("{id}.jsonl"));
    let Ok(mut f) = std::fs::File::open(path) else {
        return 0;
    };
    let Ok(len) = f.metadata().map(|m| m.len()) else {
        return 0;
    };
    let mut chunk: u64 = 64 * 1024;
    loop {
        let start = len.saturating_sub(chunk);
        let mut buf = String::new();
        if f.seek(SeekFrom::Start(start)).is_err() {
            return 0;
        }
        if (&mut f).take(len - start).read_to_string(&mut buf).is_err() {
            return 0;
        }
        let lines: Vec<&str> = buf.lines().collect();
        let from = usize::from(start > 0);
        for l in lines.iter().skip(from).rev() {
            if !l.contains("\"usage\"") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(l) else {
                continue;
            };
            let n = |k: &str| {
                v.get("usage")
                    .and_then(|u| u.get(k))
                    .and_then(Value::as_u64)
                    .unwrap_or_default()
            };
            let total = n("input_tokens") + n("output_tokens");
            if total > 0 {
                return total;
            }
        }
        if start == 0 || chunk >= 8 * 1024 * 1024 {
            return 0;
        }
        chunk *= 4;
    }
}

fn shorts(ids: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for id in ids {
        let chars: Vec<char> = id.chars().collect();
        let mut chosen = id.clone();
        for n in MIN_SHORT..=chars.len() {
            let prefix: String = chars[..n].iter().collect();
            let hits = ids.iter().filter(|o| o.starts_with(&prefix)).count();
            if hits == 1 {
                chosen = prefix;
                break;
            }
        }
        out.insert(id.clone(), chosen);
    }
    out
}

fn idle_secs(last_ms: i64) -> u64 {
    if last_ms > 0 {
        ((now_ms() - last_ms).max(0) / 1000) as u64
    } else {
        0
    }
}

fn status(busy: bool, last_ms: i64) -> Status {
    match (busy, idle_secs(last_ms) > STALE_SECS) {
        (_, true) => Status::Stale,
        (true, false) => Status::Busy,
        (false, false) => Status::Idle,
    }
}

fn next_busy(e: &Entry, busy: bool) -> bool {
    match e.role.as_str() {
        "user" => true,
        "assistant" => e.blocks.iter().any(|b| matches!(b, Block::Tool { .. })),
        _ => busy,
    }
}

fn build(id: String, path: &Path, pid: Option<u32>) -> Option<View> {
    let (cwd, model, origin, started_ms) = header(path)?;
    let list = entries(path);
    let last_ms = list.last().map(|e| e.at).unwrap_or_default();
    let mut want = String::new();
    let mut did = String::new();
    let mut lines: Vec<Line> = Vec::new();
    let mut busy = false;
    for e in list.iter().filter(|e| !e.injected) {
        for b in &e.blocks {
            match b {
                Block::Tool { name, input } => {
                    lines.push(Line {
                        clock: clock(e.at),
                        glyph: Glyph::Tool,
                        text: if input.is_empty() {
                            name.clone()
                        } else {
                            format!("{name}: {input}")
                        },
                        tool: name.clone(),
                    });
                }
                Block::Result(t) => lines.push(Line {
                    clock: clock(e.at),
                    glyph: Glyph::Result,
                    text: t.clone(),
                    tool: String::new(),
                }),
                Block::Text(t) => {
                    if e.role == "user" {
                        let skip = t.starts_with("You are a subagent")
                            || t.starts_with("Subagent finished")
                            || t.starts_with("Directive —");
                        if !skip && !t.trim().is_empty() {
                            want = clip(t, RECAP_CHARS);
                            lines.push(Line {
                                clock: clock(e.at),
                                glyph: Glyph::Asked,
                                text: clip(t, LINE_CHARS),
                                tool: String::new(),
                            });
                        }
                    } else if e.role == "assistant" {
                        did = clip(t, RECAP_CHARS);
                        lines.push(Line {
                            clock: clock(e.at),
                            glyph: Glyph::Said,
                            text: clip(t, LINE_CHARS),
                            tool: String::new(),
                        });
                    }
                }
            }
        }
        busy = next_busy(e, busy);
    }
    let idle_secs = idle_secs(last_ms);
    let status = status(busy, last_ms);
    Some(View {
        short: id.clone(),
        id,
        pid,
        cwd,
        model,
        origin,
        status,
        ended: !busy,
        idle_secs,
        want,
        did,
        tail: lines,
        claim: String::new(),
        me: false,
        last_ms,
        run: String::new(),
        ctx_used: 0,
        started_ms,
    })
}

impl View {
    pub fn done(&self) -> bool {
        if self.ended {
            self.idle_secs > DONE_SECS
        } else {
            !self.status.fresh() && self.claim.is_empty()
        }
    }
}

fn hidden_worker(pid: u32) -> bool {
    std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|raw| {
        raw.split(|b| *b == 0)
            .any(|kv| kv == b"GRAY_HIDDEN_WORKER=1")
    })
}

pub fn live_ids(config: &Value) -> Vec<(String, Option<u32>)> {
    let dir = root(config);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension()? != "open" {
                return None;
            }
            if !lock_held(&path) {
                return None;
            }
            let id = path.file_stem()?.to_str()?.to_string();
            let pid = holder_pid(&path);
            if pid.is_some_and(hidden_worker) {
                return None;
            }
            Some((id, pid))
        })
        .collect()
}

pub fn collect(config: &Value, me: &str, tail: usize, dir: Option<&str>) -> Vec<View> {
    let live = live_ids(config);
    let ids: Vec<String> = live.iter().map(|(id, _)| id.clone()).collect();
    let short = shorts(&ids);
    let dir = dir.map(str::to_lowercase);
    let mut views: Vec<View> = Vec::new();
    for (id, pid) in live {
        let path = root(config).join(format!("{id}.jsonl"));
        let Some(mut v) = build(id.clone(), &path, pid) else {
            continue;
        };
        if let Some(short) = short.get(&id) {
            v.short = short.clone();
        }
        v.me = id == me;
        v.claim = crate::claim::label(config, &id);
        if let Some(d) = &dir {
            let hay = format!("{} {}", v.cwd.to_lowercase(), tilde(&v.cwd).to_lowercase());
            if !hay.contains(d.as_str()) {
                continue;
            }
        }
        v.tail = v.tail.split_off(v.tail.len().saturating_sub(tail));
        views.push(v);
    }
    for mut v in crate::foreign::views(config, tail) {
        if let Some(d) = &dir {
            let hay = format!("{} {}", v.cwd.to_lowercase(), tilde(&v.cwd).to_lowercase());
            if !hay.contains(d.as_str()) {
                continue;
            }
        }
        v.me = v.id == me;
        v.claim = crate::claim::label(config, &v.id);
        views.push(v);
    }
    let union: Vec<String> = views.iter().map(|v| v.id.clone()).collect();
    let all_short = shorts(&union);
    let mut seen: HashMap<String, usize> = HashMap::new();
    for v in &mut views {
        if let Some(s) = all_short.get(&v.id) {
            v.short = s.clone();
        }
        v.tail = v.tail.split_off(v.tail.len().saturating_sub(tail));
        let spawn = v
            .pid
            .and_then(|pid| crate::spawns::name_for_pid(config, pid))
            .unwrap_or_default();
        v.run = if spawn.is_empty() {
            name(config, &v.id).unwrap_or_else(|| v.id.clone())
        } else {
            *seen.entry(spawn.clone()).or_default() += 1;
            spawn
        };
    }
    for v in &mut views {
        if seen.get(&v.run).is_some_and(|n| *n > 1) {
            v.run = format!("{}-{}", v.run, v.short);
        }
    }
    views.sort_by(|a, b| b.last_ms.cmp(&a.last_ms).then(a.id.cmp(&b.id)));
    views
}

fn narrow<'a>(hits: Vec<&'a View>) -> Vec<&'a View> {
    let fresh: Vec<&'a View> = hits.iter().copied().filter(|v| v.status.fresh()).collect();
    if fresh.is_empty() {
        hits
    } else {
        fresh
    }
}

fn handle_list(hits: &[&View]) -> String {
    hits.iter()
        .take(6)
        .map(|v| format!("{} in {}", v.handle(), tilde(&v.cwd)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn settle<'a>(raw: &str, hits: Vec<&'a View>) -> Result<Option<&'a View>, String> {
    if hits.is_empty() {
        return Ok(None);
    }
    let hits = narrow(hits);
    if hits.len() == 1 {
        return Ok(Some(hits[0]));
    }
    Err(format!(
        "ambiguous target \"{raw}\": {} — pick one",
        handle_list(&hits)
    ))
}

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn unique(hits: Vec<&View>) -> Option<&View> {
    let mut it = hits.into_iter();
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

fn run_topic(run: &str) -> Option<String> {
    head_tail(&run.to_lowercase()).map(|(head, _)| head.to_string())
}

fn run_hash(run: &str) -> Option<String> {
    head_tail(&run.to_lowercase()).map(|(_, tail)| tail.to_string())
}

pub fn find<'a>(config: &Value, views: &'a [View], raw: &str) -> Result<&'a View, String> {
    let raw = raw.trim().trim_start_matches('@').trim();
    if raw.is_empty() {
        return Err("empty target".to_string());
    }
    if let Ok(pid) = raw.parse::<u32>() {
        if let Some(v) = views.iter().find(|v| v.pid == Some(pid)) {
            return Ok(v);
        }
    }
    let want = raw.to_lowercase();
    let mut aliases: Vec<String> = vec![want.clone()];
    if let Some((_, tail)) = want.rsplit_once('.') {
        if !tail.is_empty() && tail != want {
            aliases.push(tail.to_string());
        }
    }
    if let Some(found) = settle(
        raw,
        views
            .iter()
            .filter(|v| v.id.to_lowercase() == want)
            .collect(),
    )? {
        return Ok(found);
    }
    if let Some(found) = settle(
        raw,
        views
            .iter()
            .filter(|v| !v.run.is_empty() && aliases.iter().any(|a| v.run.to_lowercase() == *a))
            .collect(),
    )? {
        return Ok(found);
    }
    if let Some(found) = settle(
        raw,
        views
            .iter()
            .filter(|v| aliases.iter().any(|a| v.short.to_lowercase() == *a))
            .collect(),
    )? {
        return Ok(found);
    }
    let named: Vec<&View> = views
        .iter()
        .filter(|v| v.run != v.id && valid_name(&v.run))
        .collect();
    if let Some(found) = unique(
        named
            .iter()
            .copied()
            .filter(|v| {
                aliases
                    .iter()
                    .any(|a| run_hash(&v.run).as_deref() == Some(a.as_str()))
            })
            .collect(),
    ) {
        return Ok(found);
    }
    if let Some(found) = unique(
        named
            .iter()
            .copied()
            .filter(|v| {
                aliases
                    .iter()
                    .any(|a| run_topic(&v.run).as_deref() == Some(a.as_str()))
            })
            .collect(),
    ) {
        return Ok(found);
    }
    let mut nick_hits: Vec<&View> = Vec::new();
    for a in &aliases {
        if let Some(id) = crate::nick::resolve(config, a) {
            nick_hits.extend(views.iter().filter(|v| v.id == id));
        }
    }
    if let Some(found) = settle(raw, nick_hits)? {
        return Ok(found);
    }
    if let Some(found) = settle(
        raw,
        views
            .iter()
            .filter(|v| aliases.iter().any(|a| v.id.to_lowercase().starts_with(a)))
            .collect(),
    )? {
        return Ok(found);
    }
    if let Some(found) = settle(
        raw,
        views
            .iter()
            .filter(|v| {
                !v.run.is_empty() && aliases.iter().any(|a| v.run.to_lowercase().starts_with(a))
            })
            .collect(),
    )? {
        return Ok(found);
    }
    if let Some(found) = settle(
        raw,
        views
            .iter()
            .filter(|v| {
                aliases
                    .iter()
                    .any(|a| v.short.to_lowercase().starts_with(a))
            })
            .collect(),
    )? {
        return Ok(found);
    }
    if let Some(found) = settle(
        raw,
        views
            .iter()
            .filter(|v| {
                format!("{} {}", v.cwd.to_lowercase(), tilde(&v.cwd).to_lowercase()).contains(&want)
            })
            .collect(),
    )? {
        return Ok(found);
    }
    let squashed = squash(raw);
    if !squashed.is_empty() {
        if let Some(found) = settle(
            raw,
            views
                .iter()
                .filter(|v| {
                    squashed == squash(&v.id)
                        || squashed == squash(&v.short)
                        || (!v.run.is_empty() && squashed == squash(&v.run))
                })
                .collect(),
        )? {
            return Ok(found);
        }
        if let Some(found) = settle(
            raw,
            views
                .iter()
                .filter(|v| {
                    squash(&v.id).starts_with(&squashed)
                        || (!v.run.is_empty() && squash(&v.run).starts_with(&squashed))
                })
                .collect(),
        )? {
            return Ok(found);
        }
        if let Some(found) = settle(raw, views.iter().filter(|v| v.id.contains(&want)).collect())? {
            return Ok(found);
        }
    }
    let fresh: Vec<&View> = views.iter().filter(|v| v.status.fresh()).collect();
    let pool: Vec<&View> = if fresh.is_empty() {
        views.iter().collect()
    } else {
        fresh
    };
    Err(format!(
        "no live session matches \"{raw}\" (tried id, short, session name, name hash, run name, mesh nick, pid, cwd); live now: {}",
        pool.iter()
            .take(8)
            .map(|v| v.handle())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

pub fn find_known(config: &Value, raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("no session matches an empty target".to_string());
    }
    let Ok(rd) = std::fs::read_dir(root(config)) else {
        return Err(format!("no session matches \"{raw}\""));
    };
    let want = raw.to_lowercase();
    let mut ids: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.strip_suffix(".jsonl").map(str::to_string)
        })
        .filter(|id| id.to_lowercase().starts_with(&want))
        .collect();
    ids.sort();
    ids.dedup();
    match ids.len() {
        1 => Ok(ids.remove(0)),
        0 => Err(format!("no session matches \"{raw}\"")),
        _ => Err(format!(
            "\"{raw}\" matches {} sessions: {}",
            ids.len(),
            ids.iter()
                .take(4)
                .cloned()
                .collect::<Vec<String>>()
                .join(", ")
        )),
    }
}

pub fn name(config: &Value, id: &str) -> Option<String> {
    let text = std::fs::read_to_string(root(config).join(format!("{id}.name"))).ok()?;
    let line = text.lines().next().unwrap_or("").trim();
    valid_name(line).then(|| line.to_string())
}

pub fn valid_name(raw: &str) -> bool {
    !raw.is_empty()
        && raw.chars().count() <= NAME_MAX
        && raw
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn head_tail(run: &str) -> Option<(&str, &str)> {
    let (head, tail) = run.rsplit_once('-')?;
    (!head.is_empty() && !tail.is_empty()).then_some((head, tail))
}

pub fn title(config: &Value, id: &str) -> Option<String> {
    let text = std::fs::read_to_string(root(config).join(format!("{id}.title"))).ok()?;
    let line = text.lines().next().unwrap_or("").trim();
    (!line.is_empty()).then(|| line.to_string())
}

pub fn short_for(config: &Value, id: &str) -> String {
    let mut ids: Vec<String> = live_ids(config).into_iter().map(|(i, _)| i).collect();
    if !ids.iter().any(|i| i == id) {
        ids.push(id.to_string());
    }
    shorts(&ids)
        .remove(id)
        .unwrap_or_else(|| id.chars().take(MIN_SHORT).collect())
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Stamp {
    file: u64,
    at: i64,
    size: u64,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    let at = meta.modified().ok()?;
    #[cfg(unix)]
    let file = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let file = 0;
    Some(Stamp {
        file,
        at: at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64,
        size: meta.len(),
    })
}

#[derive(Default)]
pub struct Watch {
    seen: Option<Stamp>,
    busy: bool,
    last_ms: i64,
}

impl Watch {
    pub fn status(&mut self, config: &Value, id: &str) -> Status {
        let path = root(config).join(format!("{id}.jsonl"));
        let stamp = stamp(&path);
        if stamp.is_none() || stamp != self.seen {
            let list = entries(&path);
            self.busy = list
                .iter()
                .filter(|e| !e.injected)
                .fold(false, |busy, e| next_busy(e, busy));
            self.last_ms = list.last().map(|e| e.at).unwrap_or_default();
            self.seen = stamp;
        }
        status(self.busy, self.last_ms)
    }
}

pub struct Exchange {
    pub sent: String,
    pub reply: Option<String>,
    pub reply_at: i64,
}

fn sender_is(line: &str, me: &str) -> bool {
    let tail = line.rsplit('.').next().unwrap_or("").trim();
    !tail.is_empty() && me.starts_with(tail)
}

pub fn exchanges(config: &Value, target: &str, me: &str) -> Vec<Exchange> {
    let path = root(config).join(format!("{target}.jsonl"));
    follow(&path, me, &mut Mark::default())
}

fn follow(path: &Path, me: &str, mark: &mut Mark) -> Vec<Exchange> {
    let mut out: Vec<Exchange> = Vec::new();
    let Ok(mut log) = std::fs::File::open(path) else {
        return out;
    };
    if edge(&mut log, mark.read) != mark.edge {
        mark.read = 0;
        mark.open = false;
    }
    if log.seek(SeekFrom::Start(mark.read)).is_err() {
        return out;
    }
    if mark.open {
        out.push(Exchange {
            sent: String::new(),
            reply: None,
            reply_at: 0,
        });
    }
    let mut lines = std::io::BufReader::with_capacity(64 * 1024, &log);
    let mut line = Vec::new();
    while lines.read_until(b'\n', &mut line).is_ok() && line.ends_with(b"\n") {
        mark.read += line.len() as u64;
        let text = String::from_utf8_lossy(&line).into_owned();
        line.clear();
        if !mark.open && !text.contains(FROM) {
            continue;
        }
        let Some(e) = serde_json::from_str(&text)
            .ok()
            .and_then(|v| parse_entry(&v))
        else {
            continue;
        };
        let texts: Vec<&str> = e
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        if e.role == "user" {
            let Some(first) = texts.first() else {
                continue;
            };
            if let Some(rest) = first.strip_prefix(FROM) {
                let (sender, body) = rest.split_once('\n').unwrap_or((rest, ""));
                mark.open = sender_is(sender, me);
                if mark.open {
                    out.push(Exchange {
                        sent: body.trim().to_string(),
                        reply: None,
                        reply_at: 0,
                    });
                }
            } else if !e.injected && !first.starts_with("[Context update]") {
                mark.open = false;
            }
        } else if e.role == "assistant" && mark.open && !texts.is_empty() {
            if let Some(last) = out.last_mut() {
                last.reply = Some(texts.join("\n\n"));
                last.reply_at = e.at;
            }
        }
    }
    mark.edge = edge(&mut log, mark.read);
    out
}

pub fn messaged_since(config: &Value, me: &str, since_ms: i64) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in crate::mailog::recent(config, 500) {
        if m.at >= since_ms && sender_is(&m.from, me) && !m.to.is_empty() && !out.contains(&m.to) {
            out.push(m.to);
        }
    }
    out
}

pub fn sweep_replies(config: &Value) {
    let dir = home(config).join("comms").join("replies");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let live = live_ids(config);
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(id) = name.strip_suffix(".json") else {
            continue;
        };
        if live.iter().any(|(l, _)| l == id) {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() > crate::claim::TTL_SECS);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn replies_seen_path(config: &Value, me: &str) -> PathBuf {
    home(config)
        .join("comms")
        .join("replies")
        .join(format!("{me}.json"))
}

#[derive(Default)]
struct Mark {
    told: i64,
    seen: Stamp,
    read: u64,
    edge: u64,
    open: bool,
}

impl Mark {
    fn load(v: Option<&Value>) -> Mark {
        let int = |i: usize| v.and_then(|v| v.get(i)?.as_i64()).unwrap_or(0);
        let big = |i: usize| v.and_then(|v| v.get(i)?.as_u64()).unwrap_or(0);
        Mark {
            told: int(0),
            seen: Stamp {
                at: int(1),
                file: big(2),
                size: big(3),
            },
            read: big(4),
            edge: big(5),
            open: big(6) == 1,
        }
    }

    fn save(&self) -> Value {
        let Stamp { file, at, size } = self.seen;
        let open = u64::from(self.open);
        serde_json::json!([self.told, at, file, size, self.read, self.edge, open])
    }
}

fn edge(log: &mut std::fs::File, at: u64) -> u64 {
    use std::hash::Hasher;
    let from = at.saturating_sub(256);
    let mut tail = Vec::new();
    let mut hash = std::hash::DefaultHasher::new();
    if log.seek(SeekFrom::Start(from)).is_ok() && log.take(at - from).read_to_end(&mut tail).is_ok()
    {
        hash.write(&tail);
    }
    hash.finish()
}

pub fn new_replies(config: &Value, me: &str) -> Vec<(String, String)> {
    let path = replies_seen_path(config, me);
    let mut seen: serde_json::Map<String, Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut found = Vec::new();
    let mut changed = false;
    for target in messaged_since(config, me, now_ms() - 24 * 3600 * 1000) {
        let mut mark = Mark::load(seen.get(&target));
        let log = root(config).join(format!("{target}.jsonl"));
        let Some(now) = stamp(&log).filter(|s| *s != mark.seen) else {
            continue;
        };
        mark.seen = now;
        let newest = follow(&log, me, &mut mark)
            .into_iter()
            .rfind(|x| x.reply_at > mark.told);
        if let Some(x) = newest {
            found.push((
                short_for(config, &target),
                clip(x.reply.as_deref().unwrap_or(""), 80),
            ));
            mark.told = x.reply_at;
        }
        changed = true;
        seen.insert(target, mark.save());
    }
    if changed {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, Value::Object(seen).to_string());
    }
    found
}
