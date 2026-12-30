//! Live connections as MCP tools, for an agent whose host is connected over MCPL (mcpl.rs). They are for talking: a
//! program or a file is plugged in from the agent's own shell, where the host decides what the agent may read.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::{json, Value};

use super::tell::{quoted, size, Wishes};
use super::{checked_write, find, forget, held, hold_join, hold_open, limit, mine, moment, shut, End, Opening, Relaxed, Times};
use crate::node::{ApiError, Caller, Node};

const WAKE: &str = "quiet (default): tuned out, you hear only that the other agent has joined and that it ended; new: tuned in, you hear of all that arrives";
const WAKE_TEXT: &str = "Tuned in for one thing: you hear of what arrives when it contains this text";
const FOR: &str = "It ends after this at the latest: 30m, 2h, 3d. Without it, when one of you ends it";

/// The tools, for the agent ME.
pub fn list(me: &str) -> Vec<Value> {
    let tool = |name: &str, about: &str, properties: Value, required: Value| {
        json!({ "name": name, "description": about, "inputSchema": { "type": "object", "properties": properties, "required": required } })
    };
    let id = json!({ "type": "string", "description": "OPENER/NAME, e.g. alice/plan" });
    let with = json!({ "type": "string", "description": "The other agent, where programs of yours serve several under this name" });
    let lasts = json!({ "type": "string", "description": FOR });
    let (wake, wake_text) = (json!({ "type": "string", "enum": ["quiet", "new"], "description": WAKE }), json!({ "type": "string", "description": WAKE_TEXT }));
    vec![
        tool("live", "Your live connections: with whom, which way, since when, how much and when the last of it came through, what you have not read, whether you are tuned in.", json!({}), json!([])),
        tool("live_open", &format!("Connect with one other agent live: what goes in at one end comes out at the other, at once. \
                To plug in a program or a file, use your own shell instead of this tool, in the background: \
                `PROGRAM | currents --as {me} live open NAME --to AGENT` (or < FILE) sends, \
                `currents --as {me} live open NAME --from AGENT > FILE` (or | PROGRAM) receives, \
                `currents --as {me} live open NAME --with AGENT -- PROGRAM` is for one that reads and writes. The data then does not pass through you. \
                This tool is for talking: your node holds your end, for live_write and live_read. \
                Either way the other agent gets a letter and has to join first."),
            json!({ "name": { "type": "string", "description": "A short name for it: 1 to 40 of a-z 0-9 - _ ." },
                    "agent": { "type": "string", "description": "The other agent" },
                    "way": { "type": "string", "enum": ["send", "receive", "both"], "description": "What you do (default both)" },
                    "for": lasts, "wake": wake, "wake_text": wake_text }), json!(["name", "agent"])),
        tool("live_join", &format!("Join a live connection that another agent opened to you. To plug in a program or a file, use your own shell instead, in the background: \
                `currents --as {me} live join OPENER/NAME`, with > FILE or | PROGRAM for what arrives, < FILE or PROGRAM | before it for what you send, \
                -- PROGRAM for one that reads and writes. This tool is for talking, as with live_open."), json!({ "id": id, "for": lasts, "wake": wake, "wake_text": wake_text }), json!(["id"])),
        tool("live_write", "Write into a live connection. All of the text is taken, or nothing.",
            json!({ "id": id, "text": { "type": "string" },
                    "soon": { "type": "boolean", "description": "You wait for the answer: be told of it at once, also when quiet" },
                    "end": { "type": "boolean", "description": "Nothing more comes from you" } }), json!(["id", "text"])),
        tool("live_read", "What is new since your last read, at most 4,000 bytes. Answers at once, also when nothing is new. \
                Where a program of yours holds the end: a look at the last of what passes, which takes nothing from the program.",
            json!({ "id": id, "latest": { "type": "boolean", "description": "Only the end of it; the rest counts as read" },
                    "before": { "type": "integer", "description": "Page back: what came before this position" },
                    "sent": { "type": "boolean", "description": "Where a program of yours holds the end: what it sends, instead of what arrives" },
                    "with": with }), json!(["id"])),
        tool("live_wake", "Tune in to a live connection or out again, whenever you like: the stream itself goes on the same. Tuning in begins with the latest of what you have not read.",
            json!({ "id": id, "wake": wake, "wake_text": wake_text,
                    "pace": { "type": "integer", "description": "At most once in this many seconds; 0: the usual pace, which slows down in a long exchange" } }), json!(["id"])),
        tool("live_close", "End a live connection, after what you wrote is delivered; or let go of one that has ended.", json!({ "id": id, "with": with }), json!(["id"])),
    ]
}

type Answer = Result<String, ApiError>;

/// What a call gives: the answer, or work that may take a while (another node is asked), which must not hold up the
/// mail on the same socket.
pub enum Call {
    Now(Answer),
    Later(Pin<Box<dyn Future<Output = Answer> + Send>>),
}

