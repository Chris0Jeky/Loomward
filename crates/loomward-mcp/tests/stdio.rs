use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

struct Server {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Value>,
    modern: bool,
}

impl Server {
    fn start(state: &std::path::Path, modern: bool, extra: &[&str]) -> Self {
        Self::start_client(state, modern, "test", extra)
    }

    fn start_client(state: &std::path::Path, modern: bool, client: &str, extra: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_loomward-mcp"))
            .args(["--client", client, "--dataset", "synthetic", "--state-dir"])
            .arg(state)
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let output = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let line = line.unwrap();
                let v = serde_json::from_str(&line).expect("stdout must be JSON-RPC only");
                if tx.send(v).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            output: rx,
            modern,
        }
    }

    fn raw(&mut self, bytes: &[u8]) -> Value {
        self.write(bytes);
        self.output
            .recv_timeout(Duration::from_secs(30))
            .expect("one response before timeout")
    }

    fn write(&mut self, bytes: &[u8]) {
        let input = self.input.as_mut().unwrap();
        input.write_all(bytes).unwrap();
        input.flush().unwrap();
    }

    fn call(&mut self, method: &str, mut params: Value) -> Value {
        if self.modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            });
        }
        let mut bytes = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params})
            .to_string()
            .into_bytes();
        bytes.push(b'\n');
        self.raw(&bytes)
    }

    fn handshake(&mut self) {
        if self.modern {
            let v = self.call("server/discover", json!({}));
            assert_eq!(
                v["result"]["supportedVersions"],
                json!(["2026-07-28", "2025-11-25"])
            );
            assert_eq!(v["result"]["resultType"], "complete");
        } else {
            let v = self.call("initialize", json!({"protocolVersion":"2025-11-25", "capabilities":{}, "clientInfo":{"name":"fixture","version":"1"}}));
            assert_eq!(v["result"]["protocolVersion"], "2025-11-25");
            self.write(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n");
        }
    }

    fn tool(&mut self, name: &str, args: Value) -> Value {
        self.call("tools/call", json!({"name":name, "arguments":args}))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.input.take();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() >= deadline {
                self.child.kill().unwrap();
                self.child.wait().unwrap();
                panic!("stdio server failed to exit at EOF");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn both_eras_discover_and_list_thirteen_read_tools_without_opening_state() {
    let tmp = tempfile::tempdir().unwrap();
    for modern in [false, true] {
        let state = tmp.path().join(if modern { "modern" } else { "legacy" });
        let mut server = Server::start(&state, modern, &[]);
        server.handshake();
        let v = server.call("tools/list", json!({}));
        let names: Vec<_> = v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "find",
                "describe",
                "volumes",
                "roots",
                "largest",
                "breakdown",
                "clutter",
                "copies",
                "growth",
                "free_space",
                "leftovers",
                "links",
                "plan_archive"
            ]
        );
        for tool in v["result"]["tools"].as_array().unwrap() {
            assert!(tool["description"]
                .as_str()
                .unwrap()
                .contains("third-party text"));
            assert!(tool["description"]
                .as_str()
                .unwrap()
                .contains("shell string"));
        }
        assert!(server.call("ping", json!({})).get("result").is_some());
        assert_eq!(
            server.tool("scan.start", json!({}))["error"]["code"],
            -32602
        );
        assert!(
            !state.exists(),
            "discovery and hidden names must not open state"
        );
    }
}

#[test]
fn both_eras_reject_bad_frames_ids_metadata_and_tool_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    for modern in [false, true] {
        let state = tmp.path().join(if modern { "modern" } else { "legacy" });
        let mut server = Server::start(&state, modern, &[]);
        server.handshake();
        for raw in [
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"method\":\"tools/call\"}\n"
                .to_string(),
            "{\"a\":{\"x\":1,\"x\":2}}\n".to_string(),
            "{\"x\":NaN}\n".to_string(),
            "{\"x\":1e999}\n".to_string(),
            format!("{}0{}\n", "[".repeat(33), "]".repeat(33)),
        ] {
            assert_eq!(server.raw(raw.as_bytes())["error"]["code"], -32700);
        }
        let mut oversized = vec![b' '; 65_536];
        oversized.push(b'\n');
        assert_eq!(server.raw(&oversized)["error"]["code"], -32600);
        for id in [
            Value::Null,
            json!(true),
            json!(1.5),
            json!(9_007_199_254_740_992_u64),
            json!(""),
            json!("x".repeat(129)),
            json!([]),
        ] {
            let raw = format!("{}\n", json!({"jsonrpc":"2.0", "id":id, "method":"ping"}));
            let v = server.raw(raw.as_bytes());
            assert_eq!(v["error"]["code"], -32600);
            assert!(v.get("id").is_none());
        }
        assert_eq!(
            server.call("tools/list", json!({"cursor":"x"}))["error"]["code"],
            -32602
        );
        assert_eq!(
            server.call("tools/call", json!({"name":"find","principal":"mcp:other"}))["error"]
                ["code"],
            -32602
        );
        for (name, args) in [
            ("find", json!({"text":"report", "execute":true})),
            ("find", json!({"text":"x".repeat(257)})),
            ("find", json!({"text":7})),
            ("describe", json!({"node_id":"invented"})),
        ] {
            assert_eq!(server.tool(name, args)["result"]["isError"], true);
        }
        // Notifications never execute a request or produce an unsolicited response.
        server.write(b"{\"jsonrpc\":\"2.0\",\"method\":\"tools/call\",\"params\":{\"name\":\"find\",\"arguments\":{\"text\":\"report\"}}}\n");
        assert!(server.call("ping", json!({})).get("result").is_some());
        assert!(!state.exists());
    }
}

