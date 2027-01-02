use super::*;
use std::io::Cursor;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Default)]
struct Heard(Arc<Mutex<Vec<u8>>>);

impl Write for Heard {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Heard {
    /// For a look at it while it is being written: the last line can be half there.
    fn so_far(&self) -> Vec<Value> {
        let mut told = self.0.lock().unwrap().clone();
        told.truncate(told.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1));
        Heard(Arc::new(Mutex::new(told))).lines()
    }
    fn lines(&self) -> Vec<Value> {
        String::from_utf8(self.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

fn ask(input: impl Into<Vec<u8>>) -> Vec<Value> {
    let heard = Heard::default();
    serve(
        Cursor::new(input.into()),
        heard.clone(),
        Duration::from_secs(30),
        look_at,
    );
    heard.lines()
}

/// Asks for ever, and counts what was taken.
struct Endless(Arc<Mutex<usize>>);
const HELLO: &[u8] = b"{\"id\":\"1\",\"ask\":\"hello\"}\n";

impl std::io::Read for Endless {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        unreachable!("read by lines")
    }
}
impl BufRead for Endless {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        Ok(HELLO)
    }
    fn consume(&mut self, _: usize) {
        *self.0.lock().unwrap() += 1;
    }
}

/// Takes nothing until it is let go, and then says that nobody reads.
struct Stuck(std::sync::mpsc::Receiver<()>);
impl Write for Stuck {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        let _ = self.0.recv();
        Err(std::io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn one_that_asks_and_never_listens_waits_instead_of_filling_memory() {
    let taken = Arc::new(Mutex::new(0));
    let (let_go, stuck) = channel();
    let input = Endless(taken.clone());
    let served = std::thread::spawn(move || {
        serve(input, Stuck(stuck), Duration::from_secs(30), look_at);
    });
    std::thread::sleep(Duration::from_millis(500));
    let read = *taken.lock().unwrap();
    assert!((1..=AHEAD + 2).contains(&read), "{read}");
    drop(let_go);
    served.join().unwrap();
}

fn code(line: &Value) -> &str {
    line["error"]["code"].as_str().unwrap_or("none")
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "init.defaultBranch=main"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("no-such-global-config"))
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn hello_says_who_what_and_that_nothing_is_changed() {
    let told = ask("{\"id\":\"1\",\"ask\":\"hello\",\"later\":true}\n");
    assert_eq!(told.len(), 1);
    let hello = &told[0]["answer"];
    assert_eq!(told[0]["re"], "1");
    assert_eq!(hello["contract"], "loomward.link/1");
    assert_eq!(hello["program"], "loomward");
    assert_eq!(hello["effects"], "none");
    assert_eq!(hello["looks"][0]["kind"], "worktrees");
    assert_eq!(hello["looks"][0]["schema"], "loomward.worktrees/1");
    assert_eq!(hello["looks"][1]["kind"], "caches");
    assert_eq!(hello["looks"][1]["schema"], "loomward.caches/1");
    assert!(hello["looks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|l| l["effects"] == "none"));
    // Not known is said, never left out.
    assert!(hello["commit"].is_string() || hello["commit_unknown"].is_string());
}

#[test]
fn health_says_whether_git_can_be_used() {
    let told = ask("{\"id\":\"h\",\"ask\":\"health\"}");
    let health = &told[0]["answer"];
    assert_eq!(health["state"], "ok");
    assert_eq!(health["checks"][0]["id"], "git");
    assert_eq!(health["looks"]["waiting"], 0);
}

#[test]
fn what_is_not_a_question_is_refused_and_the_next_one_still_answered() {
    let long = format!("{{\"id\":\"x\",\"ask\":\"{}\"}}", "a".repeat(LINE_CAP + 10));
    let mut input = b"not json\n\n[]\n{\"ask\":\"hello\"}\n{\"id\":7,\"ask\":\"hello\"}\n".to_vec();
    input.extend_from_slice(b"\xff\xfe\n");
    input.extend_from_slice(long.as_bytes());
    input.extend_from_slice(
        b"\n{\"id\":\"a\",\"ask\":\"remove\"}\n{\"id\":\"b\",\"ask\":\"hello\"}\n",
    );
    let told = ask(input);
    let codes: Vec<&str> = told.iter().map(code).collect();
    let bad = "bad_message";
    assert_eq!(codes, [bad, bad, bad, bad, bad, bad, "unknown_ask", "none"]);
    assert_eq!(told[7]["re"], "b");
}

#[test]
fn a_look_is_refused_when_it_names_no_place_on_this_pc() {
    let here = std::env::temp_dir().to_string_lossy().replace('\\', "/");
    let look = |rest: &str| format!("{{\"id\":\"l\",\"ask\":\"look\",{rest}}}\n");
    let good = format!("\"kind\":\"worktrees\",\"with\":{{\"repos\":[\"{here}\"]}}");
    for (rest, want) in [
        ("\"kind\":\"everything\"".to_string(), "unknown_kind"),
        ("\"kind\":\"worktrees\"".into(), "bad_request"),
        (
            "\"kind\":\"worktrees\",\"with\":{\"repos\":[]}".into(),
            "bad_request",
        ),
        (
            "\"kind\":\"worktrees\",\"with\":{\"repos\":[\"some/where\"]}".into(),
            "bad_request",
        ),
        (
            "\"kind\":\"worktrees\",\"with\":{\"repos\":[\"//server/share\"]}".into(),
            "bad_request",
        ),
        (
            "\"kind\":\"worktrees\",\"with\":{\"repos\":[\"\\\\\\\\server\\\\share\"]}".into(),
            "bad_request",
        ),
        (
            "\"kind\":\"worktrees\",\"with\":{\"repos\":[\"\\\\/server/share/a\"]}".into(),
            "bad_request",
        ),
        (format!("{good},\"deadline_ms\":0"), "bad_request"),
        (format!("{good},\"deadline_ms\":600001"), "bad_request"),
        (good.replace("]}", "],\"idle_days\":-1}"), "bad_request"),
    ] {
        // Only Windows reads two slashes as another PC. Elsewhere it is a folder of this one.
        if cfg!(not(windows)) && rest.contains("server") {
            continue;
        }
        let told = ask(look(&rest));
        assert_eq!(told.len(), 1, "{rest}");
        assert_eq!(code(&told[0]), want, "{rest}");
    }
}

#[test]
fn a_look_tells_each_repository_and_then_the_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "12345").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    git(&repo, &["worktree", "add", "-q", "-b", "side", "../side"]);
    let nowhere = tmp.path().join("nowhere");
    let question =
        json!({"id": "w", "ask": "look", "kind": "worktrees", "with": {"repos": [repo, nowhere]}});
    // The pipe closes at once: what was asked is still answered.
    let told = ask(question.to_string());
    assert!(told.iter().all(|l| l["re"] == "w"));
    assert_eq!(told[0]["progress"], json!({"done": 0, "of": 2}));
    let parts: Vec<&Value> = told
        .iter()
        .map(|l| &l["part"])
        .filter(|p| p.is_object())
        .collect();
    assert_eq!(parts.len(), 2);
    let side = &parts[0]["worktrees"][1];
    assert_eq!(side["verdict"], "keep");
    assert_eq!(side["size_bytes"], 5);
    assert_eq!(side["cache_bytes"], 0);
    // A folder that could not be read is an error on it, never an empty list that looks like nothing.
    assert!(parts[1]["error"].is_string());
    let answer = &told.last().unwrap()["answer"];
    assert_eq!(answer["totals"]["linked"], 1);
    assert_eq!(answer["totals"]["keep"], 1);
    assert_eq!(answer["repos_unread"], 1);
    assert_eq!(answer["complete"], false);
}

#[test]
fn a_look_at_caches_tells_them_for_each_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("node_modules")).unwrap();
    git(&repo, &["init", "-q"]);
    let big = std::fs::File::create(repo.join("node_modules/x.js")).unwrap();
    big.set_len(20_000_000).unwrap();
    let ask_for = |with: Value| {
        ask(json!({"id": "c", "ask": "look", "kind": "caches", "with": with}).to_string())
    };
    let told = ask_for(json!({"repos": [repo]}));
    assert_eq!(told[0]["progress"], json!({"done": 0, "of": 1}));
    let cache = &told[1]["part"]["caches"][0];
    assert_eq!(cache["size_bytes"], 20_000_000);
    assert_eq!(cache["verdict"], "keep");
    let answer = &told[2]["answer"];
    assert_eq!(answer["schema"], "loomward.caches/1");
    assert_eq!(answer["idle_days"], 7.0);
    assert_eq!(answer["totals"]["bytes"], 20_000_000);
    assert_eq!(
        (&answer["stores"], &answer["complete"]),
        (&json!(0), &json!(true))
    );
    let told = ask_for(json!({"repos": [repo], "stores": "yes"}));
    assert_eq!(code(&told[0]), "bad_request");
}

/// A pipe that stays open and says nothing more.
struct Quiet(Cursor<Vec<u8>>);
impl std::io::Read for Quiet {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        match std::io::Read::read(&mut self.0, out)? {
            0 => loop {
                std::thread::park();
            },
            n => Ok(n),
        }
    }
}

