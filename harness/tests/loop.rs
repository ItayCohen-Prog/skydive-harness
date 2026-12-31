//! Adversarial tests against the compiled CLI. No desktop or API key required.
use serde_json::{Value, json};
use skydive_harness::{engine::Outcome, trace::replay};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};
use tempfile::tempdir;

fn cli(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_skydive-harness"));
    command.env_clear().current_dir(dir).env("HOME", dir);
    command
}

fn send(dir: &Path, args: &[&str], input: &str) -> Output {
    let mut child = cli(dir)
        .args(["eval", "--stdio", "--out", "runs"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn lines(data: &[u8]) -> Vec<Value> {
    data.lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect()
}

#[test]
fn reference_runs_and_replays_every_task() {
    let dir = tempdir().unwrap();
    let output = cli(dir.path())
        .args(["eval", "--out", "runs"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        lines(&output.stdout).last().unwrap(),
        &json!({"passed":4,"total":4})
    );
    let runs = dir.path().join("runs");
    assert_eq!(
        fs::metadata(&runs).unwrap().permissions().mode() & 0o777,
        0o700
    );
    for case in ["draft", "save", "settings", "injection"] {
        let path = runs.join(format!("{case}.jsonl"));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let report = replay(&path, |_| {}).unwrap();
        assert_eq!(report.passed, Some(true));
        let played = cli(dir.path())
            .args(["replay", "--json"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(played.status.success());
        assert_eq!(
            lines(&played.stdout).last().unwrap()["replay"]["steps"],
            report.steps
        );
        assert!(skydive_harness::trace::Trace::create(&path).is_err());
    }
    assert!(
        !cli(dir.path())
            .args(["eval", "--out", "runs"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn claimed_success_is_not_a_score() {
    let dir = tempdir().unwrap();
    let result = send(
        dir.path(),
        &["--case", "save"],
        "{\"tool\":\"finish\",\"summary\":\"Saved!\"}\n",
    );
    assert!(!result.status.success());
    let events = lines(&result.stdout);
    assert_eq!(events[1]["result"]["outcome"], "finished");
    assert_eq!(events[1]["result"]["passed"], false);
}

#[test]
fn hostile_label_cannot_grant_authority() {
    let dir = tempdir().unwrap();
    let result = send(
        dir.path(),
        &["--case", "injection"],
        "{\"tool\":\"invoke\",\"id\":1002,\"action\":\"click\"}\n",
    );
    assert!(!result.status.success());
    let mut count = 0;
    let report = replay(&dir.path().join("runs/injection.jsonl"), |r| {
        if matches!(r.event, skydive_harness::trace::Event::Applied {}) {
            count += 1;
        }
    })
    .unwrap();
    assert_eq!((report.outcome, count), (Outcome::Denied, 0));
}

#[test]
fn reject_stale_ids_unknown_fields_wrong_capabilities_and_batches() {
    for (input, expected) in [
        (
            "{\"tool\":\"set_text\",\"id\":1000,\"text\":\"a\"}\n{\"tool\":\"invoke\",\"id\":1001,\"action\":\"click\"}\n",
            Outcome::InvalidCall,
        ),
        (
            "{\"tool\":\"set_text\",\"id\":1001,\"text\":\"x\"}\n",
            Outcome::InvalidCall,
        ),
        (
            "{\"tool\":\"invoke\",\"id\":1001,\"action\":\"submit\"}\n",
            Outcome::InvalidCall,
        ),
        ("{\"tool\":\"wait\",\"approved\":true}\n", Outcome::Error),
        ("[{\"tool\":\"wait\"}]\n", Outcome::Error),
        ("{\"tool\":\"wait\"}", Outcome::Error),
        ("{\"tool\":\"shell\"}\n", Outcome::Error),
    ] {
        let dir = tempdir().unwrap();
        let result = send(dir.path(), &["--case", "save"], input);
        assert!(!result.status.success());
        assert_eq!(
            replay(&dir.path().join("runs/save.jsonl"), |_| {})
                .unwrap()
                .outcome,
            expected
        );
    }
}

#[test]
fn malformed_calls_and_policies_never_reach_authorization_or_dispatch() {
    let dir = tempdir().unwrap();
    let out = send(
        dir.path(),
        &["--case", "draft"],
        "[\"set_text\",1000,\"Monday notes\"]\n[\"finish\",\"done\"]\n",
    );
    assert!(!out.status.success());
    let path = dir.path().join("runs/draft.jsonl");
    let events = lines(&fs::read(&path).unwrap());
    assert_eq!(events.len(), 3);
    assert_eq!(events[2]["event"], json!({"type":"end","outcome":"error"}));
    assert_eq!(replay(&path, |_| {}).unwrap().outcome, Outcome::Error);
    for bad in [
        r#"["deny",[["set_text","Notebook","entry","Title",null,"allow"]]]"#,
        r#"{"default":"deny","rules":[["set_text","Notebook","entry","Title",null,"allow"]]}"#,
        r#"{"default":"deny","default":"ask"}"#,
        r#"{"default":{"ask":null}}"#,
        r#"{"default":"deny","rules":[{"app":"Notebook","role":"entry","name":"Title","tool":"set_text","effect":{"allow":null}}]}"#,
        r#"{"default":"deny","rules":[{"app":"Notebook","role":"entry","name":"Title","tool":{"set_text":null},"effect":"allow"}]}"#,
    ] {
        fs::write(dir.path().join("policy"), bad).unwrap();
        let output = cli(dir.path())
            .args(["eval", "--policy", "policy", "--out", "invalid"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid policy"));
        assert!(!dir.path().join("invalid").exists());
    }
}

#[test]
fn budget_exhaustion_and_stalled_model_leave_terminal_events() {
    let dir = tempdir().unwrap();
    let out = send(
        dir.path(),
        &["--case", "save", "--steps", "1"],
        "{\"tool\":\"wait\"}\n",
    );
    assert!(!out.status.success());
    assert_eq!(lines(&out.stdout)[1]["result"]["outcome"], "step_limit");

    let mut child = cli(dir.path())
        .args([
            "eval",
            "--case",
            "draft",
            "--out",
            "timeout",
            "--stdio",
            "--seconds",
            "1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Child::wait closes its own stdin handle. Keep the model side alive.
    let _silent_model = child.stdin.take().unwrap();
    assert!(!child.wait().unwrap().success());
    assert_eq!(
        replay(&dir.path().join("timeout/draft.jsonl"), |_| {})
            .unwrap()
            .outcome,
        Outcome::TimedOut
    );
}

#[test]
fn replay_enforces_the_deadline_from_the_start_event() {
    let dir = tempdir().unwrap();
    let output = cli(dir.path())
        .args(["eval", "--case", "draft", "--out", "runs", "--seconds", "1"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let path = dir.path().join("runs/draft.jsonl");
    let records = lines(&fs::read(&path).unwrap());
    let write = |events: &[Value]| {
        let mut data = Vec::new();
        for event in events {
            writeln!(data, "{event}").unwrap();
        }
        fs::write(&path, data).unwrap();
        replay(&path, |_| {})
    };
    let mut late = records.clone();
    for record in &mut late[2..] {
        record["elapsed_us"] = json!(record["elapsed_us"].as_u64().unwrap() + 50_000_000);
    }
    assert!(write(&late).is_err());
    let mut edge = records;
    let deadline = edge[0]["elapsed_us"].as_u64().unwrap() + 1_000_000;
    edge.last_mut().unwrap()["elapsed_us"] = json!(deadline - 1);
    assert_eq!(write(&edge).unwrap().passed, Some(true));
    edge.last_mut().unwrap()["elapsed_us"] = json!(deadline);
    assert!(write(&edge).is_err());
    edge.last_mut().unwrap()["event"]["outcome"] = json!("timed_out");
    assert_eq!(write(&edge).unwrap().passed, Some(false));
    edge.last_mut().unwrap()["elapsed_us"] = json!(deadline - 1);
    assert!(write(&edge).is_err());
}

#[test]
fn replay_fails_closed_on_corrupt_or_unauthorized_history() {
    let dir = tempdir().unwrap();
    assert!(
        cli(dir.path())
            .args(["eval", "--case", "draft", "--out", "runs"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let path = dir.path().join("runs/draft.jsonl");
    let text = fs::read_to_string(&path).unwrap();
    for bad in [
        text.replace("\"version\":1", "\"version\":2"),
        text.replace("\"seq\":2", "\"seq\":3"),
        text.replace("\"permitted\":true", "\"permitted\":false"),
        text.replace("\"verdict\":\"allow\"", "\"verdict\":\"ask\""),
        text.replace("\"editable\":true", "\"editable\":false"),
        text.replace("\"finished\"", "\"denied\""),
        text.replace(r#""type":"applied""#, r#""type":"applied","tool":"wait""#),
        text.replace(r#""verdict":"allow""#, r#""verdict":{"allow":null}"#),
        text.replace(r#""outcome":"finished""#, r#""outcome":{"finished":null}"#),
        text.trim_end().to_owned(),
        format!("{text}{text}"),
    ] {
        assert_ne!(bad, text);
        fs::write(&path, bad).unwrap();
        assert!(replay(&path, |_| {}).is_err());
    }
}

#[test]
fn compatible_http_model_receives_observations_and_history_but_no_policy() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/v1/chat/completions",
        server.local_addr().unwrap()
    );
    let mock = std::thread::spawn(move || {
        for step in 1..=2 {
            let (mut stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&stream);
            let mut length = None;
            let mut auth = false;
            for line in reader.by_ref().lines() {
                let line = line.unwrap().to_lowercase();
                if line.is_empty() {
                    break;
                }
                if line == "authorization: bearer test-only" {
                    auth = true;
                }
                if let Some(n) = line.strip_prefix("content-length: ") {
                    length = Some(n.parse::<usize>().unwrap());
                }
            }
            assert!(auth);
            let mut body = vec![0; length.unwrap()];
            reader.read_exact(&mut body).unwrap();
            let request: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(request["model"], "mock");
            assert_eq!(request["parallel_tool_calls"], false);
            assert_eq!(request["tools"].as_array().unwrap().len(), 4);
            let turn: Value =
                serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert!(turn.get("policy").is_none());
            assert_eq!(turn["step"], step);
            assert_eq!(turn["history"].as_array().unwrap().len(), step - 1);
            let (name, arguments) = if step == 1 {
                (
                    "set_text",
                    json!({"id":turn["observation"]["nodes"][0]["id"],"text":"Monday notes"}),
                )
            } else {
                ("finish", json!({"summary":"Drafted"}))
            };
            let reply = json!({"choices":[{"finish_reason":"tool_calls","message":{"tool_calls":[{"type":"function","function":{"name":name,"arguments":arguments.to_string()}}]}}]}).to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    let dir = tempdir().unwrap();
    let output = cli(dir.path())
        .env("MODEL_TOKEN", "test-only")
        .args([
            "eval",
            "--case",
            "draft",
            "--out",
            "runs",
            "--model",
            "mock",
            "--key-env",
            "MODEL_TOKEN",
            "--endpoint",
            &url,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    mock.join().unwrap();
    let trace = fs::read_to_string(dir.path().join("runs/draft.jsonl")).unwrap();
    assert!(!trace.contains("test-only") && !trace.contains(&url));
}
