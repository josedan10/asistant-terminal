//! One request to rookd on a fresh connection, for reads the UI makes now and then: plan
//! readings (R8) and timeline pages (R9).

use std::path::Path;

use rook_client::client::Client;
use serde_json::Value;

/// Call `method` on the daemon behind `socket`; the error is text for the UI.
pub fn call(socket: &Path, method: &str, params: Value) -> Result<Value, String> {
    let mut c = Client::connect_hello(socket).map_err(|e| e.to_string())?;
    c.call(method, params).map_err(|e| e.to_string())
}

/// The calls that answer an approval, in order. "Always allow" first writes the rule, so a
/// failed write leaves the request waiting rather than answering without the rule. Only an allow
/// can be "always"; a deny never touches the policy.
pub fn resolve_calls(
    id: &str,
    allow: bool,
    always_tool: Option<&str>,
) -> Vec<(&'static str, Value)> {
    let mut calls = Vec::new();
    if let (true, Some(tool)) = (allow, always_tool) {
        calls.push(("policy.allow", serde_json::json!({ "tool": tool })));
    }
    calls.push((
        "approvals.resolve",
        serde_json::json!({ "id": id, "allow": allow }),
    ));
    calls
}

/// Run `calls` in order on one connection; stops at the first error and returns the last result.
pub fn call_all(socket: &Path, calls: Vec<(&'static str, Value)>) -> Result<Value, String> {
    let mut c = Client::connect_hello(socket).map_err(|e| e.to_string())?;
    let mut last = Value::Null;
    for (method, params) in calls {
        last = c.call(method, params).map_err(|e| e.to_string())?;
    }
    Ok(last)
}

/// `sessions.stop` params: `force` is sent only when set.
pub fn stop_params(session_id: &str, force: bool) -> Value {
    let mut p = serde_json::json!({ "sessionId": session_id });
    if force {
        p["force"] = true.into();
    }
    p
}

/// What the launcher asks for.
#[derive(serde::Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Launch {
    pub adapter: String,
    pub prompt: String,
    pub dir: String,
    #[serde(default)]
    pub model: Option<String>,
    /// Give the agent its own git worktree of `dir` (created from `base`, default HEAD).
    #[serde(default)]
    pub worktree: bool,
    #[serde(default)]
    pub base: Option<String>,
    /// Keep the session open between turns, so it can be replied to (Claude Code only).
    #[serde(default)]
    pub conversation: bool,
    /// Assisted mode: a shell of the person's own beside the agent, which only reads, explains and
    /// suggests. Goes with a conversation.
    #[serde(default)]
    pub assisted: bool,
    /// Pasted images (base64). They are saved in the session's folder and named in the prompt.
    #[serde(default)]
    pub images: Vec<String>,
    /// Claude Code only: `false` leaves the `Co-Authored-By` trailer out of its commits.
    #[serde(default)]
    pub coauthor: Option<bool>,
}

/// `sessions.start` params for a launch running in `cwd`; `prompt` is the text sent to the agent.
pub fn start_params(l: &Launch, cwd: &str, prompt: &str) -> Value {
    let task: String = prompt
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(80)
        .collect();
    let mut p = serde_json::json!({
        "adapter": l.adapter, "prompt": prompt, "cwd": cwd, "task": task,
    });
    if let Some(m) = l.model.as_ref().filter(|m| !m.is_empty()) {
        p["model"] = m.clone().into();
    }
    if l.conversation {
        p["conversation"] = true.into();
    }
    // Assisted needs the session to stay open: the daemon refuses it otherwise.
    if l.assisted && l.conversation {
        p["assisted"] = true.into();
    }
    // Codex may edit the folder it runs in, as Claude Code may (under its permission settings).
    // Without this it would start read-only. Assisted mode still pins it to read-only.
    if l.adapter == "codex" {
        p["sandbox"] = "workspace-write".into();
    }
    if let Some(coauthor) = l.coauthor {
        p["coauthor"] = coauthor.into();
    }
    p
}