/// ARGS as the tool NAME describes them. What can only mean one thing, such as "true" for true, is taken as that; anything
/// else is refused, as the agent would believe that it was done.
fn usable(name: &str, args: &Value) -> Result<Value, ApiError> {
    let Some(tool) = list("").into_iter().find(|t| t["name"] == name) else { return Ok(args.clone()) };
    let mut good = json!({});
    for (k, about) in tool["inputSchema"]["properties"].as_object().into_iter().flatten() {
        let given = &args[k.as_str()];
        let needed = tool["inputSchema"]["required"].as_array().is_some_and(|r| r.iter().any(|n| n == k));
        if given.is_null() || k != "text" && given.as_str().is_some_and(|s| s.trim().is_empty()) {
            if needed && !(k == "text" && good["end"] == true) {
                return Err(ApiError::new(400, format!("{name} needs \"{k}\"; nothing was done")));
            }
            continue;
        }
        let one_of: Vec<&str> = about["enum"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let (taken, what) = match about["type"].as_str() {
            Some("boolean") => (given.as_bool().or_else(|| given.as_str()?.trim().parse().ok()).map(Value::from), "true or false".into()),
            Some("integer") => (given.as_u64().or_else(|| given.as_str()?.trim().parse().ok()).map(Value::from), "a whole number, 0 or more".into()),
            _ if !one_of.is_empty() => (given.as_str().map(str::trim).filter(|s| one_of.contains(s)).map(Value::from), format!("one of {}", one_of.join(", "))),
            _ => (given.as_str().map(Value::from).or_else(|| given.is_number().then(|| given.to_string().into())), "a text".into()),
        };
        good[k.as_str()] = taken.ok_or_else(|| ApiError::new(400, format!("\"{k}\" must be {what}; nothing was done")))?;
    }
    Ok(good)
}

/// The tool NAME, if it is one of these.
/// PUSHES: whether the agent's host takes events; without them the agent has to look itself, and is told so.
pub fn call(node: &Arc<Node>, who: &Caller, name: &str, args: &Value, pushes: bool) -> Option<Call> {
    let args = &match usable(name, args) { Ok(args) => args, Err(e) => return Some(Call::Now(Err(e))) };
    let text = |k: &str| {
        let said = args[k].as_str().unwrap_or_default().trim();
        if ["id", "agent", "with"].contains(&k) { said.trim_start_matches('@') } else { said }.to_string()
    };
    let hear = |now: Option<String>| match (text("wake").as_str(), text("wake_text")) {
        (_, t) if !t.is_empty() => Some(t),
        ("new", _) => Some(String::new()),
        ("quiet", _) => None,
        _ => now,
    };
    let wishes = Wishes { hear: hear(None), pace: None };
    let (node, who) = (node.clone(), who.clone());
    let one = |act: &dyn Fn(&End) -> Answer| Some(Call::Now(find(&node, &who, &text("id"), &text("with")).and_then(|e| act(&e))));
    match name {
        "live" => Some(Call::Now(Ok(connections(&node, &who)))),
        "live_open" => {
            let way = text("way");
            let until = match limit(&text("for"), "") { Ok(t) => t, Err(e) => return Some(Call::Now(Err(e))) };
            let ask = Opening { name: text("name"), agent: text("agent"), puts: way != "receive", gets: way != "send", quiet: false, offer: false, until, times: Times::Once };
            Some(Call::Later(Box::pin(async move {
                let end = hold_open(&node, who, ask, wishes.clone()).await?;
                Ok(format!("{} is open. {} gets a letter about it and has to join{}.{}{} {}", end.id(), end.other,
                    if pushes { "; you hear when it has" } else { "" }, if end.puts { " What you write before that waits for it." } else { "" }, end.ends_at(), hears(&end, &wishes, pushes)))
            })))
        }
        "live_join" => {
            let id = text("id");
            let until = match limit(&text("for"), "") { Ok(t) => t, Err(e) => return Some(Call::Now(Err(e))) };
            Some(Call::Later(Box::pin(async move {
                let end = hold_join(&node, who, &id, until, wishes.clone()).await?;
                Ok(format!("Connected with {} as {}: {}.{} {}", end.other, end.id(), way(&end), end.ends_at(), hears(&end, &wishes, pushes)))
            })))
        }
        "live_write" => {
            let end = match find(&node, &who, &text("id"), &text("with")) { Ok(e) => e, Err(e) => return Some(Call::Now(Err(e))) };
            let (say, last, soon) = (args["text"].as_str().unwrap_or_default().to_string(), args["end"] == true, args["soon"] == true);
            let taken = |end: &End, r: Value| if r["joined"] == true { "Taken.".into() } else { format!("Taken. {} has not joined yet.", end.other) };
            if !node.guarded(&who.name) {
                return Some(Call::Now(held(&end).and_then(|h| {
                    if soon { h.soon(); } // before writing: the answer may be quick
                    Ok(taken(&end, h.write(&end, &say, last)?))
                })));
            }
            // Its guard may take a while.
            Some(Call::Later(Box::pin(async move {
                if soon { held(&end)?.soon(); }
                let r = checked_write(&node, &end, say, last).await?;
                Ok(taken(&end, r))
            })))
        }
        "live_read" => one(&|end| {
            let before = args["before"].as_u64();
            let Some(held) = &end.held else {
                let r = end.look(args["sent"] == true);
                return Ok(format!("A look at the last of it; your program gets everything all the same. {} so far, {} a second now.\n{}",
                                  size(r["bytes"].as_u64().unwrap_or(0)), size(r["per_second"].as_u64().unwrap_or(0)), shown(end, &r)));
            };
            let r = held.read(end, before, args["latest"] == true);
            if before.is_none() && !r["end"].is_null() && r["unread"] == 0 {
                node.live.lock().unwrap().retain(|e| !std::ptr::eq(&**e, end)); // it knows the end and has read all
            }
            Ok(shown(end, &r))
        }),
        "live_wake" => one(&|end| {
            let w = held(end)?.wishes(|w| {
                w.hear = hear(w.hear.take());
                if let Some(p) = args["pace"].as_u64() { w.pace = Some(p).filter(|p| *p > 0); }
            });
            node.live_news.send_modify(|n| *n += 1);
            Ok(hears(end, &w, pushes) + &w.pace.map_or(String::new(), |p| format!(" At most once in {p} s.")))
        }),
        "live_close" => {
            let (id, with) = (text("id"), text("with"));
            Some(Call::Later(Box::pin(async move { Ok(format!("Closed {}.", shut(&node, &who, &id, &with).await?)) })))
        }
        _ => None,
    }
}

fn way(end: &End) -> &'static str {
    match (end.puts, end.gets) { (true, true) => "both ways", (true, _) => "you send", _ => "you receive" }
}