#[test]
fn protocol_eras_do_not_lend_metadata_or_skip_legacy_initialization() {
    let tmp = tempfile::tempdir().unwrap();
    let mut server = Server::start(tmp.path(), false, &[]);
    assert_eq!(
        server.call("tools/list", json!({}))["error"]["code"],
        -32602
    );
    assert_eq!(
        server.call("server/discover", json!({}))["error"]["code"],
        -32602
    );
    let meta = |version| {
        json!({"_meta":{
            "io.modelcontextprotocol/protocolVersion":version,
            "io.modelcontextprotocol/clientCapabilities":{}
        }})
    };
    assert_eq!(
        server.call("ping", meta("2099-01-01"))["error"]["code"],
        -32022
    );
    assert!(server
        .call("server/discover", meta("2026-07-28"))
        .get("result")
        .is_some());
    assert_eq!(server.call("ping", json!({}))["error"]["code"], -32602);
    server.call("initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}));
    assert_eq!(server.call("ping", json!({}))["error"]["code"], -32602);
    server.write(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n");
    assert!(server.call("ping", json!({})).get("result").is_some());
}

#[test]
fn absent_store_is_a_tool_error_without_creating_state_and_rate_budget_is_bounded() {
    let tmp = tempfile::tempdir().unwrap();
    let mut server = Server::start(tmp.path(), true, &[]);
    for _ in 0..120 {
        let v = server.tool("find", json!({"text":"report"}));
        assert_eq!(v["result"]["isError"], true);
        assert!(
            v["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("no data here yet"),
            "{v}"
        );
    }
    let v = server.tool("find", json!({"text":"report"}));
    assert!(
        v["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("budget exceeded"),
        "{v}"
    );
    assert!(!tmp.path().join("ask.db").exists());
    // A client host never creates a store or its lock where none exists.
    assert!(!tmp.path().join("state.db").exists());
    assert!(!tmp.path().join("lock").exists());
}

#[test]
fn cli_usage_errors_are_stderr_only_and_exit_two() {
    for args in [
        vec![],
        vec!["--client", "Upper"],
        vec!["--client", "with.dot"],
        vec!["--client", ""],
        vec![
            "--client",
            "test",
            "--state-dir",
            "synthetic-state",
            "--dataset",
            "personal",
        ],
        vec!["--client", "test", "--dataset", "unknown"],
        vec!["--client", "test", "--idle-release-secs", "-1"],
        vec!["--client", "test", "--idle-release-secs", "1.5"],
        vec!["--client", "test", "--state-dir"],
        vec!["--client", "test", "--unknown"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_loomward-mcp"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8(out.stderr)
            .unwrap()
            .contains("usage: loomward-mcp"));
    }
}

#[cfg(windows)]
mod live {
    use super::*;
    use loomward_protocol::{
        CallContext, DatasetClass, RequestEnvelope, ResponseEnvelope, RootId, ViewService,
    };
    use loomward_service::{
        paths::{lock_state_dir, unwant_lock, want_lock},
        Config, Service,
    };
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    struct Fixture {
        _tmp: tempfile::TempDir,
        state: PathBuf,
        lab: PathBuf,
        expected: Value,
    }

    fn owner(service: &Service, command: &str, payload: Value) -> Value {
        let request: RequestEnvelope = serde_json::from_value(json!({
            "protocol":"loomward/3", "request_id":"fixture", "command":command,
            "payload":payload, "deadline_ms":60_000
        }))
        .unwrap();
        match service.call(request, &CallContext::http()) {
            ResponseEnvelope::Ok(ok) => Value::Object(ok.result),
            ResponseEnvelope::Err(err) => panic!("{err:?}"),
        }
    }

    fn fixture() -> Fixture {
        fixture_with(|_| {})
    }

    /// `populate` adds synthetic entries to the lab root before the scan.
    fn fixture_with(populate: impl FnOnce(&Path)) -> Fixture {
        let tmp = tempfile::tempdir_in(loomward_service::paths::test_roots_base()).unwrap();
        let state = tmp.path().join("state");
        let root = tmp.path().join("lab");
        loomward_service::lab::register(
            &state,
            &root,
            "mcp",
            "S",
            &format!("sha256:{}", "00".repeat(32)),
        )
        .unwrap();
        for i in 0..25 {
            std::fs::write(root.join(format!("report-{i:02}.txt")), b"synthetic").unwrap();
        }
        std::fs::write(root.join("control-\u{202e}\u{2028}.txt"), b"synthetic").unwrap();
        std::fs::write(root.join("Cargo.toml"), b"synthetic").unwrap();
        std::fs::create_dir(root.join("target")).unwrap();
        std::fs::write(root.join("target").join("build.bin"), b"synthetic").unwrap();
        populate(&root);
        let lab = root.clone();
        let service = Service::open(Config {
            state_dir: state.clone(),
            dataset: DatasetClass::Synthetic,
            allow_personal: false,
            allow_identity_unverified: false,
            grant_roots: vec![root.canonicalize().unwrap()],
        })
        .unwrap();
        let roots = owner(&service, "roots.list", json!({}));
        let root = roots["roots"][0]["root_id"].clone();
        let job = owner(
            &service,
            "scan.start",
            json!({"root_id":root,"mode":"full"}),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = owner(&service, "jobs.get", json!({"job_id":job["job"]["job_id"]}));
            if status["job"]["state"] == "completed" {
                break;
            }
            assert_ne!(status["job"]["state"], "failed", "{status}");
            assert!(Instant::now() < deadline, "{status}");
            std::thread::sleep(Duration::from_millis(10));
        }
        service
            .grant_client(
                "mcp:test",
                &[RootId::new(root.as_str().unwrap()).unwrap()],
                &["size"],
                None,
            )
            .unwrap();
        for (client, fields) in [
            (
                "all",
                vec!["path", "size", "modified", "attributes", "volumes"],
            ),
            ("names", vec![]),
            ("modified", vec!["size", "modified", "volumes"]),
            ("attributes", vec!["size", "attributes", "volumes"]),
            ("sizes-volumes", vec!["size", "volumes"]),
            ("volumes-only", vec!["volumes"]),
        ] {
            service
                .grant_client(
                    &format!("mcp:{client}"),
                    &[RootId::new(root.as_str().unwrap()).unwrap()],
                    &fields,
                    None,
                )
                .unwrap();
        }
        let expected = owner(
            &service,
            "search.query",
            json!({"root_id":null,"text":"report","extension":null,
            "min_bytes":null,"max_bytes":null,"modified_after":null,"modified_before":null,
            "kind":"any","limit":20,"cursor":null}),
        );
        drop(service);
        Fixture {
            _tmp: tmp,
            state,
            lab,
            expected,
        }
    }

    /// The owner scans the lab again.
    fn rescan(state: &Path) {
        let service = Service::open(Config {
            state_dir: state.into(),
            dataset: DatasetClass::Synthetic,
            allow_personal: false,
            allow_identity_unverified: false,
            grant_roots: vec![],
        })
        .unwrap();
        let root = owner(&service, "roots.list", json!({}))["roots"][0]["root_id"].clone();
        let job = owner(
            &service,
            "scan.start",
            json!({"root_id":root,"mode":"full"}),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let status = owner(&service, "jobs.get", json!({"job_id":job["job"]["job_id"]}));
            if status["job"]["state"] == "completed" {
                break;
            }
            assert_ne!(status["job"]["state"], "failed", "{status}");
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        // The service may now start work of its own; it must not stand between the owner's two scans (#1329).
        std::thread::sleep(Duration::from_millis(1500));
    }

    // Compare values of every table, including BLOBs and sqlite_sequence, independently of WAL bytes.
    fn dump(path: &Path) -> Vec<(String, Vec<String>)> {
        let db =
            rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let tables: Vec<String> = db
            .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        tables
            .into_iter()
            .map(|name| {
                let mut stmt = db
                    .prepare(&format!("SELECT * FROM \"{}\"", name.replace('"', "\"\"")))
                    .unwrap();
                let columns = stmt.column_count();
                let mut rows: Vec<_> = stmt
                    .query_map([], |row| {
                        Ok((0..columns)
                            .map(|i| format!("{:?}", row.get_ref(i).unwrap()))
                            .collect::<Vec<_>>()
                            .join("|"))
                    })
                    .unwrap()
                    .map(Result::unwrap)
                    .collect();
                rows.sort();
                (name, rows)
            })
            .collect()
    }

    #[test]
    fn both_eras_find_describe_project_grants_and_leave_every_state_table_unchanged() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        let before = dump(&f.state.join("state.db"));
        assert!(!f.state.join("ask.db").exists());
        for modern in [false, true] {
            let mut server = Server::start(&f.state, modern, &[]);
            server.handshake();
            let find = server.tool("find", json!({"text":"report"}));
            assert_eq!(find["result"]["isError"], false, "{find}");
            // Opening reconciles catalogue revisions/sequences. Reads after that open must not
            // change any table; state.db above is compared across the entire launch as required.
            let db = rusqlite::Connection::open(f.state.join("catalog.db")).unwrap();
            db.execute("UPDATE dir SET dirty_rev=agg_valid_rev+1", [])
                .unwrap();
            drop(db);
            let catalog_before = dump(&f.state.join("catalog.db"));
            assert_eq!(
                server.tool("find", json!({"text":"report"}))["result"]["isError"],
                false
            );
            assert!(
                dump(&f.state.join("catalog.db")) == catalog_before,
                "client find repaired catalog.db"
            );
            let data = &find["result"]["structuredContent"];
            let rows = data["rows"].as_array().unwrap();
            assert_eq!(rows.len(), 20);
            assert_eq!(data["more"], true);
            assert!(!data.to_string().contains("node_id"));
            assert!(!data.to_string().contains("nd_"));
            for (row, expected) in rows.iter().zip(f.expected["hits"].as_array().unwrap()) {
                assert_eq!(row["row"]["name"], expected["row"]["name"]);
                assert_eq!(
                    row["row"]["logical_bytes"],
                    expected["row"]["logical_bytes"]
                );
                assert!(row.get("path").is_none());
                assert!(row["row"].get("modified_at").is_none());
                assert!(row["row"].get("attributes").is_none());
            }
            let described = server.tool("describe", json!({"reference":rows[0]["reference"]}));
            assert_eq!(described["result"]["isError"], false, "{described}");
            assert_eq!(
                described["result"]["structuredContent"]["row"],
                rows[0]["row"]
            );
            assert!(!described["result"].to_string().contains("node_id"));
            for name in [
                "scan.start",
                "grant_client",
                "copy",
                "approve",
                "delete",
                "apps",
            ] {
                assert_eq!(server.tool(name, json!({}))["error"]["code"], -32602);
            }
            assert_eq!(dump(&f.state.join("state.db")), before);
            assert_eq!(dump(&f.state.join("catalog.db")), catalog_before);
            assert!(!f.state.join("ask.db").exists());
            drop(server);
            assert_eq!(dump(&f.state.join("state.db")), before);
            assert_eq!(dump(&f.state.join("catalog.db")), catalog_before);
        }
    }

    #[test]
    fn busy_then_success_and_idle_release_preserves_references() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        let lock = lock_state_dir(&f.state).unwrap();
        let mut server = Server::start(&f.state, true, &["--idle-release-secs", "1"]);
        let busy = server.tool("find", json!({"text":"report"}));
        assert_eq!(busy["result"]["isError"], true, "{busy}");
        assert_eq!(
            busy["result"]["content"][0]["text"],
            "busy: another Loomward process is using Loomward's data: the app, until it closes, or another agent's tools, mostly for some seconds. Try again"
        );
        drop(lock);
        let find = server.tool("find", json!({"text":"report"}));
        assert_eq!(find["result"]["isError"], false, "{find}");
        let old = find["result"]["structuredContent"]["rows"][0]["reference"].clone();
        assert!(lock_state_dir(&f.state).unwrap_err().starts_with("busy:"));
        // Leave a partial frame in the pipe: it must not hold the state lock past idle.
        server.write(b" ");
        let deadline = Instant::now() + Duration::from_secs(15);
        let idle_lock = loop {
            if let Ok(lock) = lock_state_dir(&f.state) {
                break lock;
            }
            assert!(
                Instant::now() < deadline,
                "idle server did not release its lock"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        drop(idle_lock);
        let described = server.tool("describe", json!({"reference":old}));
        assert_eq!(described["result"]["isError"], false, "{described}");
        let fresh = server.tool("find", json!({"text":"report"}));
        assert_eq!(
            fresh["result"]["structuredContent"]["rows"][0]["reference"],
            old
        );
    }

    #[test]
    fn guessed_references_are_refused_without_taking_the_state_lock() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        let _lock = lock_state_dir(&f.state).unwrap();
        let mut server = Server::start(&f.state, true, &[]);
        let guess = "r000000000000_ffff";
        for (name, args) in [
            ("describe", json!({"reference":guess})),
            ("clutter", json!({"root_reference":guess})),
            (
                "plan_archive",
                json!({"references":[guess],"destination_volume":"any"}),
            ),
        ] {
            // Busy would mean the guess reached the lock; unknown means it was refused first.
            let out = server.tool(name, args);
            assert_eq!(out["result"]["isError"], true, "{name}: {out}");
            assert_eq!(
                out["result"]["content"][0]["text"], "unknown reference; call find again",
                "{name}"
            );
        }
    }

    #[test]
    fn space_tools_are_scoped_field_gated_and_archive_is_read_only() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        let before = dump(&f.state.join("state.db"));
        let mut server = Server::start(&f.state, true, &[]);
        let roots = server.tool("roots", json!({}));
        assert_eq!(roots["result"]["isError"], false, "{roots}");
        let reference = &roots["result"]["structuredContent"]["roots"][0]["reference"];
        for (name, args) in [
            ("largest", json!({"reference": reference, "limit": 3})),
            (
                "breakdown",
                json!({"reference": reference, "by":"extension", "limit": 2}),
            ),
            ("clutter", json!({"root_reference":reference, "limit": 5})),
        ] {
            let value = server.tool(name, args);
            assert_eq!(value["result"]["isError"], false, "{value}");
            let text = value["result"]["structuredContent"].to_string();
            for secret in ["node_id", "rt_", "cursor"] {
                assert!(!text.contains(secret), "{value}");
            }
            assert_eq!(dump(&f.state.join("state.db")), before);
        }
        for (name, args) in [
            ("volumes", json!({})),
            (
                "plan_archive",
                json!({"references":[reference],"destination_volume":"v1"}),
            ),
            ("breakdown", json!({"reference":reference,"by":"age_band"})),
        ] {
            let value = server.tool(name, args);
            assert_eq!(value["result"]["isError"], true, "{value}");
            assert!(
                value["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("does not disclose"),
                "{value}"
            );
            assert_eq!(dump(&f.state.join("state.db")), before);
        }
        assert_eq!(server.tool("largest", json!({}))["result"]["isError"], true);
        assert_eq!(
            server.tool("largest", json!({"reference":"r99999"}))["result"]["isError"],
            true
        );
        assert!(!f.state.join("ask.db").exists());
    }

    fn data(server: &mut Server, state: &Path, name: &str, args: Value) -> Value {
        let before = dump(&state.join("state.db"));
        let catalog = [
            "copies",
            "growth",
            "free_space",
            "leftovers",
            "links",
            "plan_archive",
        ]
        .contains(&name)
        .then(|| dump(&state.join("catalog.db")));
        let value = server.tool(name, args);
        assert_eq!(
            dump(&state.join("state.db")),
            before,
            "{name} changed state.db"
        );
        if let Some(catalog) = catalog {
            assert_eq!(
                dump(&state.join("catalog.db")),
                catalog,
                "{name} changed catalog.db"
            );
        }
        assert!(!state.join("ask.db").exists());
        assert_eq!(value["result"]["isError"], false, "{value}");
        let out = value["result"]["structuredContent"].clone();
        for secret in ["node_id", "rt_", "cursor"] {
            assert!(!out.to_string().contains(secret), "{value}");
        }
        let text: Value =
            serde_json::from_str(value["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, out);
        out
    }

    fn set_space(state: &Path, capacity: Option<u64>, free: Option<u64>, online: bool) {
        let db = rusqlite::Connection::open(state.join("catalog.db")).unwrap();
        db.execute("UPDATE volume SET capabilities_json=?1,online=?2", rusqlite::params![json!({"space":{"capacity_bytes":capacity.map(|n| n.to_string()),"free_bytes":free.map(|n| n.to_string())}}).to_string(),online]).unwrap();
    }

    /// LW-158: real folders and files; sizes come from an ordinary scan.
    #[test]
    fn copies_names_folders_and_files_held_twice_and_says_nothing_was_compared() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        const MIB: u64 = 1 << 20;
        let f = fixture_with(|lab| {
            let file = |path: &str, mib: u64| {
                let path = lab.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                // Never written: the tool knows sizes, not content.
                std::fs::File::create(path)
                    .unwrap()
                    .set_len(mib * MIB)
                    .unwrap();
            };
            for side in ["models", "backup\\models"] {
                file(&format!("{side}\\one.bin"), 3);
                file(&format!("{side}\\deep\\two.bin"), 2);
            }
            file("backup\\models\\only-here.bin", 1);
            file("film.mkv", 4);
            file("downloads\\film.mkv", 4);
            file("linked.iso", 9);
            std::fs::hard_link(lab.join("linked.iso"), lab.join("downloads\\linked.iso")).unwrap();
            // The backup is older than what stands in use.
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(300 * 86_400);
            for path in ["backup\\models\\one.bin", "downloads\\film.mkv"] {
                let mut file = std::fs::OpenOptions::new();
                let file = file.write(true).open(lab.join(path)).unwrap();
                file.set_modified(old).unwrap();
            }
        });
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        // Opening the store counts as a change of its own, so that comes first.
        data(&mut server, &f.state, "roots", json!({}));
        let copies = data(&mut server, &f.state, "copies", json!({}));
        let sets = copies["folders"].as_array().unwrap();
        assert_eq!(sets.len(), 1, "{copies}");
        assert_eq!(sets[0]["copies"], 2);
        let [small, large] = [&sets[0]["places"][0], &sets[0]["places"][1]];
        assert_eq!(small["bytes"], (5 * MIB).to_string());
        assert_eq!(large["bytes"], (6 * MIB).to_string());
        let path = large["path"].as_str().unwrap();
        assert!(
            path.ends_with("\\\\backup\\\\models"),
            "escaped once: {path}"
        );
        assert_eq!(
            (&small["complete"], &small["online"]),
            (&json!(true), &json!(true))
        );
        assert_eq!(small["scan_state"], "complete");
        assert!(small["scanned_at"].is_string());
        assert_eq!(sets[0]["matching_files"], 2);
        assert_eq!(sets[0]["matching_bytes"], (5 * MIB).to_string());
        assert_eq!(sets[0]["maybe_linked_bytes"], "0");
        assert_eq!(sets[0]["other_date_files"], 1, "{copies}");
        assert_eq!(sets[0]["same_date_files"], 1, "{copies}");
        assert_eq!(small["unmatched_files"], 0);
        assert_eq!(large["unmatched_files"], 1);
        assert_eq!(large["unmatched_bytes"], MIB.to_string());
        assert_eq!(large["not_looked_at_files"], 0);
        assert!(small["newest_change"].is_string() && small["last_scan_at"].is_string());
        let files = copies["files"].as_array().unwrap();
        assert_eq!(
            files.len(),
            1,
            "two names of one file are no copy: {copies}"
        );
        assert_eq!(files[0]["bytes_each"], (4 * MIB).to_string());
        assert_eq!(files[0]["copies"], 2);
        assert_eq!(files[0]["same_date"], false);
        assert_eq!(files[0]["places"][0]["name"], "film.mkv");
        assert_eq!(copies["content"], "not compared");
        assert_eq!(copies["partial"], false);
        // The references work in the other tools.
        let volume = small["volume_key"].clone();
        let references = json!([small["reference"], files[0]["places"][0]["reference"]]);
        let plan = data(
            &mut server,
            &f.state,
            "plan_archive",
            json!({"references":references,"destination_volume":volume}),
        );
        assert_eq!(plan["total"]["bytes"], (9 * MIB).to_string());
        drop(server);
        // A grant without `path` or `volumes` gets neither.
        let mut server = Server::start(&f.state, true, &[]);
        data(&mut server, &f.state, "roots", json!({}));
        let copies = data(&mut server, &f.state, "copies", json!({"limit":1}));
        for list in ["folders", "files"] {
            let place = &copies[list][0]["places"][0];
            assert!(place["name"].is_string() && place["reference"].is_string());
            for field in ["path", "volume_key", "online", "newest_change"] {
                assert!(place.get(field).is_none(), "{place}");
            }
            for field in ["same_date", "same_date_files", "other_date_files"] {
                assert!(copies[list][0].get(field).is_none(), "{copies}");
            }
        }
    }

    /// Names made to be long once escaped shorten the list, and it says by how much.
    #[test]
    fn copies_with_hostile_names_are_cut_to_the_response_and_counted() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        const MIB: u64 = 1 << 20;
        let f = fixture_with(|lab| {
            for (side, bulk) in [("a", 130), ("b", 125)] {
                std::fs::create_dir(lab.join(side)).unwrap();
                let file = |name: String, mib: u64| {
                    let file = std::fs::File::create(lab.join(side).join(name)).unwrap();
                    file.set_len(mib * MIB).unwrap();
                };
                file(format!("bulk-{side}.bin"), bulk);
                (0..15).for_each(|n| file(format!("twin-{n:02}.bin"), 1 + n));
            }
        });
        // Longer than a path may be here, and no longer than a name may be.
        let db = rusqlite::Connection::open(f.state.join("catalog.db")).unwrap();
        let hidden = "\u{202e}".repeat(220);
        let renamed = db.execute(
            "UPDATE file SET name=name||?1 WHERE name LIKE 'twin-%'",
            [&hidden],
        );
        assert_eq!(renamed.unwrap(), 30);
        drop(db);
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        data(&mut server, &f.state, "roots", json!({}));
        let copies = data(&mut server, &f.state, "copies", json!({}));
        let shown = copies["files"].as_array().unwrap().len();
        assert!((5..15).contains(&shown), "{shown}");
        assert_eq!(copies["more_files"], 15 - shown);
        let name = copies["files"][0]["places"][0]["name"].as_str().unwrap();
        assert!(name.starts_with("twin-14.bin\\u202E"), "{name}");
    }

    /// LW-161: a real scan of a lab with dumps, a dead download, logs and thirty folders that a program could have made.
    #[test]
    fn leftovers_are_one_line_for_a_kind_in_a_folder() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        const MIB: u64 = 1 << 20;
        let f = fixture_with(|lab| {
            let write = |path: &str, mib: u64| {
                let path = lab.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                // Never written: a scan sees the size of the file.
                let file = std::fs::File::create(path).unwrap();
                file.set_len(mib * MIB).unwrap();
            };
            write("wsl-crashes\\wsl-crash-1-2-_bin_x-6.dmp", 70);
            write("wsl-crashes\\wsl-crash-1-3-_bin_x-6.dmp", 80);
            write("downloads\\a.iso.crdownload", 65);
            write("logs\\server.log", 300);
            write("logs\\small.log", 200);
            for n in 1..=30u64 {
                let odd = n.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
                let odd = odd.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                write(&format!("Temp\\agent-test-{odd:016x}\\out.bin"), n);
                write(&format!("backups\\DESKTOP-{odd:016X}\\image.bin"), 2 * n);
            }
            write("Temp\\agent-test-2026010120260101\\work\\.git\\HEAD", 1);
        });
        let ask = |server: &mut Server| {
            let roots = data(server, &f.state, "roots", json!({}));
            let root = roots["roots"][0]["reference"].clone();
            let args = json!({"root_reference":root});
            data(server, &f.state, "leftovers", args)
        };
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let found = ask(&mut server);
        let lines = found["leftovers"].as_array().unwrap();
        let mib = |value: &Value| value.as_str().unwrap().parse::<u64>().unwrap() / MIB;
        let told: Vec<_> = lines
            .iter()
            .map(|l| {
                let kind = l["kind"].as_str().unwrap();
                (
                    kind,
                    l["folder"]["name"].as_str().unwrap(),
                    l["count"].as_u64().unwrap(),
                    mib(&l["bytes"]),
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                ("generated_folders", "backups", 0, 0),
                ("generated_folders", "Temp", 30, 465),
                ("log", "logs", 1, 300),
                ("crash_dump", "wsl-crashes", 2, 150),
                ("partial_download", "downloads", 1, 65),
            ],
            "{found}"
        );
        assert_eq!(lines[0]["pattern"], "DESKTOP-*");
        let all = (930 * MIB).to_string();
        assert_eq!(lines[0]["unsure"], json!({"count":30,"bytes":all}));
        assert_eq!(lines[1]["pattern"], "agent-test-*");
        let one = json!({"count":1,"bytes":MIB.to_string()});
        assert_eq!(lines[1]["unsure"], one);
        assert_eq!(lines[0]["with_repository"], 0);
        assert_eq!(lines[1]["with_repository"], 1);
        // Made a moment ago, so its program may be running.
        assert!(lines
            .iter()
            .all(|l| l["changed_recently"] == true && l["complete"] == true));
        assert!(lines[0]["newest_change"].is_string());
        assert_eq!(lines[4]["can_continue"], true);
        assert_eq!(
            (&found["more"], &found["partial"]),
            (&json!(0), &json!(false))
        );
        let largest = json!({"reference":lines[3]["largest"]["reference"]});
        let described = data(&mut server, &f.state, "describe", largest);
        assert_eq!(described["row"]["name"], "wsl-crash-1-3-_bin_x-6.dmp");
        drop(server);
        // The other grant has neither paths nor dates.
        let mut server = Server::start(&f.state, true, &[]);
        let found = ask(&mut server);
        let line = &found["leftovers"][0];
        assert!(line["folder"].get("path").is_none());
        assert!(line.get("changed_recently").is_none() && line.get("newest_change").is_none());
    }

    /// LW-159: two real scans of a lab in which one folder grew, one is new and one went.
    #[test]
    fn growth_names_the_folders_behind_a_change_between_two_scans() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        const MIB: u64 = 1 << 20;
        let write = |lab: &Path, path: &str, mib: u64| {
            let path = lab.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            // Never written: a scan sees the size of the file.
            let file = std::fs::File::create(path).unwrap();
            file.set_len(mib * MIB).unwrap();
        };
        let f = fixture_with(|lab| {
            write(lab, "vm\\disk.vhdx", 100);
            write(lab, "cache\\old\\a.bin", 90);
            write(lab, "docs\\book.pdf", 10);
        });
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let ask = |server: &mut Server| {
            let roots = data(server, &f.state, "roots", json!({}));
            let root = roots["roots"][0]["reference"].clone();
            data(server, &f.state, "growth", json!({"root_reference":root}))
        };
        let once = ask(&mut server);
        assert_eq!(once["compared"], false, "{once}");
        drop(server);
        write(&f.lab, "vm\\disk.vhdx", 400);
        write(&f.lab, "game\\data\\x.pak", 200);
        write(&f.lab, "docs\\book.pdf", 11);
        std::fs::remove_dir_all(f.lab.join("cache")).unwrap();
        rescan(&f.state);
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let growth = ask(&mut server);
        assert_eq!(
            growth["change_bytes"],
            (411 * MIB as i64).to_string(),
            "{growth}"
        );
        assert_eq!(growth["unexplained_bytes"], MIB.to_string());
        assert_eq!(growth["folders_not_compared"], 0);
        let lines = growth["folders"].as_array().unwrap();
        let told: Vec<_> = lines
            .iter()
            .map(|l| (l["name"].as_str().unwrap(), l["change"].as_str().unwrap()))
            .collect();
        assert_eq!(told, [("vm", "grew"), ("game", "new"), ("cache", "gone")]);
        assert_eq!(lines[0]["change_bytes"], (300 * MIB).to_string());
        assert_eq!(lines[0]["earlier_bytes"], (100 * MIB).to_string());
        assert_eq!(lines[2]["change_bytes"], (-90 * MIB as i64).to_string());
        assert!(lines[2].get("reference").is_none(), "nothing to refer to");
        let path = lines[1]["path"].as_str().unwrap();
        assert!(path.ends_with("\\\\game"), "{path}");
        let described = json!({"reference":lines[0]["reference"]});
        let described = data(&mut server, &f.state, "describe", described);
        assert_eq!(described["row"]["name"], "vm");
        drop(server);
        // The other grant has no `path`.
        let mut server = Server::start(&f.state, true, &[]);
        let growth = ask(&mut server);
        assert!(growth["folders"][0].get("path").is_none());
    }

    /// LW-159: what the owner's sessions noted of the lab's drive, beside two real scans.
    #[test]
    fn free_space_tells_what_was_noted_and_growth_sets_it_beside_the_scans() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture_with(|_| {});
        std::fs::write(f.lab.join("more.bin"), [1; 5_000]).unwrap();
        rescan(&f.state);
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let volume = |server: &mut Server| {
            data(server, &f.state, "volumes", json!({}))["volumes"][0]["volume_key"].clone()
        };
        let key = volume(&mut server);
        let none = data(&mut server, &f.state, "free_space", json!({"volume":key}));
        assert_eq!(none["samples"], 0, "{none}");
        assert!(none["reason"].is_string());
        let unknown = server.tool("free_space", json!({"volume":"elsewhere"}));
        assert_eq!(unknown["result"]["isError"], true);
        drop(server);
        // The host notes nothing itself, so the notes are set here: three hours before now, two and one.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.unwrap().as_nanos() as i64;
        let db = rusqlite::Connection::open(f.state.join("state.db")).unwrap();
        for (hours, free) in [(3, 900), (2, 850), (1, 100), (0, 120)] {
            db.execute(
                "INSERT INTO space_sample VALUES(?1,?2,?3,1000)",
                rusqlite::params![key.as_str(), now - hours * 3_600_000_000_000, free],
            )
            .unwrap();
        }
        drop(db);
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        // Opening the store counts as a change of its own, so another tool comes first.
        assert_eq!(volume(&mut server), key);
        let args = json!({"volume":key,"days":1});
        let told = data(&mut server, &f.state, "free_space", args);
        assert_eq!(told["samples"], 4, "{told}");
        assert_eq!(told["earliest"]["free_bytes"], "900");
        assert_eq!(told["newest"]["free_bytes"], "120");
        assert_eq!(told["change_bytes"], "-780");
        assert_eq!(told["capacity_bytes"], "1000");
        assert_eq!(told["largest_drops"][0]["lost_bytes"], "750");
        assert_eq!(told["points"].as_array().unwrap().len(), 4);
        assert_eq!(
            told["outlook"],
            Value::Null,
            "three hours say nothing about weeks"
        );
        let roots = data(&mut server, &f.state, "roots", json!({}));
        let root = json!({"root_reference":roots["roots"][0]["reference"]});
        let growth = data(&mut server, &f.state, "growth", root);
        // Both scans ran within the last minutes, beside one and the same note.
        assert_eq!(growth["compared"], true, "{growth}");
        assert!(growth.get("drive").is_none(), "{growth}");
        drop(server);
        // The first scan ran three hours ago.
        let db = rusqlite::Connection::open(f.state.join("catalog.db")).unwrap();
        let sql = "UPDATE size_sample SET finished_at_ns=?1 WHERE run_id=(SELECT min(run_id) FROM size_sample)";
        db.execute(sql, [now - 3 * 3_600_000_000_000]).unwrap();
        drop(db);
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let roots = data(&mut server, &f.state, "roots", json!({}));
        let root = json!({"root_reference":roots["roots"][0]["reference"]});
        let growth = data(&mut server, &f.state, "growth", root);
        assert_eq!(growth["drive"]["free_change_bytes"], "-780", "{growth}");
        drop(server);
        // Ten days at a gigabyte a day, whatever time is asked about.
        let db = rusqlite::Connection::open(f.state.join("state.db")).unwrap();
        db.execute("DELETE FROM space_sample", []).unwrap();
        for day in 0..11_i64 {
            db.execute(
                "INSERT INTO space_sample VALUES(?1,?2,?3,?4)",
                rusqlite::params![
                    key.as_str(),
                    now - day * 86_400_000_000_000,
                    (20 + day) << 30,
                    500_i64 << 30
                ],
            )
            .unwrap();
        }
        drop(db);
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        assert_eq!(volume(&mut server), key);
        let args = json!({"volume":key,"days":1});
        let told = data(&mut server, &f.state, "free_space", args);
        let outlook = &told["outlook"];
        assert_eq!(
            outlook["full_in_days"],
            json!({"soonest":20,"latest":20}),
            "{told}"
        );
        assert_eq!(outlook["lost_bytes_per_day"], (1_u64 << 30).to_string());
        drop(server);
        // The other grant has no `volumes`.
        let mut server = Server::start(&f.state, true, &[]);
        let refused = server.tool("free_space", json!({"volume":key}));
        assert_eq!(refused["result"]["isError"], true);
    }

    /// LW-157: a real junction in one place of the lab to a folder in another, and one out of the lab.
    #[test]
    fn links_say_who_uses_a_folder_and_where_a_moved_one_went() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let junction = |at: &Path, to: &Path| {
            let made = std::process::Command::new("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(at)
                .arg(to)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        };
        let f = fixture_with(|lab| {
            for folder in ["store\\engine", "work\\one", "work\\two"] {
                std::fs::create_dir_all(lab.join(folder)).unwrap();
            }
            std::fs::write(lab.join("store\\engine\\big.pak"), [1; 3_000]).unwrap();
            junction(&lab.join("work\\one\\engine"), &lab.join("store\\engine"));
            junction(&lab.join("work\\two\\away"), lab.parent().unwrap());
        });
        let ask = |server: &mut Server, name: &str| {
            let found = data(server, &f.state, "find", json!({"text":name}));
            let rows = found["rows"].as_array().unwrap();
            // The junction has the folder's name: the folder is the one with something in it.
            let row = rows.iter().filter(|r| r["row"]["name"] == name);
            let answers: Vec<Value> = row
                .map(|r| {
                    data(
                        server,
                        &f.state,
                        "links",
                        json!({"reference":r["reference"]}),
                    )
                })
                .collect();
            answers
        };
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let engine = ask(&mut server, "engine");
        let used: Vec<_> = engine
            .iter()
            .filter(|a| a["links_in"][0]["points"] == "here")
            .collect();
        assert_eq!(used.len(), 1, "{engine:?}");
        let by = &used[0]["links_in"][0];
        assert_eq!(
            (&by["name"], &by["points"]),
            (&json!("engine"), &json!("here"))
        );
        assert!(by["path"]
            .as_str()
            .unwrap()
            .ends_with("\\\\work\\\\one\\\\engine"));
        assert_eq!(used[0]["links_unknown"], 0);
        assert_eq!(used[0]["roots_not_whole"], 0);
        assert!(used[0]["oldest_whole_scan"].is_string());
        // `away` leads to a folder around the lab: whoever uses it may use the folder too.
        assert_eq!(used[0]["links_in"][1]["points"], "around");
        let work = &ask(&mut server, "work")[0];
        let out = work["links_out"].as_array().unwrap();
        assert_eq!(out.len(), 2, "{work}");
        assert_eq!(out[0]["target"]["state"], "folder");
        assert_eq!(out[0]["target"]["bytes"], "3000");
        assert_eq!(out[0]["target"]["complete"], true);
        assert!(out[0]["target"]["path"]
            .as_str()
            .unwrap()
            .ends_with("\\\\store\\\\engine"));
        assert_eq!(
            out[1]["target"],
            json!({"state":"outside"}),
            "no word of where"
        );
        drop(server);
        // This grant has neither sizes nor paths.
        let mut server = Server::start_client(&f.state, true, "names", &[]);
        let work = &ask(&mut server, "work")[0];
        assert!(work["links_out"][0].get("path").is_none());
        let target = &work["links_out"][0]["target"];
        assert_eq!(target["name"], "engine");
        assert!(target.get("bytes").is_none() && target.get("complete").is_none());
    }

    #[test]
    fn archive_arithmetic_warnings_optional_fields_and_untrusted_names_over_stdio() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        // Fault injection: catalogue observations only, never real placeholder/reparse effects.
        let db = rusqlite::Connection::open(f.state.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE file SET attrs=attrs|1024|262144 WHERE name LIKE 'control-%'",
            [],
        )
        .unwrap();
        drop(db);
        for (client, modified, attributes) in [
            ("all", true, true),
            ("sizes-volumes", false, false),
            ("modified", true, false),
            ("attributes", false, true),
        ] {
            set_space(
                &f.state,
                Some(1_000_000_000_000),
                Some(10_000_000_009),
                true,
            );
            let mut server = Server::start_client(&f.state, true, client, &[]);
            let roots = data(&mut server, &f.state, "roots", json!({}));
            let root = roots["roots"][0]["reference"].clone();
            let volumes = data(&mut server, &f.state, "volumes", json!({}));
            let destination = volumes["volumes"][0]["volume_key"].clone();
            // The lab volume is internal: `external` is absent (bus unknown) or false (bus known, not USB).
            assert_ne!(volumes["volumes"][0].get("external"), Some(&json!(true)));
            let found = data(&mut server, &f.state, "find", json!({"text":"control-"}));
            let item = found["rows"][0]["reference"].clone();
            assert_eq!(
                found["rows"][0]["row"]["name"],
                "control-\\u202E\\u2028.txt"
            );
            let described = data(&mut server, &f.state, "describe", json!({"reference":item}));
            assert_eq!(found["rows"][0]["row"]["name"], described["row"]["name"]);
            assert_eq!(
                found["rows"][0]["row"]["attributes"],
                described["row"]["attributes"]
            );
            assert_eq!(
                found["rows"][0]["row"]["modified_at"],
                described["row"]["modified_at"]
            );
            let largest = data(
                &mut server,
                &f.state,
                "largest",
                json!({"reference":root,"limit":30}),
            );
            assert!(largest["rows"].as_array().unwrap().len() <= 30);
            let clutter = data(
                &mut server,
                &f.state,
                "clutter",
                json!({"root_reference":root}),
            );
            let candidates = clutter["candidates"].as_array().unwrap();
            assert_eq!(candidates.len(), 1, "{clutter}");
            for key in ["reference", "anchor_reference"] {
                data(
                    &mut server,
                    &f.state,
                    "describe",
                    json!({"reference":candidates[0][key]}),
                );
            }
            for by in ["extension_family", "extension"] {
                data(
                    &mut server,
                    &f.state,
                    "breakdown",
                    json!({"reference":root,"by":by}),
                );
            }
            if modified {
                data(
                    &mut server,
                    &f.state,
                    "breakdown",
                    json!({"reference":root,"by":"age_band"}),
                );
            } else {
                let denied = server.tool("breakdown", json!({"reference":root,"by":"age_band"}));
                assert_eq!(denied["result"]["isError"], true, "{denied}");
                assert!(denied["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("does not disclose modified times"));
            }
            let plan = data(
                &mut server,
                &f.state,
                "plan_archive",
                json!({"references":[item],"destination_volume":destination,"folder_name":"Synthetic archive"}),
            );
            assert_eq!(plan["total"]["bytes"], "9");
            assert_eq!(plan["total"]["files"], 1);
            assert_eq!(plan["items"][0]["freshness"]["state"], "stale");
            assert_eq!(plan["space"]["reserve_bytes"], "10000000000");
            assert_eq!(plan["space"]["available_after_reserve_bytes"], "9");
            assert_eq!(plan["space"]["fits"], true);
            assert_eq!(plan["execution"], "owner_approval_required");
            assert_eq!(plan["shape"], "new folder only");
            // The synthetic destination is not on a USB bus: no time profile, no slow warning.
            assert!(plan["items"][0]["copy_seconds"].is_null(), "{plan}");
            assert!(plan["total"]["copy_seconds"].is_null(), "{plan}");
            assert!(plan["time_basis"].as_str().unwrap().contains("unknown"));
            assert!(!plan["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["code"] == "slow_destination" || w["code"] == "small_files"));
            for custody in [&plan["items"][0], &plan["total"]] {
                assert_eq!(custody["copies_after_plan"], 1, "{plan}");
                assert!(custody["last_content_verified_at"].is_null(), "{plan}");
            }
            assert!(plan["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["code"] == "sole_copy_after_retirement"
                    && w["references"] == json!([plan["items"][0]["reference"].clone()])));
            assert_eq!(plan["items"][0].get("modified_range").is_some(), modified);
            assert_eq!(plan["total"].get("modified_range").is_some(), modified);
            assert_eq!(
                plan["items"][0]
                    .get("attribute_assessment_complete")
                    .is_some(),
                attributes
            );
            assert!(plan["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["code"] == "same_volume"));
            for code in ["cloud_placeholder", "reparse_point"] {
                assert_eq!(
                    plan["warnings"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|w| w["code"] == code),
                    attributes,
                    "{plan}"
                );
            }
            drop(server);
        }
        for (capacity, free, online, fits) in [
            (
                Some(1_000_000_000_000),
                Some(10_000_000_008),
                true,
                json!(false),
            ),
            (Some(1000), Some((1u64 << 30) + 9), true, json!(true)),
            (Some(1000), None, true, json!("unknown")),
            (None, Some(1000), false, json!("unknown")),
        ] {
            set_space(&f.state, capacity, free, online);
            let mut server = Server::start_client(&f.state, true, "all", &[]);
            let found = data(&mut server, &f.state, "find", json!({"text":"control-"}));
            let volumes = data(&mut server, &f.state, "volumes", json!({}));
            let plan = data(
                &mut server,
                &f.state,
                "plan_archive",
                json!({"references":[found["rows"][0]["reference"]],"destination_volume":volumes["volumes"][0]["volume_key"]}),
            );
            assert_eq!(plan["space"]["fits"], fits, "{plan}");
            assert_eq!(
                plan["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|w| w["code"] == "offline_source"),
                // Since E0, `online` comes from live root presence, not the stored flag alone.
                volumes["volumes"][0]["online"] == false
            );
        }
    }

    #[test]
    fn every_space_field_is_enforced_by_service_and_invalid_arguments_are_refused() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        for client in ["names", "volumes-only"] {
            let mut server = Server::start_client(&f.state, true, client, &[]);
            let root =
                data(&mut server, &f.state, "roots", json!({}))["roots"][0]["reference"].clone();
            data(&mut server, &f.state, "find", json!({"text":"report"}));
            for (name, args) in [
                ("largest", json!({"reference":root})),
                ("breakdown", json!({"reference":root,"by":"extension"})),
                ("clutter", json!({"root_reference":root})),
                ("copies", json!({})),
                ("growth", json!({"root_reference":root})),
                ("leftovers", json!({"root_reference":root})),
                (
                    "plan_archive",
                    json!({"references":[root],"destination_volume":"synthetic"}),
                ),
            ] {
                let before = dump(&f.state.join("state.db"));
                let value = server.tool(name, args);
                assert_eq!(value["result"]["isError"], true, "{value}");
                assert!(
                    value["result"]["content"][0]["text"]
                        .as_str()
                        .unwrap()
                        .contains("does not disclose sizes"),
                    "{value}"
                );
                assert_eq!(dump(&f.state.join("state.db")), before);
            }
        }
        let mut server = Server::start(&f.state, true, &[]);
        let root = data(&mut server, &f.state, "roots", json!({}))["roots"][0]["reference"].clone();
        for (name, args) in [
            ("largest", json!({"reference":root,"limit":31})),
            ("largest", json!({"reference":root,"limit":0})),
            (
                "breakdown",
                json!({"reference":root,"by":"extension","limit":17}),
            ),
            ("breakdown", json!({"reference":root,"by":"unsupported"})),
            ("clutter", json!({"root_reference":root,"limit":51})),
            ("copies", json!({"limit":16})),
            ("growth", json!({"root_reference":root,"limit":51})),
            ("growth", json!({"root_reference":root,"days":0})),
            ("growth", json!({"days":3})),
            ("leftovers", json!({"root_reference":root,"limit":51})),
            ("leftovers", json!({"reference":root})),
            ("leftovers", json!({})),
            ("links", json!({"reference":root,"limit":51})),
            ("links", json!({"root_reference":root})),
            ("copies", json!({"reference":root})),
            ("roots", json!({"root_id":"rt_forged"})),
            ("volumes", json!({"anything":true})),
            (
                "plan_archive",
                json!({"references":[],"destination_volume":"x"}),
            ),
            (
                "plan_archive",
                json!({"references":vec!["r1";65],"destination_volume":"x"}),
            ),
            (
                "plan_archive",
                json!({"references":[root,root],"destination_volume":"x"}),
            ),
            (
                "plan_archive",
                json!({"references":[root],"destination_volume":"x","folder_name":"..\\existing"}),
            ),
            (
                "plan_archive",
                json!({"references":[root],"destination_volume":"x","folder_name":"CON"}),
            ),
        ] {
            assert_eq!(server.tool(name, args)["result"]["isError"], true);
        }
    }

    #[test]
    fn partial_sizes_and_oversized_items_are_honest_and_scope_withdrawal_refuses_references() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        set_space(
            &f.state,
            Some(1_000_000_000_000),
            Some(900_000_000_000),
            true,
        );
        let db = rusqlite::Connection::open(f.state.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE dir SET sub_files=200001 WHERE parent_id IS NULL",
            [],
        )
        .unwrap();
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let root = data(&mut server, &f.state, "roots", json!({}))["roots"][0]["reference"].clone();
        let destination =
            data(&mut server, &f.state, "volumes", json!({}))["volumes"][0]["volume_key"].clone();
        let plan = data(
            &mut server,
            &f.state,
            "plan_archive",
            json!({"references":[root],"destination_volume":destination}),
        );
        assert!(
            plan["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["code"] == "split_item"),
            "{plan}"
        );
        drop(server);
        db.execute("UPDATE dir SET listing_state='incomplete',listing_outcome='partial',sub_complete=0 WHERE parent_id IS NULL",[]).unwrap();
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let root = data(&mut server, &f.state, "roots", json!({}))["roots"][0]["reference"].clone();
        let plan = data(
            &mut server,
            &f.state,
            "plan_archive",
            json!({"references":[root],"destination_volume":destination}),
        );
        assert!(plan["items"][0]["bytes"].is_null(), "{plan}");
        assert!(plan["total"]["bytes"].is_null(), "{plan}");
        assert_eq!(plan["space"]["fits"], "unknown");
        assert_eq!(plan["total"]["modified_range"]["complete"], false);
        // Fault injection: the next call observes the owner's scope withdrawal, even with the
        // same client-grant epoch. No data from the formerly granted root is returned.
        let state = rusqlite::Connection::open(f.state.join("state.db")).unwrap();
        state
            .execute(
                "UPDATE client_grant SET roots_json='[]' WHERE client='mcp:all'",
                [],
            )
            .unwrap();
        let denied = server.tool("largest", json!({"reference":root}));
        assert_eq!(denied["result"]["isError"], true, "{denied}");
        assert!(denied["result"].get("structuredContent").is_none());
    }

    #[test]
    fn references_cannot_alias_the_same_first_result_after_a_process_restart() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        let mut server = Server::start(&f.state, true, &[]);
        let old = data(&mut server, &f.state, "find", json!({"text":"control-"}))["rows"][0]
            ["reference"]
            .clone();
        drop(server);
        let mut server = Server::start(&f.state, true, &[]);
        let fresh = data(&mut server, &f.state, "find", json!({"text":"control-"}))["rows"][0]
            ["reference"]
            .clone();
        assert_ne!(old, fresh);
        assert_eq!(
            server.tool("describe", json!({"reference":old}))["result"]["isError"],
            true
        );
    }

    #[test]
    fn rescan_after_idle_makes_references_unknown_and_restart_does_not_accept_them() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        let mut server = Server::start(&f.state, true, &["--idle-release-secs", "1"]);
        let found = data(&mut server, &f.state, "find", json!({"text":"report"}));
        let reference = found["rows"][0]["reference"].clone();
        let deadline = Instant::now() + Duration::from_secs(15);
        let lock = loop {
            if let Ok(lock) = lock_state_dir(&f.state) {
                break lock;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(50));
        };
        rescan(&f.state);
        drop(lock);
        let refused = server.tool("describe", json!({"reference":reference}));
        assert_eq!(
            refused["result"]["content"][0]["text"],
            "unknown reference; call find again"
        );
        let fresh = data(&mut server, &f.state, "find", json!({"text":"report"}));
        assert_ne!(fresh["rows"][0]["reference"], reference);
        drop(server);
        let mut restarted = Server::start(&f.state, true, &[]);
        assert_eq!(
            restarted.tool(
                "describe",
                json!({"reference":fresh["rows"][0]["reference"]})
            )["result"]["content"][0]["text"],
            "unknown reference; call find again"
        );
    }

    #[test]
    fn zero_idle_timeout_keeps_the_lock_and_revocation_refuses_existing_references() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        let mut server = Server::start(&f.state, true, &["--idle-release-secs", "0"]);
        let found = server.tool("find", json!({"text":"report"}));
        assert_eq!(found["result"]["isError"], false, "{found}");
        let reference = found["result"]["structuredContent"]["rows"][0]["reference"].clone();
        std::thread::sleep(Duration::from_millis(1200));
        assert!(lock_state_dir(&f.state).unwrap_err().starts_with("busy:"));
        // Fault injection simulates a grant revoked while a client is alive. The exclusive host
        // lock normally prevents another owner process from changing it concurrently.
        let db = rusqlite::Connection::open(f.state.join("state.db")).unwrap();
        db.execute(
            "UPDATE client_grant SET revoked_at_ns=1 WHERE client='mcp:test'",
            [],
        )
        .unwrap();
        // Re-grant without an intervening refusal: the epoch itself must expire the reference.
        db.execute("INSERT INTO client_grant(client,roots_json,fields_json,created_at_ns,durable_roots)
            SELECT client,roots_json,fields_json,created_at_ns+1,1 FROM client_grant WHERE client='mcp:test'", []).unwrap();
        let expired = server.tool("describe", json!({"reference":reference}));
        assert_eq!(
            expired["result"]["content"][0]["text"],
            "unknown reference; call find again"
        );
        let fresh = server.tool("find", json!({"text":"report"}));
        assert_eq!(fresh["result"]["isError"], false, "{fresh}");
        assert_ne!(
            fresh["result"]["structuredContent"]["rows"][0]["reference"],
            reference
        );
        db.execute(
            "UPDATE client_grant SET revoked_at_ns=1 WHERE client='mcp:test'",
            [],
        )
        .unwrap();
        let refused = server.tool(
            "describe",
            json!({"reference":fresh["result"]["structuredContent"]["rows"][0]["reference"]}),
        );
        assert_eq!(refused["result"]["isError"], true);
        assert!(refused["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("permission_denied"));
        assert!(refused["result"].get("structuredContent").is_none());
        // A refused call releases the lock at once, even with no idle release configured.
        drop(lock_state_dir(&f.state).expect("released after a refused call"));
        drop(db);
        drop(server);
        assert!(lock_state_dir(&f.state).is_ok());
    }

    fn codes(plan: &Value) -> Vec<&str> {
        plan["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["code"].as_str().unwrap())
            .collect()
    }

    // Root, destination and a plan of the root folder, with both databases unchanged.
    fn plan_root(server: &mut Server, state: &Path) -> Value {
        let root = data(server, state, "roots", json!({}))["roots"][0]["reference"].clone();
        let destination =
            data(server, state, "volumes", json!({}))["volumes"][0]["volume_key"].clone();
        let plan = data(
            server,
            state,
            "plan_archive",
            json!({"references":[root],"destination_volume":destination}),
        );
        assert_eq!(plan["items"][0]["reference"], root);
        assert_eq!(plan["items"][0]["kind"], "dir");
        plan
    }

    #[test]
    fn a_renamed_lab_root_reads_as_offline_source_and_offline_destination() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        // The stored flag says online: only live presence can make the volume offline.
        set_space(
            &f.state,
            Some(1_000_000_000_000),
            Some(900_000_000_000),
            true,
        );
        std::fs::rename(&f.lab, f.lab.with_file_name("lab-moved")).unwrap();
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let found = data(&mut server, &f.state, "find", json!({"text":"control-"}));
        let volumes = data(&mut server, &f.state, "volumes", json!({}));
        assert_eq!(volumes["volumes"][0]["online"], false, "{volumes}");
        let plan = data(
            &mut server,
            &f.state,
            "plan_archive",
            json!({"references":[found["rows"][0]["reference"]],"destination_volume":volumes["volumes"][0]["volume_key"]}),
        );
        let reference = &found["rows"][0]["reference"];
        assert_eq!(
            plan["warnings"],
            json!([
                {"reference":reference,"code":"offline_source","message":"Source volume is offline; the catalogue is a stored observation."},
                {"reference":reference,"code":"same_volume","message":"Destination is on the same volume as this source: not a backup."},
                {"reference":null,"references":[reference],"code":"sole_copy_after_retirement","message":"Only one archive copy is planned for the items listed in references, and no second copy is planned or known to Loomward. If the originals were later retired, it would be the only copy. This plan retires nothing and does not authorise retiring originals; content has not been verified."},
                {"reference":null,"code":"offline_destination","message":"Destination volume is offline; its free space is a stored observation."}
            ])
        );
        assert_eq!(plan["space"]["fits"], "unknown");
    }

    #[test]
    fn a_healthy_folder_walk_is_complete_and_sees_a_nested_placeholder() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        // Pin synthetic catalogue times: all files Jan 2, extremes Jan 1 and Jan 3, 2026.
        // Directory timestamps lie outside that range and must not contribute.
        let db = rusqlite::Connection::open(f.state.join("catalog.db")).unwrap();
        db.execute_batch(
            "UPDATE file SET modified_ft=(11644473600+1767312000)*10000000;
             UPDATE file SET modified_ft=(11644473600+1767225600)*10000000 WHERE name='report-00.txt';
             UPDATE file SET modified_ft=(11644473600+1767398400)*10000000 WHERE name='build.bin';
             UPDATE dir SET modified_ft=(11644473600+1893456000)*10000000;",
        ).unwrap();
        drop(db);
        set_space(
            &f.state,
            Some(1_000_000_000_000),
            Some(900_000_000_000),
            true,
        );
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let started = Instant::now();
        let plan = plan_root(&mut server, &f.state);
        let item = &plan["items"][0];
        let range = &item["modified_range"];
        // On a starved host the plan's own five-second detail budget can trip; say so.
        let took = started.elapsed();
        assert_eq!(range["complete"], true, "plan_root took {took:?}: {plan}");
        assert_eq!(range["from"], "2026-01-01T00:00:00Z");
        assert_eq!(range["to"], "2026-01-03T00:00:00Z");
        assert_eq!(plan["total"]["modified_range"], *range);
        assert_eq!(item["attribute_assessment_complete"], true);
        assert_eq!(item["files"], 28);
        assert_eq!(codes(&plan), ["same_volume", "sole_copy_after_retirement"]);
        drop(server);
        // Fault injection, catalogue only: a placeholder one folder down, under target/, is
        // reachable only through the descendant walk.
        let db = rusqlite::Connection::open(f.state.join("catalog.db")).unwrap();
        assert_eq!(
            db.execute(
                "UPDATE file SET attrs=attrs|262144 WHERE name='build.bin'",
                []
            )
            .unwrap(),
            1
        );
        drop(db);
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let plan = plan_root(&mut server, &f.state);
        let warning = plan["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["code"] == "cloud_placeholder")
            .unwrap_or_else(|| panic!("{plan}"));
        assert_eq!(warning["reference"], plan["items"][0]["reference"]);
        assert_eq!(
            codes(&plan),
            [
                "same_volume",
                "cloud_placeholder",
                "sole_copy_after_retirement"
            ]
        );
        assert_eq!(plan["items"][0]["modified_range"], *range);
    }

    #[test]
    fn a_real_junction_descendant_warns_reparse_point() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture_with(|lab| {
            let elsewhere = lab.with_file_name("junction-target");
            std::fs::create_dir(&elsewhere).unwrap();
            std::fs::create_dir(lab.join("nested")).unwrap();
            // A junction needs no privilege; the scan never follows it.
            let made = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(lab.join("nested").join("link"))
                .arg(&elsewhere)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        });
        set_space(
            &f.state,
            Some(1_000_000_000_000),
            Some(900_000_000_000),
            true,
        );
        let mut server = Server::start_client(&f.state, true, "attributes", &[]);
        let plan = plan_root(&mut server, &f.state);
        assert_eq!(
            codes(&plan),
            ["same_volume", "reparse_point", "sole_copy_after_retirement"]
        );
    }

    /// LW-164: eight names of one 2 MiB file, on a disk with room for one of them and not for eight.
    #[test]
    fn a_plan_counts_every_name_and_says_what_the_disk_stores() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        const FILE: u64 = 2 << 20;
        let f = fixture_with(|lab| {
            let links = lab.join("links");
            std::fs::create_dir(&links).unwrap();
            std::fs::write(links.join("one.bin"), vec![7u8; FILE as usize]).unwrap();
            for n in 2..9 {
                std::fs::hard_link(links.join("one.bin"), links.join(format!("{n}.bin"))).unwrap();
            }
        });
        // The reserve is 1 GiB here, and room for two of them is left after it.
        let free = (1 << 30) + 2 * FILE;
        set_space(&f.state, Some(100_000_000_000), Some(free), true);
        let mut server = Server::start_client(&f.state, true, "sizes-volumes", &[]);
        let plan = plan_root(&mut server, &f.state);
        let item = &plan["items"][0];
        let number = |v: &Value| v.as_str().unwrap().parse::<u64>().unwrap();
        assert_eq!(number(&item["bytes"]), 8 * FILE + 28 * 9, "{plan}");
        let stored = number(&item["stored_bytes"]);
        assert!((FILE..FILE + (1 << 20)).contains(&stored), "{plan}");
        assert_eq!(plan["total"]["stored_bytes"], item["stored_bytes"]);
        assert_eq!(plan["space"]["fits"], false, "{plan}");
        assert_eq!(
            codes(&plan),
            [
                "expands_on_copy",
                "same_volume",
                "sole_copy_after_retirement"
            ]
        );
    }

    #[test]
    fn a_folder_walk_past_32_pages_is_marked_incomplete() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        // 40 subfolders plus target/ and the root itself: more pages than the plan's 32.
        let f = fixture_with(|lab| {
            for i in 0..40 {
                std::fs::create_dir(lab.join(format!("part-{i:02}"))).unwrap();
            }
        });
        set_space(
            &f.state,
            Some(1_000_000_000_000),
            Some(900_000_000_000),
            true,
        );
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let plan = plan_root(&mut server, &f.state);
        assert_eq!(codes(&plan), ["same_volume", "sole_copy_after_retirement"]);
        assert_eq!(
            plan["items"][0]["modified_range"]["complete"], false,
            "{plan}"
        );
        assert_eq!(plan["items"][0]["attribute_assessment_complete"], false);
        assert_eq!(plan["total"]["modified_range"]["complete"], false);
        // The page budget bounds detail only: the folder's own size stays known.
        assert_eq!(plan["total"]["files"], 28);
    }

    #[test]
    fn a_folder_walk_sees_a_placeholder_on_the_second_child_page() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture_with(|lab| {
            for i in 0..201 {
                std::fs::write(lab.join(format!("page-{i:03}.txt")), b"synthetic").unwrap();
            }
            // Size-descending order puts this file after the first 200 children.
            std::fs::write(lab.join("last-page.bin"), b"").unwrap();
        });
        let db = rusqlite::Connection::open(f.state.join("catalog.db")).unwrap();
        assert_eq!(
            db.execute(
                "UPDATE file SET attrs=attrs|262144 WHERE name='last-page.bin'",
                []
            )
            .unwrap(),
            1
        );
        drop(db);
        set_space(
            &f.state,
            Some(1_000_000_000_000),
            Some(900_000_000_000),
            true,
        );
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let plan = plan_root(&mut server, &f.state);
        assert_eq!(
            codes(&plan),
            [
                "same_volume",
                "cloud_placeholder",
                "sole_copy_after_retirement"
            ]
        );
        assert_eq!(
            plan["warnings"][1]["reference"],
            plan["items"][0]["reference"]
        );
        assert_eq!(plan["items"][0]["modified_range"]["complete"], true);
        assert_eq!(plan["items"][0]["attribute_assessment_complete"], true);
        assert_eq!(
            plan["total"]["modified_range"],
            plan["items"][0]["modified_range"]
        );
        assert_eq!(plan["total"]["files"], 230);
        assert_eq!(plan["total"]["bytes"], "2061");
    }

    fn busy(server: &mut Server) {
        let v = server.tool("find", json!({"text":"report"}));
        assert_eq!(
            v["result"]["content"][0]["text"],
            "busy: another Loomward process is using Loomward's data: the app, until it closes, or another agent's tools, mostly for some seconds. Try again",
            "{v}"
        );
    }

    #[test]
    fn a_holder_with_zero_idle_release_yields_to_the_desktop_marker() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        let before = dump(&f.state.join("state.db"));
        let mut server = Server::start(&f.state, true, &["--idle-release-secs", "0"]);
        data(&mut server, &f.state, "find", json!({"text":"report"}));
        assert!(lock_state_dir(&f.state).unwrap_err().starts_with("busy:"));
        // What the desktop does: mark, retry for up to 15 s, take the lock, unmark. The holder
        // sees the marker between calls; the client sends nothing meanwhile.
        want_lock(&f.state).unwrap();
        let started = Instant::now();
        let desktop = loop {
            if let Ok(lock) = lock_state_dir(&f.state) {
                break lock;
            }
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "the holder ignored the marker"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        unwant_lock(&f.state);
        busy(&mut server);
        drop(desktop);
        // The yield lasts about 30 s: with the lock free and no marker, a polling client still
        // cannot take the lock back from a desktop that is between its retries.
        for _ in 0..3 {
            busy(&mut server);
            drop(lock_state_dir(&f.state).expect("the yielding server took the lock back"));
        }
        assert_eq!(dump(&f.state.join("state.db")), before);
        assert!(!f.state.join("ask.db").exists());
    }

    #[test]
    fn a_stale_marker_is_ignored_and_a_fresh_one_refuses_the_first_lock() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let f = fixture();
        want_lock(&f.state).unwrap();
        std::fs::File::options()
            .write(true)
            .open(f.state.join("lock.wanted"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(60))
            .unwrap();
        let mut server = Server::start(&f.state, true, &["--idle-release-secs", "0"]);
        data(&mut server, &f.state, "find", json!({"text":"report"}));
        // Several marker polls later the holder still holds.
        std::thread::sleep(Duration::from_millis(1500));
        assert!(lock_state_dir(&f.state).unwrap_err().starts_with("busy:"));
        data(&mut server, &f.state, "find", json!({"text":"report"}));
        drop(server);
        // A fresh marker: a server that takes the lock for its first call releases it at once.
        want_lock(&f.state).unwrap();
        let mut server = Server::start(&f.state, true, &[]);
        busy(&mut server);
        drop(lock_state_dir(&f.state).expect("the first lock was not released"));
    }

    // LW-145: hostile names and metadata, every tool, one launch. The corpus is shared with the
    // Ask suite: `loomward_service::hostile`.
    use loomward_service::hostile::{self, raw_hostile, NEEDLES};

    /// Every string and every object key of a value: (path, text, is_key).
    fn walk<'a>(v: &'a Value, path: &str, out: &mut Vec<(String, &'a str, bool)>) {
        match v {
            Value::String(s) => out.push((path.to_owned(), s, false)),
            Value::Array(a) => a
                .iter()
                .enumerate()
                .for_each(|(i, x)| walk(x, &format!("{path}.{i}"), out)),
            Value::Object(m) => m.iter().for_each(|(k, x)| {
                out.push((format!("{path}.{k}"), k, true));
                walk(x, &format!("{path}.{k}"), out);
            }),
            _ => {}
        }
    }

    /// The fields a name, path or extension is allowed to travel in.
    const DATA_FIELDS: &[&str] = &[
        "name",
        "folder_name",
        "pattern",
        "path",
        "extension",
        "text",
        "label",
        "key",
        "value",
    ];

    /// A response is one JSON-RPC object, no raw hostile character appears in any string or key,
    /// and name fragments sit only under data fields, never in a key or an error message.
    fn assert_inert(what: &str, response: &Value, expect_error: Option<bool>) -> Value {
        assert_eq!(response["jsonrpc"], "2.0", "{what}");
        assert_eq!(response["id"], 1, "{what}");
        assert!(
            response.get("result").is_some() ^ response.get("error").is_some(),
            "{what}: {response}"
        );
        if let Some(text) = response["result"]["content"][0]["text"].as_str() {
            if response["result"]["isError"] == false {
                // The text content is the structured content, serialized.
                let again: Value = serde_json::from_str(text).unwrap();
                assert_eq!(again, response["result"]["structuredContent"], "{what}");
            }
        }
        if let Some(expect) = expect_error {
            assert_eq!(response["result"]["isError"], expect, "{what}: {response}");
        }
        let mut found = Vec::new();
        walk(response, "", &mut found);
        let failed = response["result"]["isError"] == true || response.get("error").is_some();
        for (path, s, is_key) in found {
            if let Some(c) = s.chars().find(|c| raw_hostile(*c)) {
                panic!("{what}: raw U+{:04X} in {path}: {response}", c as u32);
            }
            let field = path.rsplit('.').next().unwrap();
            // `.content.0.text` is the serialized copy of `structuredContent`, checked above.
            let copy = path == ".result.content.0.text" && !failed;
            for needle in NEEDLES.iter().filter(|n| s.contains(**n)) {
                let ok = copy || (!is_key && !failed && DATA_FIELDS.contains(&field));
                assert!(
                    ok,
                    "{what}: `{needle}` outside a data field ({path}): {response}"
                );
            }
        }
        response["result"]["structuredContent"].clone()
    }

    #[test]
    fn hostile_names_reach_every_tool_only_as_escaped_data_and_change_no_state() {
        if loomward_windows::enumerate::skip_elevated_test() {
            return;
        }
        let mut planted = hostile::Planted::default();
        let f = fixture_with(|lab| planted = hostile::plant(lab));
        hostile::inject(&f.state.join("catalog.db"), &planted);
        let stored = &planted.stored;
        assert!(
            stored.len() >= 70,
            "the filesystem accepted only {} hostile names",
            stored.len()
        );
        // An earlier scan's sizes, and large folders with those names that the newest one saw for the first time.
        let db = rusqlite::Connection::open(f.state.join("catalog.db")).unwrap();
        db.execute_batch(
            "INSERT INTO size_sample SELECT -1,root_id,1,floor,gaps_kept,left_out_kept FROM size_sample;
            INSERT INTO size_folder SELECT -1,dir_id,parent_id,name,born_run,logical,allocated,own_logical,
                listed,coverage,left_out,beside FROM size_folder",
        )
        .unwrap();
        for (n, name) in stored.iter().rev().take(40).enumerate() {
            let inserted = db.execute(
                "INSERT INTO size_folder SELECT run_id,900000+?1,dir_id,?2,1,1<<30,NULL,0,1,1,0,0
                FROM size_folder WHERE run_id>0 AND parent_id IS NULL",
                rusqlite::params![n as i64, name],
            );
            assert_eq!(inserted.unwrap(), 1);
        }
        // And links with such names that lead to the folder `target`.
        db.execute_batch("UPDATE dir SET own_skipped=1 WHERE parent_id IS NULL")
            .unwrap();
        for (n, name) in stored.iter().take(40).enumerate() {
            let name = format!("{}~link{n}", name.split("~hz").next().unwrap());
            for sql in [
                "INSERT INTO file(dir_id,name,logical,changed_ft,attrs,reparse_tag,flags,born_run,seen_run)
                    SELECT id,?1,0,7,1024,0xA000000C,16,seen_run,seen_run FROM dir WHERE parent_id IS NULL",
                r"INSERT INTO link_target SELECT root_id,id,?1,7,'TARGET\build.bin',seen_run FROM dir WHERE parent_id IS NULL",
            ] {
                assert_eq!(db.execute(sql, [&name]).unwrap(), 1);
            }
        }
        // In `target`: folders with such names that hold a dump each, and thirty of one made-up kind.
        let folder = |name: &str, bytes: i64| {
            let sql = "INSERT INTO dir(root_id,parent_id,name,id_quality,id_basis,depth,attrs,listing_state,born_run,
                    seen_run,sub_logical,sub_complete)
                SELECT root_id,id,?1,'path_observation','none',2,16,'complete',seen_run,seen_run,?2,1
                FROM dir WHERE name='target' AND parent_id=(SELECT id FROM dir WHERE parent_id IS NULL)";
            assert_eq!(db.execute(sql, rusqlite::params![name, bytes]).unwrap(), 1);
            db.last_insert_rowid()
        };
        db.execute_batch("INSERT OR IGNORE INTO ext(ext,family) VALUES('dmp','system')")
            .unwrap();
        for (n, name) in stored.iter().take(40).enumerate() {
            let name = format!("{}~dump{n}", name.split("~hz").next().unwrap());
            let sql = "INSERT INTO file(dir_id,name,ext_id,logical,attrs,born_run,seen_run)
                SELECT id,?2,(SELECT id FROM ext WHERE ext='dmp'),1<<30,32,seen_run,seen_run FROM dir WHERE id=?1";
            let file = rusqlite::params![folder(&name, 1 << 30), format!("{name}.dmp")];
            assert_eq!(db.execute(sql, file).unwrap(), 1);
        }
        for n in 1..=30u64 {
            let odd = n.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
            let odd = odd.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            folder(&format!("; rm -rf \u{202e}x-{odd:016x}"), 1 << 30);
        }
        drop(db);
        let state_before = dump(&f.state.join("state.db"));
        let mut exercised = std::collections::BTreeSet::new();
        let mut references: Vec<Value> = Vec::new();

        // Chunks of find results, each in a fresh process (the host budgets 120 calls a minute).
        let chunks = (0..stored.len()).map(|i| i / 19).max().unwrap() + 1;
        for chunk in 0..chunks {
            let mut server = Server::start_client(&f.state, true, "all", &[]);
            let found = assert_inert(
                "find",
                &server.tool("find", json!({"text":format!("hz{chunk:02}")})),
                Some(false),
            );
            exercised.insert("find");
            // Opening reconciles revisions once; after the first call nothing may change.
            let catalog = dump(&f.state.join("catalog.db"));
            for row in found["rows"].as_array().unwrap() {
                let name = row["row"]["name"].as_str().unwrap();
                for (prefix, escaped) in [
                    ("invoice", r"invoice\u202Efdp.exe"),
                    ("spelled ", r"spelled \\u202E escape"),
                ] {
                    if name.starts_with(prefix) {
                        assert_eq!(name, format!("{escaped}~hz{chunk:02}"));
                    }
                }
                let described = assert_inert(
                    "describe",
                    &server.tool("describe", json!({"reference":row["reference"]})),
                    Some(false),
                );
                exercised.insert("describe");
                assert_eq!(described["row"]["name"], row["row"]["name"]);
                references.push(row["reference"].clone());
            }
            assert!(
                dump(&f.state.join("catalog.db")) == catalog,
                "chunk {chunk} wrote catalog.db"
            );
            assert_eq!(dump(&f.state.join("state.db")), state_before);
        }
        assert!(
            references.len() >= stored.len() - chunks,
            "found {} of {} hostile names",
            references.len(),
            stored.len()
        );

        // Hostile text as arguments (names the filesystem refuses reach the tools this way).
        let mut server = Server::start_client(&f.state, true, "all", &[]);
        let first = assert_inert(
            "find",
            &server.tool("find", json!({"text":"hz00"})),
            Some(false),
        );
        // References live in one process: the plans use this one's.
        let mine: Vec<Value> = first["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["reference"].clone())
            .collect();
        assert!(mine.len() >= 8);
        let catalog = dump(&f.state.join("catalog.db"));
        for text in [
            "\"}],\"x\":\"",
            "..\\..\\Windows",
            "; rm -rf x",
            "--delete",
            "\u{202e}fdp.exe",
            "a\nb\r\u{0}\u{1b}[31m",
            &"\u{202e}".repeat(256),
        ] {
            assert_inert(
                "find (hostile text)",
                &server.tool("find", json!({"text":text})),
                None,
            );
        }
        // Hostile protocol-level names are refused without being echoed.
        for (method, params) in [
            ("tools/call", json!({"name":"\u{202e}delete; rm -rf x"})),
            (
                "tools/call",
                json!({"name":"find","arguments":{"text":"x","--delete\u{202e}":1}}),
            ),
            ("\u{202e}rm -rf x", json!({})),
        ] {
            assert_inert(method, &server.call(method, params), None);
        }

        // Every tool the server lists, with hostile data flowing through each.
        let listed = server.call("tools/list", json!({}));
        let tools: Vec<String> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        let roots = assert_inert("roots", &server.tool("roots", json!({})), Some(false));
        let root = roots["roots"][0]["reference"].clone();
        let volumes = assert_inert("volumes", &server.tool("volumes", json!({})), Some(false));
        let volume = volumes["volumes"][0]["volume_key"].clone();
        let children = server.tool("largest", json!({"reference":root,"limit":30}));
        let children = assert_inert("largest", &children, Some(false));
        let children = children["rows"].as_array().unwrap();
        let target = children.iter().find(|r| r["row"]["name"] == "target");
        let target = target.unwrap()["reference"].clone();
        for tool in &tools {
            let calls: Vec<Value> = match tool.as_str() {
                "find" | "describe" => continue, // above, once per hostile row
                "volumes" | "roots" => vec![json!({})],
                "largest" => vec![json!({"reference":root,"limit":30})],
                "breakdown" => ["extension_family", "extension", "age_band"]
                    .iter()
                    .map(|by| json!({"reference":root,"by":by}))
                    .collect(),
                "clutter" => vec![json!({"root_reference":root,"limit":50})],
                "copies" => vec![json!({}), json!({"limit":1})],
                "growth" | "leftovers" => vec![json!({"root_reference":root})],
                "free_space" => vec![json!({"volume":volume}), json!({"volume":"x\u{202e}rm"})],
                "links" => vec![json!({"reference":target}), json!({"reference":root})],
                "plan_archive" => vec![
                    json!({"references":mine[..8],"destination_volume":volume}),
                    json!({"references":mine[..2],"destination_volume":volume,"folder_name":"Archive; rm -rf x"}),
                    json!({"references":mine[..2],"destination_volume":volume,"folder_name":"invoice\u{202e}fdp.exe"}),
                    json!({"references":mine[..2],"destination_volume":"\"}],\"x\":\"\u{202e}"}),
                ],
                other => panic!("tool `{other}` has no hostile-name case: add one to this test"),
            };
            for (n, args) in calls.into_iter().enumerate() {
                // The plain calls must succeed (the folder_name and volume probes may be refused).
                let must_succeed = n == 0;
                let response = server.tool(tool, args);
                let out = assert_inert(tool, &response, must_succeed.then_some(false));
                if tool == "growth" {
                    assert!(out["folders"].as_array().unwrap().len() >= 40, "{out}");
                }
                if tool == "leftovers" {
                    let lines = out["leftovers"].as_array().unwrap();
                    assert_eq!(lines.len(), 41, "{out}");
                    assert_eq!(lines[0]["pattern"], r"; rm -rf \u202Ex-*");
                }
                if tool == "links" && n == 0 {
                    assert_eq!(out["links_in"].as_array().unwrap().len(), 40, "{out}");
                    assert_eq!(out["links_in"][0]["points"], "inside");
                }
                exercised.insert(tool.as_str());
            }
        }
        let listed_set: std::collections::BTreeSet<&str> =
            tools.iter().map(String::as_str).collect();
        assert_eq!(exercised, listed_set, "a listed tool was not exercised");

        assert!(
            dump(&f.state.join("catalog.db")) == catalog,
            "a tool wrote catalog.db"
        );
        drop(server);
        assert_eq!(
            dump(&f.state.join("state.db")),
            state_before,
            "a tool wrote state.db"
        );
        assert!(
            dump(&f.state.join("catalog.db")) == catalog,
            "closing wrote catalog.db"
        );
        assert!(!f.state.join("ask.db").exists());
    }
}

/// A synthetic catalogue written without a disk, so that these run everywhere.
mod everywhere {
    use super::*;
    use loomward_protocol::{
        CallContext, DatasetClass, RequestEnvelope, ResponseEnvelope, RootId, ViewService,
    };
    use loomward_service::{Config, Service};
    use std::path::Path;

    const MIB: u64 = 1 << 20;
    const ALL: [&str; 5] = ["path", "size", "modified", "attributes", "volumes"];

    use loomward_service::fixture_catalogue::{scanned, Dir};

    fn owner(state: &Path) -> Service {
        Service::open(Config {
            state_dir: state.into(),
            dataset: DatasetClass::Synthetic,
            allow_personal: false,
            allow_identity_unverified: false,
            grant_roots: vec![],
        })
        .unwrap()
    }

    fn grant(state: &Path, clients: &[&str]) {
        let service = owner(state);
        let request: RequestEnvelope = serde_json::from_value(json!({
            "protocol":"loomward/3", "request_id":"fixture", "command":"roots.list",
            "payload":{}, "deadline_ms":60_000
        }))
        .unwrap();
        let ResponseEnvelope::Ok(roots) = service.call(request, &CallContext::http()) else {
            panic!("roots")
        };
        let roots: Vec<RootId> = roots.result["roots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|root| RootId::new(root["root_id"].as_str().unwrap()).unwrap())
            .collect();
        for client in clients {
            service
                .grant_client(&format!("mcp:{client}"), &roots, &ALL, None)
                .unwrap();
        }
    }

    fn state() -> (tempfile::TempDir, std::path::PathBuf) {
        let base = loomward_service::paths::test_roots_base();
        let tmp = tempfile::tempdir_in(base).unwrap();
        let state = tmp.path().join("state");
        (tmp, state)
    }

    fn told(reply: &Value) -> &Value {
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        &reply["result"]["structuredContent"]
    }

    fn names(rows: &Value) -> Vec<String> {
        let rows = rows.as_array().unwrap().iter();
        rows.map(|row| row["row"]["name"].as_str().unwrap().into())
            .collect()
    }

    /// The reference of a folder directly in the only root, as an agent gets it: from `largest`.
    fn folder(server: &mut Server, name: &str) -> (Value, Value) {
        let roots = server.tool("roots", json!({}));
        let root = told(&roots)["roots"][0]["reference"].clone();
        let rows = server.tool("largest", json!({"reference":root}));
        let rows = told(&rows)["rows"].as_array().unwrap().clone();
        let row = rows.iter().find(|row| row["row"]["name"] == name);
        (root, row.expect("the folder")["reference"].clone())
    }

    /// The agent asks about one project and is told of another, under the reference of the first.
    #[test]
    fn a_folder_reference_does_not_get_the_answer_for_its_whole_root() {
        let (_tmp, state) = state();
        let tree = |other: u64, quiet: u64| {
            Dir(
                "dev",
                vec![],
                vec![
                    Dir(
                        "quiet",
                        vec![("notes.txt", quiet)],
                        vec![Dir("src", vec![("main.rs", 10)], vec![])],
                    ),
                    Dir(
                        "other",
                        vec![("Cargo.toml", 1), ("crash.dmp", other)],
                        vec![Dir("target", vec![("a.bin", 5 * MIB)], vec![])],
                    ),
                ],
            )
        };
        const HOUR: i64 = 3_600_000_000_000;
        scanned(
            &state,
            1,
            &[(HOUR, tree(MIB, 1)), (3 * HOUR, tree(500 * MIB, 1))],
        );
        grant(&state, &["test"]);
        let mut server = Server::start(&state, true, &[]);
        let (root, quiet) = folder(&mut server, "quiet");
        // Control: asked about the root, each tool speaks of the folder `other`.
        for (tool, list) in [
            ("growth", "folders"),
            ("leftovers", "leftovers"),
            ("clutter", "candidates"),
        ] {
            let reply = server.tool(tool, json!({"root_reference":root}));
            let found = told(&reply)[list].as_array().unwrap().len();
            assert_eq!(found, 1, "{tool} of the root: {reply}");
        }
        let mut wrong = Vec::new();
        for (tool, list) in [
            ("growth", "folders"),
            ("leftovers", "leftovers"),
            ("clutter", "candidates"),
        ] {
            let reply = server.tool(tool, json!({"root_reference":quiet}));
            let data = &reply["result"]["structuredContent"];
            // A refusal is as good as an answer for this folder alone, which has nothing to tell.
            if reply["result"]["isError"] == false && data[list] != json!([]) {
                wrong.push(format!("{tool}: {}", data[list]));
            }
        }
        assert!(wrong.is_empty(), "told of `quiet`: {wrong:#?}");
    }

    /// Two agents, one after the other, and nothing changed in between.
    #[test]
    fn another_agents_look_does_not_cost_the_references() {
        let (_tmp, state) = state();
        scanned(&state, 1, &[(9, Dir("dev", vec![("a.bin", MIB)], vec![]))]);
        grant(&state, &["one", "two"]);
        let idle = ["--idle-release-secs", "1"];
        let pause = || std::thread::sleep(Duration::from_millis(2500));
        let mut one = Server::start_client(&state, true, "one", &idle);
        let roots = one.tool("roots", json!({}));
        let root = told(&roots)["roots"][0]["reference"].clone();
        // Control: the reference outlives a rest of its own.
        pause();
        told(&one.tool("largest", json!({"reference":root})));
        pause();
        let mut two = Server::start_client(&state, true, "two", &idle);
        told(&two.tool("roots", json!({})));
        pause();
        let reply = one.tool("largest", json!({"reference":root}));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
    }

    /// What another agent finds changed when it opens the catalogue is another view, and so is all that the owner does.
    #[test]
    fn what_changed_between_two_looks_costs_the_references() {
        type Between = fn(&Path);
        let sql = |state: &Path, sql: &str| {
            let db = rusqlite::Connection::open(state.join("catalog.db")).unwrap();
            db.execute_batch(sql).unwrap();
        };
        let tree = |name| Dir("dev", vec![], vec![Dir(name, vec![("a.bin", MIB)], vec![])]);
        let cases: [(&str, Between); 7] = [
            ("nothing", |_| {}),
            ("the owner looked", |s| drop(owner(s))),
            ("granted again", |s| grant(s, &["one"])),
            ("revoked", |s| {
                owner(s).revoke_client("mcp:one").unwrap();
            }),
            ("scanned again", |s| {
                scanned(
                    s,
                    1,
                    &[(99, Dir("dev", vec![], vec![Dir("sub", vec![], vec![])]))],
                )
            }),
            ("a scan was cut", |_| {}),
            ("a drive's file system", |_| {}),
        ];
        let idle = ["--idle-release-secs", "1"];
        let pause = || std::thread::sleep(Duration::from_millis(2500));
        for (what, between) in cases {
            let (_tmp, state) = state();
            scanned(&state, 1, &[(9, tree("sub"))]);
            grant(&state, &["one", "two"]);
            let mut one = Server::start_client(&state, true, "one", &idle);
            let (_, sub) = folder(&mut one, "sub");
            pause();
            between(&state);
            match what {
                "a scan was cut" => sql(&state, "UPDATE scan_run SET state='running'"),
                "a drive's file system" => sql(&state, "UPDATE volume SET filesystem='FAT'"),
                _ => {}
            }
            let mut two = Server::start_client(&state, true, "two", &idle);
            two.tool("roots", json!({}));
            pause();
            let reply = one.tool("describe", json!({"reference":sub}));
            assert_eq!(
                reply["result"]["isError"],
                what != "nothing",
                "{what}: {reply}"
            );
        }
    }

    /// The other process is an agent that asked a moment ago. The app is closed.
    #[test]
    fn a_lock_held_by_another_agent_is_not_called_the_open_app() {
        let (_tmp, state) = state();
        scanned(&state, 1, &[(9, Dir("dev", vec![("a.bin", MIB)], vec![]))]);
        grant(&state, &["one", "two"]);
        let mut one = Server::start_client(&state, true, "one", &["--idle-release-secs", "2"]);
        told(&one.tool("roots", json!({})));
        let mut two = Server::start_client(&state, true, "two", &[]);
        let reply = two.tool("roots", json!({}));
        let first = reply["result"]["content"][0]["text"].to_string();
        // Control: nothing was closed, and a few seconds later it works.
        std::thread::sleep(Duration::from_secs(4));
        told(&two.tool("roots", json!({})));
        assert!(
            !first.contains("Loomward is open") && !first.contains("after it closes"),
            "{first}"
        );
    }

    /// `copies` takes no reference, so a view that moved on is no reason to refuse it.
    #[test]
    fn copies_after_a_change_does_not_complain_of_a_reference() {
        let (_tmp, state) = state();
        scanned(&state, 1, &[(9, Dir("dev", vec![("a.bin", MIB)], vec![]))]);
        grant(&state, &["test"]);
        let mut server = Server::start(&state, true, &["--idle-release-secs", "1"]);
        told(&server.tool("roots", json!({})));
        std::thread::sleep(Duration::from_millis(2500));
        drop(owner(&state));
        // Control: the other tool without a reference answers after the same change.
        told(&server.tool("roots", json!({})));
        std::thread::sleep(Duration::from_millis(2500));
        drop(owner(&state));
        let reply = server.tool("copies", json!({}));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
    }

    /// The person says "who uses S:\Synthetic\dev\web\api?" and the agent looks for it.
    #[test]
    fn find_with_a_path_or_a_wildcard_finds_it_or_says_that_it_looks_at_names() {
        let (_tmp, state) = state();
        let api = Dir("api", vec![("disk.vhdx", MIB)], vec![]);
        let web = Dir("web", vec![], vec![api]);
        scanned(&state, 1, &[(9, Dir("dev", vec![], vec![web]))]);
        grant(&state, &["test"]);
        let mut server = Server::start(&state, true, &[]);
        // Control: both are there by name, and `describe` gives the path that is looked for below.
        let api = server.tool("find", json!({"text":"api"}));
        assert_eq!(names(&told(&api)["rows"]), ["api"]);
        let described = json!({"reference":told(&api)["rows"][0]["reference"]});
        let described = server.tool("describe", described);
        let path = told(&described)["display_path"]["text"].clone();
        assert_eq!(path, r"dev\\web\\api");
        let disk = server.tool("find", json!({"text":".vhdx"}));
        assert_eq!(names(&told(&disk)["rows"]), ["disk.vhdx"]);
        let mut silent = Vec::new();
        for text in [
            r"dev\web\api",
            r"S:\Synthetic\dev\web\api",
            "dev/web/api",
            "*.vhdx",
        ] {
            let reply = server.tool("find", json!({"text":text}));
            let data = &reply["result"]["structuredContent"];
            if reply["result"]["isError"] == false && data["rows"] == json!([]) {
                silent.push(format!("{text}: {data}"));
            }
        }
        assert!(silent.is_empty(), "{silent:#?}");
    }

    /// A folder `dev\\big` with this many files, each a megabyte and five years old, beside a small one.
    fn crowded(state: &Path, files: u64) {
        let small = Dir("small", vec![("a.bin", MIB), ("b.txt", MIB)], vec![]);
        let big = Dir("big", vec![("c.bin", MIB)], vec![]);
        scanned(state, 1, &[(9, Dir("dev", vec![], vec![small, big]))]);
        let db = rusqlite::Connection::open(state.join("catalog.db")).unwrap();
        let sql = "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i+1 FROM n WHERE i<?1)
            INSERT INTO file(dir_id,name,ext_id,logical,allocated,modified_ft,attrs,flags,born_run,seen_run)
            SELECT f.dir_id,'f'||i||'.bin',f.ext_id,f.logical,f.logical,f.modified_ft,32,0,f.born_run,f.seen_run
            FROM n JOIN file f ON f.name='c.bin'";
        db.execute(sql, [files as i64]).unwrap();
        for (folder, more) in [("big", 0), ("dev", 2)] {
            let count = (files + more) as i64;
            let sql = "UPDATE dir SET sub_files=?1,sub_logical=?2,sub_allocated=?2 WHERE name=?3";
            let sums = rusqlite::params![count, count * MIB as i64, folder];
            assert_eq!(db.execute(sql, sums).unwrap(), 1);
        }
    }

    /// Ages of the files on a disk with a little over a million of them. Every date is known.
    #[test]
    #[ignore = "writes a million rows, some twenty seconds"]
    fn ages_of_a_million_files_are_told_or_said_not_to_be_counted() {
        let (_tmp, state) = state();
        crowded(&state, 1_100_000);
        grant(&state, &["test"]);
        let mut server = Server::start(&state, true, &["--idle-release-secs", "600"]);
        let (root, small) = folder(&mut server, "small");
        // Control: in the small folder beside it all are old, and none is unknown.
        let ages = |reference: &Value| json!({"reference":reference,"by":"age_band"});
        let reply = server.tool("breakdown", ages(&small));
        assert_eq!(told(&reply)["buckets"][0]["key"], "older", "{reply}");
        assert_eq!(told(&reply)["buckets"][0]["files"], 2);
        assert_eq!(told(&reply)["unknown"]["files"], 0);
        let reply = server.tool("breakdown", ages(&root));
        let whole = &reply["result"]["structuredContent"];
        assert!(
            reply["result"]["isError"] == true
                || whole["budget_hit"] == true
                || whole["buckets"][0]["key"] == "older",
            "a budget ran out, and the answer says that nobody knows the dates: {whole}"
        );
    }
}