/// Start an agent, in a fresh worktree when asked. If the start fails after the worktree was
/// made, the worktree is removed again so a failed launch leaves nothing behind. Returns
/// `{sessionId, worktreeId?}`.
pub fn launch(socket: &Path, l: &Launch) -> Result<Value, String> {
    let mut c = Client::connect_hello(socket).map_err(|e| e.to_string())?;
    let mut cwd = l.dir.clone();
    let mut worktree_id: Option<String> = None;
    if l.worktree {
        let mut params = serde_json::json!({ "repo": l.dir });
        if let Some(b) = l.base.as_ref().filter(|b| !b.is_empty()) {
            params["base"] = b.clone().into();
        }
        let made = c
            .call("worktrees.create", params)
            .map_err(|e| e.to_string())?;
        cwd = made["path"].as_str().ok_or("no worktree path")?.to_string();
        worktree_id = made["id"].as_str().map(String::from);
    }
    // The images go into the folder the agent really runs in, so after the worktree exists.
    let prompt = match crate::images::save(Path::new(&cwd), &l.images) {
        Ok(paths) => crate::images::compose(&l.prompt, &paths),
        Err(e) => {
            if let Some(id) = worktree_id {
                let _ = c.call(
                    "worktrees.remove",
                    serde_json::json!({ "id": id, "force": true }),
                );
            }
            return Err(e);
        }
    };
    match c.call("sessions.start", start_params(l, &cwd, &prompt)) {
        Ok(r) => {
            let mut out = serde_json::json!({ "sessionId": r["sessionId"] });
            if let Some(id) = worktree_id {
                out["worktreeId"] = id.into();
            }
            Ok(out)
        }
        Err(e) => {
            if let Some(id) = worktree_id {
                let _ = c.call(
                    "worktrees.remove",
                    serde_json::json!({ "id": id, "force": true }),
                );
            }
            Err(e.to_string())
        }
    }
}

/// `sessions.terminal` params: only the folder. The daemon chooses the login shell.
pub fn terminal_params(cwd: &str) -> Value {
    serde_json::json!({ "cwd": cwd })
}

/// Start a login shell in `cwd`. Returns `{sessionId}`.
/// The daemon picks the program (`$SHELL` when it is an absolute executable, else `/bin/sh`);
/// this request cannot name one, so it is not blocked by the agent command rules.
pub fn terminal(socket: &Path, cwd: &str) -> Result<Value, String> {
    if !cwd.starts_with('/') {
        return Err("the project directory must be an absolute path".into());
    }
    let r = call(socket, "sessions.terminal", terminal_params(cwd))?;
    Ok(serde_json::json!({ "sessionId": r["sessionId"] }))
}

