//! `link` (docs/57): answers another program on this PC over the pipe that program started it with.
//! One JSON message per line each way. It only reads, keeps nothing between runs, opens no port, and ends
//! by itself when the pipe closes or nobody has asked for a while.
use loomward_windows::volumes::on_this_pc;
use loomward_worktrees::caches::{self, caches_of, store_at, stores, tally_caches};
use loomward_worktrees::{assess_repo, tally, Options, RepoReport, NOTE, SCHEMA as WORKTREES};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::mpsc::{channel, sync_channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub(super) const CONTRACT: &str = "loomward.link/1";
pub(super) const USAGE: &str = "link [--idle-seconds N]";

const LINE_CAP: usize = 64 * 1024;
const ID_CAP: usize = 64;
const REPOS_CAP: usize = 64;
/// Looks that wait while one runs. One more is refused, so a caller cannot pile up work here.
const WAITING_CAP: usize = 4;
/// Messages read before they are answered.
const AHEAD: usize = 16;
const IDLE: u64 = 120;
const DEADLINE_MS: u64 = 600_000;

enum Event {
    Asked(Result<String, &'static str>),
    Closed,
    /// A look ended; true when it told what it was asked for.
    Looked(bool),
    /// The other side no longer reads.
    Unheard,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Worktrees,
    Caches,
}

struct Look {
    id: Value,
    kind: Kind,
    repos: Vec<PathBuf>,
    /// For caches: also what the package tools keep once per person.
    stores: bool,
    idle_days: f64,
    deadline: Duration,
}

type Refusal = (&'static str, String);

pub(super) fn run(args: &[String]) -> Result<(), String> {
    let idle = match args {
        [] => IDLE,
        [flag, n] if flag == "--idle-seconds" => n
            .parse()
            .ok()
            .filter(|n| (1..=86_400).contains(n))
            .ok_or("--idle-seconds needs a whole number from 1 to 86400")?,
        _ => return Err(format!("usage: {USAGE}")),
    };
    serve(
        std::io::BufReader::new(std::io::stdin()),
        std::io::stdout(),
        Duration::from_secs(idle),
        look_at,
    );
    Ok(())
}

fn hello() -> Value {
    let commit = option_env!("LOOMWARD_COMMIT").filter(|c| !c.is_empty());
    let mut out = json!({
        "program": "loomward",
        "contract": CONTRACT,
        "version": env!("CARGO_PKG_VERSION"),
        "commit": commit,
        "platform": std::env::consts::OS,
        "asks": ["hello", "health", "look"],
        "looks": [{
            "kind": "worktrees",
            "schema": WORKTREES,
            "say": "Which linked Git worktrees could be retired, which must stay and why, and how much each holds.",
            "with": {"repos": "full paths of checkouts", "idle_days": "days without activity before one may go, 3 when left out"},
            "reads": "names, sizes and dates of files, and Git's own records. No file is opened for its content, except Git's and the tag that marks a cache.",
            "effects": "none",
            "repos_max": REPOS_CAP,
            "deadline_ms_max": DEADLINE_MS,
        }, {
            "kind": "caches",
            "schema": caches::SCHEMA,
            "say": "Which build output and caches lie in the checkouts, how long each was not used and how it is made again, and how much the package tools keep.",
            "with": {
                "repos": "full paths of checkouts",
                "idle_days": "days without use before one may go, 7 when left out",
                "stores": "true: also the package tools' own stores of the person who runs this",
            },
            "reads": "names, sizes and dates of files, Git's list of tracked files, and the tag that marks a cache. No other file is opened for its content.",
            "effects": "none",
            "repos_max": REPOS_CAP,
            "deadline_ms_max": DEADLINE_MS,
        }],
        "effects": "none",
    });
    if commit.is_none() {
        out["commit_unknown"] = "this build did not record it".into();
    }
    out
}

fn health(waiting: usize, done: usize, failed: usize, up: Duration) -> Value {
    let git = std::process::Command::new("git")
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output();
    let (ok, say) = match git {
        Ok(o) if o.status.success() => {
            (true, String::from_utf8_lossy(&o.stdout).trim().to_string())
        }
        Ok(o) => (false, format!("git ended with {}", o.status)),
        Err(e) => (false, format!("git could not be started: {e}")),
    };
    json!({
        "state": if ok { "ok" } else { "limited" },
        "checks": [{"id": "git", "state": if ok { "ok" } else { "failed" }, "say": say, "needed_by": ["worktrees", "caches"]}],
        "looks": {"waiting": waiting, "done": done, "failed": failed},
        "up_seconds": up.as_secs(),
    })
}

fn look(asked: &Value, id: Value) -> Result<Look, Refusal> {
    let kind = match asked["kind"].as_str() {
        Some("worktrees") => Kind::Worktrees,
        Some("caches") => Kind::Caches,
        _ => {
            return Err((
                "unknown_kind",
                "this Loomward has no such look; hello names those it has".into(),
            ))
        }
    };
    let bad = |say: String| ("bad_request", say);
    let with = &asked["with"];
    let repos = with["repos"]
        .as_array()
        .filter(|r| !r.is_empty() && r.len() <= REPOS_CAP)
        .ok_or_else(|| bad(format!("with.repos needs 1 to {REPOS_CAP} paths")))?;
    let repos = repos
        .iter()
        .map(|r| {
            r.as_str()
                .map(PathBuf::from)
                .filter(|p| on_this_pc(p))
                .ok_or(())
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|()| bad("with.repos needs full paths on a drive of this PC".into()))?;
    let idle_days = match &with["idle_days"] {
        Value::Null if kind == Kind::Caches => caches::DEFAULT_IDLE_DAYS,
        Value::Null => Options::default().idle_days,
        v => v
            .as_f64()
            .filter(|d| d.is_finite() && *d >= 0.0)
            .ok_or_else(|| bad("with.idle_days needs a number of days, zero or more".into()))?,
    };
    let stores = match &with["stores"] {
        Value::Null => false,
        v => v
            .as_bool()
            .ok_or_else(|| bad("with.stores needs true or false".into()))?,
    };
    let deadline = match &asked["deadline_ms"] {
        Value::Null => DEADLINE_MS,
        v => v
            .as_u64()
            .filter(|ms| (1..=DEADLINE_MS).contains(ms))
            .ok_or_else(|| bad(format!("deadline_ms needs 1 to {DEADLINE_MS}")))?,
    };
    Ok(Look {
        id,
        kind,
        repos,
        stores,
        idle_days,
        deadline: Duration::from_millis(deadline),
    })
}

/// Each repository is told as soon as it is done, so what was found survives a look that is cut short.
fn look_at(look: &Look, tell: &dyn Fn(Value) -> bool) -> bool {
    let began = Instant::now();
    let options = Options {
        idle_days: look.idle_days,
        deadline: Some(began + look.deadline),
        may_open: Some(on_this_pc),
        ..Options::default()
    };
    match look.kind {
        Kind::Worktrees => worktrees(look, began, options, tell),
        Kind::Caches => caches(look, began, options, tell),
    }
}

fn caches(look: &Look, began: Instant, options: Options, tell: &dyn Fn(Value) -> bool) -> bool {
    let places = if look.stores {
        stores(|name| std::env::var_os(name), options.may_open)
    } else {
        Vec::new()
    };
    let of = look.repos.len() + places.len();
    let progress = |done: usize| tell(json!({"re": look.id, "progress": {"done": done, "of": of}}));
    let mut all = Vec::with_capacity(look.repos.len());
    for (done, repo) in look.repos.iter().enumerate() {
        if !progress(done) {
            return false;
        }
        let mut found = caches_of(repo, options, SystemTime::now());
        if found.error.is_some() {
            found.repo = repo.display().to_string();
        }
        if !tell(json!({"re": look.id, "part": &found})) {
            return false;
        }
        all.push(found);
    }
    let (mut store_bytes, mut whole) = (0u64, true);
    for (n, place) in places.iter().enumerate() {
        if !progress(look.repos.len() + n) {
            return false;
        }
        let store = store_at(place, options.deadline, SystemTime::now());
        store_bytes += store.size_bytes.unwrap_or(0);
        whole &= store.size_bytes.is_some();
        if !tell(json!({"re": look.id, "part": &store})) {
            return false;
        }
    }
    let unread = all.iter().filter(|r| r.error.is_some()).count();
    let searched = all
        .iter()
        .all(|r| r.error.is_none() && r.unread.is_empty() && r.totals.unmeasured == 0);
    let late = began.elapsed() >= look.deadline;
    tell(json!({"re": look.id, "answer": {
        "schema": caches::SCHEMA,
        "idle_days": look.idle_days,
        "repos": look.repos.len(),
        "repos_unread": unread,
        "stores": places.len(),
        "store_bytes": store_bytes,
        "totals": tally_caches(&all),
        "complete": searched && whole && !late,
        "seconds": seconds(began),
        "note": caches::NOTE,
    }}))
}

fn seconds(began: Instant) -> f64 {
    (began.elapsed().as_secs_f64() * 10.0).round() / 10.0
}

fn worktrees(look: &Look, began: Instant, options: Options, tell: &dyn Fn(Value) -> bool) -> bool {
    let of = look.repos.len();
    let mut all = Vec::with_capacity(of);
    for (done, repo) in look.repos.iter().enumerate() {
        if !tell(json!({"re": look.id, "progress": {"done": done, "of": of}})) {
            return false;
        }
        let mut found = assess_repo(repo, options, SystemTime::now());
        if found.error.is_some() {
            found.repo = repo.display().to_string();
        }
        if !tell(json!({"re": look.id, "part": &found})) {
            return false;
        }
        all.push(found);
    }
    let unread = all.iter().filter(|r| r.error.is_some()).count();
    tell(json!({"re": look.id, "answer": {
        "schema": WORKTREES,
        "idle_days": look.idle_days,
        "repos": of,
        "repos_unread": unread,
        "totals": tally(&all),
        "complete": complete(&all, began.elapsed() >= look.deadline),
        "seconds": seconds(began),
        "note": NOTE,
    }}))
}

/// Whether everything asked for was read. A look that ran out of time never says so, even when every worktree has a
/// verdict: one that must stay for another reason may still hold a check that was cut.
fn complete(all: &[RepoReport], late: bool) -> bool {
    !late && all.iter().all(|r| r.error.is_none())
}

/// One line without its end. A line over the cap is read to its end and refused, so the next one is whole again.
fn next_line(input: &mut impl BufRead) -> Option<Result<String, &'static str>> {
    let (mut line, mut long) = (Vec::new(), false);
    loop {
        let chunk = match input.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        if chunk.is_empty() {
            if line.is_empty() && !long {
                return None;
            }
            break;
        }
        let end = chunk.iter().position(|b| *b == b'\n');
        let take = end.unwrap_or(chunk.len());
        long |= line.len() + take > LINE_CAP;
        if !long {
            line.extend_from_slice(&chunk[..take]);
        }
        input.consume(end.map_or(take, |e| e + 1));
        if end.is_some() {
            break;
        }
    }
    Some(if long {
        Err("a message may hold 64 KiB at most")
    } else {
        String::from_utf8(line).map_err(|_| "a message is UTF-8 text")
    })
}

fn serve<R, W, L>(mut input: R, output: W, idle: Duration, look_at: L)
where
    R: BufRead + Send + 'static,
    W: Write + Send + 'static,
    L: Fn(&Look, &dyn Fn(Value) -> bool) -> bool + Send + 'static,
{
    let (events, inbox) = channel();
    let output = Arc::new(Mutex::new(output));
    let teller = |events: Sender<Event>, output: Arc<Mutex<W>>| {
        move |line: Value| -> bool {
            let mut out = output.lock().unwrap_or_else(|e| e.into_inner());
            let heard = writeln!(out, "{line}").and_then(|()| out.flush()).is_ok();
            if !heard {
                let _ = events.send(Event::Unheard);
            }
            heard
        }
    };
    let tell = teller(events.clone(), output.clone());

    // Reading blocks, so it has a thread of its own. It ends with the pipe, or with the program.
    // It reads ahead by a few messages at most, so a program that asks faster than it listens waits instead of filling memory.
    let from_input = events.clone();
    let (ahead, taken) = sync_channel::<()>(AHEAD);
    std::thread::spawn(move || {
        while let Some(line) = next_line(&mut input) {
            if ahead.send(()).is_err() {
                return;
            }
            if from_input.send(Event::Asked(line)).is_err() {
                return;
            }
        }
        let _ = from_input.send(Event::Closed);
    });
    // One look at a time: the disk is shared with everything else on the PC.
    let (looks, queue) = channel::<Look>();
    let tell_look = teller(events.clone(), output);
    std::thread::spawn(move || {
        for look in queue {
            // A look that breaks must still end, or this program would wait for it for ever.
            let told = catch_unwind(AssertUnwindSafe(|| look_at(&look, &tell_look)));
            if told.is_err() {
                tell_look(
                    json!({"re": look.id, "error": {"code": "failed", "say": "the look broke; what it told so far stands"}}),
                );
            }
            if events.send(Event::Looked(told.unwrap_or(false))).is_err() {
                return;
            }
        }
    });

    let began = Instant::now();
    let (mut waiting, mut done, mut failed, mut closed) = (0usize, 0usize, 0usize, false);
    while !(closed && waiting == 0) {
        let line = match inbox.recv_timeout(idle) {
            Ok(Event::Asked(line)) => {
                let _ = taken.try_recv();
                line
            }
            Ok(Event::Looked(told)) => {
                waiting -= 1;
                done += usize::from(told);
                failed += usize::from(!told);
                continue;
            }
            Ok(Event::Closed) => {
                closed = true;
                continue;
            }
            Err(RecvTimeoutError::Timeout) if waiting > 0 => continue,
            Err(RecvTimeoutError::Timeout) => {
                tell(
                    json!({"event": "asleep", "say": format!("nobody asked for {} seconds", idle.as_secs())}),
                );
                return;
            }
            Ok(Event::Unheard) | Err(RecvTimeoutError::Disconnected) => return,
        };
        let refuse = |id: &Value, (code, say): Refusal| {
            tell(json!({"re": id, "error": {"code": code, "say": say}}))
        };
        let line = match line {
            Ok(l) if l.trim().is_empty() => continue,
            Ok(l) => l,
            Err(say) => {
                refuse(&Value::Null, ("bad_message", say.into()));
                continue;
            }
        };
        let asked: Value = serde_json::from_str(&line).unwrap_or_default();
        let id = asked["id"].clone();
        if !id
            .as_str()
            .is_some_and(|i| !i.is_empty() && i.len() <= ID_CAP)
        {
            let say = "a message is one JSON object with a short text as its id";
            refuse(&Value::Null, ("bad_message", say.into()));
            continue;
        }
        match asked["ask"].as_str() {
            Some("hello") => {
                tell(json!({"re": id, "answer": hello()}));
            }
            Some("health") => {
                tell(json!({"re": id, "answer": health(waiting, done, failed, began.elapsed())}));
            }
            Some("look") if waiting > WAITING_CAP => {
                refuse(&id, ("busy", format!("{waiting} looks are not done yet")));
            }
            Some("look") => match look(&asked, id.clone()) {
                Ok(l) => match looks.send(l) {
                    Ok(()) => waiting += 1,
                    Err(_) => {
                        refuse(&id, ("failed", "the look could not be started".into()));
                    }
                },
                Err(why) => {
                    refuse(&id, why);
                }
            },
            _ => {
                refuse(&id, ("unknown_ask", "ask is hello, health or look".into()));
            }
        }
    }
}

#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;