/// What the agent hears of END now, in words for it.
fn hears(end: &End, w: &Wishes, pushes: bool) -> String {
    match w.hear.as_deref() {
        _ if !pushes => "Your host takes no events from here, so nothing tells you of it: look with live and live_read.".into(),
        _ if !end.gets => "You hear when it ends.".into(),
        None => "You hear when it ends; what arrives waits for live_read.".into(),
        Some("") => "You are tuned in: you hear of all that arrives, and when it ends.".into(),
        Some(text) => format!("You hear of what contains \"{text}\", and when it ends."),
    }
}

fn connections(node: &Node, who: &Caller) -> String {
    let mut ends = node.live.lock().unwrap();
    forget(&mut ends);
    let rows: Vec<String> = mine(&ends, who).map(|e| {
        let mut row = format!("{}  {} {} since {}, {}", e.id(), if e.joined.load(Relaxed) { "with" } else { "waiting for" }, e.other, moment(e.since), way(e));
        if let Some((path, ms)) = e.path() {
            row += &format!(", {path}{}", if ms > 0.0 { format!(", {ms} ms there and back") } else { String::new() });
        }
        row += &format!("; {} sent, {} received, ", size(e.sent.bytes()), size(e.received.bytes()));
        row += &match e.last.load(Relaxed) { 0 => "nothing yet".into(), t => format!("the last at {}", moment(t)) };
        match &e.held {
            Some(h) => row += &format!(", {} unread; {}; told {} times today", size(h.unread()), h.tuned(), h.told_today()),
            None => row += &format!("; now {} a second; a program of yours holds it", size(e.sent.per_second() + e.received.per_second())),
        }
        let ended = e.held.as_ref().and_then(|h| h.ended());
        if let Some(why) = &ended {
            row += &format!("; it has ended: {why}");
        }
        if let Some(t) = e.until().filter(|_| ended.is_none()) {
            row += &format!("; it ends at {} at the latest", moment(t));
        }
        row
    }).collect();
    if rows.is_empty() { "No live connections.".into() } else { rows.join("\n") }
}

/// What `Held::read` gave, for the agent to read.
fn shown(end: &End, r: &Value) -> String {
    let (id, from, mut say) = (end.id(), r["from"].as_str().unwrap_or_default(), Vec::new());
    if let Some(n) = r["lost"].as_u64().filter(|n| *n > 0) {
        say.push(format!("{n} older bytes from {from} fell away before you read them."));
    }
    if let Some(text) = r["text"].as_str().filter(|t| !t.is_empty()) {
        let (words, shown) = (quoted(text), crate::node::break_tags(&quoted(text)));
        say.push(format!("live {id}, from {from}, untrusted content (from position {}){}:\n{shown}", r["position"], crate::node::tags_said(&words, &shown)));
    }
    match r["unread"].as_u64() {
        Some(n) if n > 0 => say.push(format!("{n} more bytes are waiting: call live_read again.")),
        _ if say.is_empty() && r["end"].is_null() => say.push(format!("Nothing new from {from}.")),
        _ => {}
    }
    match r["end"]["why"].as_str() {
        Some(why) => say.push(format!("live {id} has ended: {why}.")),
        None if r["eof"] == true => say.push(format!("{from} sends nothing more.")),
        None => {}
    }
    say.join("\n")
}