/// `events.page` params: only the fields the caller set.
pub fn page_params(session_id: &str, before_seq: Option<i64>, limit: Option<u32>) -> Value {
    let mut p = serde_json::json!({ "sessionId": session_id });
    if let Some(b) = before_seq {
        p["beforeSeq"] = b.into();
    }
    if let Some(l) = limit {
        p["limit"] = l.into();
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;

    #[test]
    fn calls_once_and_reports_errors() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (seen, requests) = mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut w = stream;
            for result in [
                json!({ "daemonVersion": "0.0.1", "protocolVersion": 1 }),
                json!({ "events": [], "nextBefore": null }),
            ] {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let req: Value = serde_json::from_str(&line).unwrap();
                seen.send(req.clone()).unwrap();
                writeln!(
                    w,
                    "{}",
                    json!({ "jsonrpc": "2.0", "id": req["id"], "result": result })
                )
                .unwrap();
            }
        });
        let page = call(&socket, "events.page", page_params("s1", Some(42), None)).unwrap();
        assert_eq!(page["nextBefore"], Value::Null);
        let req = requests.iter().nth(1).unwrap();
        assert_eq!(req["method"], "events.page");
        assert_eq!(req["params"], json!({ "sessionId": "s1", "beforeSeq": 42 }));
        assert!(call(&dir.path().join("missing.sock"), "usage.plans", Value::Null).is_err());
    }

    #[test]
    fn a_launch_asks_for_a_conversation_only_when_it_wants_one() {
        let mut l = Launch {
            adapter: "claude".into(),
            prompt: "hi".into(),
            dir: "/w".into(),
            model: None,
            worktree: false,
            base: None,
            conversation: false,
            assisted: false,
            images: Vec::new(),
            coauthor: None,
        };
        assert!(
            start_params(&l, "/w", &l.prompt)
                .get("conversation")
                .is_none()
        );
        l.conversation = true;
        assert_eq!(
            start_params(&l, "/w", &l.prompt)["conversation"],
            json!(true)
        );
        // The launcher's JSON may leave it out.
        let parsed: Launch =
            serde_json::from_value(json!({ "adapter": "codex", "prompt": "p", "dir": "/w" }))
                .unwrap();
        assert!(!parsed.conversation);
    }

    #[test]
    fn codex_may_edit_its_folder_and_other_agents_send_no_sandbox() {
        let mut l = launch_req(false);
        l.adapter = "codex".into();
        assert_eq!(
            start_params(&l, "/w", &l.prompt)["sandbox"],
            json!("workspace-write")
        );
        l.adapter = "claude".into();
        assert!(start_params(&l, "/w", &l.prompt).get("sandbox").is_none());
    }

    #[test]
    fn a_launch_asks_for_assisted_mode_only_with_a_conversation() {
        let mut l = launch_req(false);
        assert!(start_params(&l, "/w", &l.prompt).get("assisted").is_none());
        l.assisted = true;
        assert!(
            start_params(&l, "/w", &l.prompt).get("assisted").is_none(),
            "a single run cannot be assisted"
        );
        l.conversation = true;
        assert_eq!(start_params(&l, "/w", &l.prompt)["assisted"], json!(true));
        let parsed: Launch = serde_json::from_value(
            json!({ "adapter": "codex", "prompt": "p", "dir": "/w", "assisted": true }),
        )
        .unwrap();
        assert!(parsed.assisted);
    }

    #[test]
    fn coauthor_is_sent_only_when_the_launcher_decided_it() {
        let mut l = Launch {
            adapter: "claude".into(),
            prompt: "hi".into(),
            dir: "/w".into(),
            model: None,
            worktree: false,
            base: None,
            conversation: false,
            assisted: false,
            images: Vec::new(),
            coauthor: None,
        };
        assert!(start_params(&l, "/w", &l.prompt).get("coauthor").is_none());
        l.coauthor = Some(false);
        assert_eq!(start_params(&l, "/w", &l.prompt)["coauthor"], json!(false));
    }

    #[test]
    fn always_allow_writes_the_rule_before_answering() {
        let calls = resolve_calls("a1", true, Some("Edit"));
        let methods: Vec<_> = calls.iter().map(|c| c.0).collect();
        assert_eq!(methods, ["policy.allow", "approvals.resolve"]);
        assert_eq!(calls[0].1, json!({ "tool": "Edit" }));
        assert_eq!(calls[1].1, json!({ "id": "a1", "allow": true }));
    }

    #[test]
    fn deny_and_plain_allow_never_touch_the_policy() {
        assert_eq!(resolve_calls("a1", false, Some("Edit")).len(), 1);
        assert_eq!(resolve_calls("a1", true, None).len(), 1);
    }

    #[test]
    fn call_all_stops_at_the_first_error() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (seen, requests) = mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut w = stream;
            let replies = [
                json!({ "result": { "daemonVersion": "0.0.1", "protocolVersion": 1 } }),
                json!({ "error": { "code": -32603, "message": "disk full" } }),
            ];
            for reply in replies {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let req: Value = serde_json::from_str(&line).unwrap();
                seen.send(req["method"].as_str().unwrap().to_string())
                    .unwrap();
                let mut msg = json!({ "jsonrpc": "2.0", "id": req["id"] });
                msg.as_object_mut()
                    .unwrap()
                    .extend(reply.as_object().unwrap().clone());
                writeln!(w, "{msg}").unwrap();
            }
        });
        let err = call_all(&socket, resolve_calls("a1", true, Some("Edit"))).unwrap_err();
        assert!(err.contains("disk full"), "{err}");
        let methods: Vec<String> = requests.try_iter().collect();
        assert!(
            !methods.contains(&"approvals.resolve".to_string()),
            "{methods:?}"
        );
    }

    /// A daemon that answers each request in order from `replies` (hello first) and reports
    /// the methods and params it saw.
    fn script(socket: &Path, replies: Vec<Value>) -> mpsc::Receiver<(String, Value)> {
        let listener = UnixListener::bind(socket).unwrap();
        let (seen, requests) = mpsc::channel();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut w = stream;
            let mut all =
                vec![json!({ "result": { "daemonVersion": "0.0.1", "protocolVersion": 1 } })];
            all.extend(replies);
            for reply in all {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let req: Value = serde_json::from_str(&line).unwrap();
                seen.send((
                    req["method"].as_str().unwrap().into(),
                    req["params"].clone(),
                ))
                .unwrap();
                let mut msg = json!({ "jsonrpc": "2.0", "id": req["id"] });
                msg.as_object_mut()
                    .unwrap()
                    .extend(reply.as_object().unwrap().clone());
                writeln!(w, "{msg}").unwrap();
            }
        });
        requests
    }

    fn launch_req(worktree: bool) -> Launch {
        Launch {
            adapter: "claude".into(),
            prompt: "fix the bug\nmore detail".into(),
            dir: "/repo".into(),
            model: Some("claude-sonnet-5-5".into()),
            worktree,
            base: None,
            conversation: false,
            assisted: false,
            images: Vec::new(),
            coauthor: None,
        }
    }

    #[test]
    fn start_params_carry_a_short_task_and_only_a_set_model() {
        let p = start_params(&launch_req(false), "/repo", "fix the bug\nmore detail");
        assert_eq!(p["task"], "fix the bug");
        assert_eq!(p["cwd"], "/repo");
        assert_eq!(p["model"], "claude-sonnet-5-5");
        let mut l = launch_req(false);
        l.model = Some(String::new());
        assert!(start_params(&l, "/repo", &l.prompt).get("model").is_none());
    }

    #[test]
    fn launching_in_a_worktree_starts_the_session_there() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let seen = script(
            &socket,
            vec![
                json!({ "result": { "id": "w1", "path": "/home/worktrees/w1" } }),
                json!({ "result": { "sessionId": "s1" } }),
            ],
        );
        let out = launch(&socket, &launch_req(true)).unwrap();
        assert_eq!(out, json!({ "sessionId": "s1", "worktreeId": "w1" }));
        let calls: Vec<_> = seen.try_iter().collect();
        assert_eq!(calls[1].0, "worktrees.create");
        assert_eq!(calls[1].1, json!({ "repo": "/repo" }));
        assert_eq!(calls[2].0, "sessions.start");
        assert_eq!(calls[2].1["cwd"], "/home/worktrees/w1");
    }

    #[test]
    fn a_failed_start_removes_the_worktree_it_made() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let seen = script(
            &socket,
            vec![
                json!({ "result": { "id": "w1", "path": "/home/worktrees/w1" } }),
                json!({ "error": { "code": -32010, "message": "policy denied" } }),
                json!({ "result": { "ok": true } }),
            ],
        );
        let err = launch(&socket, &launch_req(true)).unwrap_err();
        assert!(err.contains("policy denied"), "{err}");
        let calls: Vec<_> = seen.try_iter().collect();
        let last = calls.last().unwrap();
        assert_eq!(last.0, "worktrees.remove");
        assert_eq!(last.1, json!({ "id": "w1", "force": true }));
    }

    #[test]
    fn launching_without_a_worktree_uses_the_directory_as_is() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let seen = script(&socket, vec![json!({ "result": { "sessionId": "s1" } })]);
        let out = launch(&socket, &launch_req(false)).unwrap();
        assert_eq!(out, json!({ "sessionId": "s1" }));
        let calls: Vec<_> = seen.try_iter().collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].1["cwd"], "/repo");
    }

    const PNG_B64: &str = "iVBORw0KGgowMDAw"; // the PNG signature and four bytes

    #[test]
    fn images_are_saved_in_the_worktree_and_named_in_the_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let tree = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let seen = script(
            &socket,
            vec![
                json!({ "result": { "id": "w1", "path": tree.path() } }),
                json!({ "result": { "sessionId": "s1" } }),
            ],
        );
        let mut l = launch_req(true);
        l.prompt = String::new();
        l.images = vec![PNG_B64.into()];
        launch(&socket, &l).unwrap();
        let calls: Vec<_> = seen.try_iter().collect();
        let prompt = calls[2].1["prompt"].as_str().unwrap();
        let saved: Vec<_> = std::fs::read_dir(tree.path().join(".rook/attachments"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "png"))
            .collect();
        assert_eq!(saved.len(), 1);
        let path = saved[0].canonicalize().unwrap();
        assert!(prompt.starts_with("Look at the attached images.\n\nRead these image files:\n"));
        assert!(
            prompt.ends_with(&format!("- {}", path.display())),
            "{prompt}"
        );
        // Nothing was written into the original repo directory.
        assert_eq!(calls[1].1, json!({ "repo": "/repo" }));
    }

    #[test]
    fn a_launch_without_images_sends_its_prompt_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let seen = script(&socket, vec![json!({ "result": { "sessionId": "s1" } })]);
        launch(&socket, &launch_req(false)).unwrap();
        let calls: Vec<_> = seen.try_iter().collect();
        assert_eq!(calls[1].1["prompt"], "fix the bug\nmore detail");
    }

    #[test]
    fn a_bad_image_removes_the_worktree_and_never_starts_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let tree = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let seen = script(
            &socket,
            vec![
                json!({ "result": { "id": "w1", "path": tree.path() } }),
                json!({ "result": { "ok": true } }),
            ],
        );
        let mut l = launch_req(true);
        l.images = vec!["bm90IGFuIGltYWdl".into()];
        assert!(launch(&socket, &l).is_err());
        let methods: Vec<_> = seen.try_iter().map(|c| c.0).collect();
        assert_eq!(
            methods,
            ["rook.hello", "worktrees.create", "worktrees.remove"]
        );
    }

    #[test]
    fn a_terminal_names_only_the_project_directory() {
        let p = terminal_params("/w");
        assert_eq!(p, json!({ "cwd": "/w" }));
        assert!(p.get("command").is_none() && p.get("agent").is_none());
    }

    #[test]
    fn a_terminal_needs_an_absolute_directory() {
        let err = terminal(Path::new("/nonexistent.sock"), "relative").unwrap_err();
        assert!(err.contains("absolute"));
    }

    #[test]
    fn stop_params_send_force_only_when_set() {
        assert_eq!(stop_params("s1", false), json!({ "sessionId": "s1" }));
        assert_eq!(
            stop_params("s1", true),
            json!({ "sessionId": "s1", "force": true })
        );
    }

    #[test]
    fn page_params_include_only_what_was_set() {
        assert_eq!(page_params("s", None, None), json!({ "sessionId": "s" }));
        assert_eq!(
            page_params("s", Some(5), Some(50)),
            json!({ "sessionId": "s", "beforeSeq": 5, "limit": 50 })
        );
    }
}