#[test]
fn it_ends_by_itself_when_nobody_asks() {
    let heard = Heard::default();
    let input = Quiet(Cursor::new(b"{\"id\":\"1\",\"ask\":\"hello\"}\n".to_vec()));
    serve(
        std::io::BufReader::new(input),
        heard.clone(),
        Duration::from_millis(300),
        look_at,
    );
    let told = heard.lines();
    assert_eq!(told.len(), 2);
    assert_eq!(told[1]["event"], "asleep");
}

struct Gone;
impl Write for Gone {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn it_ends_when_nobody_reads_the_answers() {
    let began = Instant::now();
    let input = Quiet(Cursor::new(b"{\"id\":\"1\",\"ask\":\"hello\"}\n".to_vec()));
    serve(
        std::io::BufReader::new(input),
        Gone,
        Duration::from_secs(60),
        look_at,
    );
    assert!(began.elapsed() < Duration::from_secs(30));
}

#[test]
fn its_only_option_is_how_long_to_wait() {
    let run = |args: &[&str]| run(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
    for args in [
        &["--idle-seconds", "0"][..],
        &["--idle-seconds"],
        &["--port", "1"],
        &["C:/"],
    ] {
        assert!(run(args).is_err(), "{args:?}");
    }
}

fn looks(ids: &[&str]) -> Vec<u8> {
    let here = std::env::temp_dir();
    ids.iter()
        .map(|id| {
            let ask =
                json!({"id": id, "ask": "look", "kind": "worktrees", "with": {"repos": [here]}});
            format!("{ask}\n")
        })
        .collect::<String>()
        .into_bytes()
}

fn until(mut done: impl FnMut() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < Duration::from_secs(20), "it never came");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn one_look_runs_four_wait_and_the_next_is_refused() {
    let heard = Heard::default();
    let seen = heard.clone();
    serve(
        Cursor::new(looks(&["1", "2", "3", "4", "5", "6"])),
        heard.clone(),
        Duration::from_secs(30),
        move |look, tell| {
            until(|| seen.so_far().iter().any(|l| code(l) == "busy"));
            tell(json!({"re": look.id, "answer": {}}))
        },
    );
    let told = heard.lines();
    let busy: Vec<_> = told.iter().filter(|l| code(l) == "busy").collect();
    assert_eq!(busy.len(), 1);
    assert_eq!(busy[0]["re"], "6");
    let answered: Vec<_> = told.iter().filter(|l| l["answer"].is_object()).collect();
    assert_eq!(answered.len(), 5);
}

#[test]
fn it_does_not_fall_asleep_during_a_look() {
    let heard = Heard::default();
    serve(
        std::io::BufReader::new(Quiet(Cursor::new(looks(&["1"])))),
        heard.clone(),
        Duration::from_millis(100),
        |look, tell| {
            std::thread::sleep(Duration::from_millis(700));
            tell(json!({"re": look.id, "answer": {}}))
        },
    );
    let told = heard.lines();
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(told[0]["re"], "1");
    assert_eq!(told[1]["event"], "asleep");
}

#[test]
fn a_look_that_breaks_is_told_and_the_next_one_still_runs() {
    let heard = Heard::default();
    serve(
        Cursor::new(looks(&["1", "2"])),
        heard.clone(),
        Duration::from_secs(30),
        |look, tell| {
            assert_ne!(look.id, "1", "broken on purpose");
            tell(json!({"re": look.id, "answer": {}}))
        },
    );
    let told = heard.lines();
    assert_eq!((code(&told[0]), &told[0]["re"]), ("failed", &json!("1")));
    assert!(told[1]["answer"].is_object());
}

#[test]
fn a_look_that_ran_out_of_time_is_never_complete() {
    assert!(complete(&[], false));
    assert!(!complete(&[], true));
}
