//! Teams: several agents in turn on one goal, in a worktree of a real git repository. The agents
//! are fake `claude` and `codex` binaries that replay recorded fixtures (or wait, for the stop case).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod common;

use common::mgr::{grace, noop_awake};
use rookd::bus::Bus;
use rookd::policy::{Decision, Policy, Rule};
use rookd::profiles::Profiles;
use rookd::routing::{Role, RolesConfig};
use rookd::sessions::Manager;
use rookd::store::Store;
use rookd::teams::{
    PlannedBy, RoleChoice, RolesSource, StageState, Team, TeamRequest, TeamStatus, Teams,
};
use rookd::worktrees::Worktrees;

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn fake(bin: &Path, program: &str, script: &str) {
    let p = bin.join(program);
    std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn fixture(agent: &str, name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rook-adapters/fixtures")
        .join(agent)
        .join(format!("{name}.jsonl"))
        .canonicalize()
        .unwrap()
        .display()
        .to_string()
}

struct Env {
    _dir: tempfile::TempDir,
    repo: PathBuf,
    bin: PathBuf,
    root: PathBuf,
    bus: Bus,
    manager: Arc<Manager>,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("math.txt"), "add\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let store = Store::open(root.join("rook.db")).unwrap();
    let bus = Bus::new(store, 256);
    let policy = Policy {
        rules: ["claude", "codex"]
            .iter()
            .map(|c| Rule {
                command: (*c).into(),
                decision: Decision::Allow,
            })
            .collect(),
        ..Default::default()
    };
    let parent = vec![
        (
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", bin.display()),
        ),
        ("HOME".to_string(), root.display().to_string()),
    ];
    let manager = Manager::new(
        bus.clone(),
        policy,
        noop_awake(),
        grace(),
        Profiles::default(),
    )
    .with_parent_env(parent)
    .with_worktrees(Worktrees::open(root.join("worktrees")).unwrap())
    .with_codex_home(Some(root.join("codex")));
    Env {
        _dir: dir,
        repo,
        bin,
        root,
        bus,
        manager: Arc::new(manager),
    }
}

/// Every role on Claude except the reviewer, which is Codex (another vendor, as the rules want).
fn roles(reviewer: &str) -> RolesConfig {
    let json = format!(
        r#"{{
          "version": 1,
          "defaultProfile": "team",
          "switchAtUtilization": 0.85,
          "profiles": {{
            "team": {{
              "description": "test",
              "roles": {{
                "orchestrator": {{ "candidates": [{{ "agent": "claude" }}] }},
                "planner": {{ "candidates": [{{ "agent": "claude", "model": "claude-haiku-5-5" }}] }},
                "coder": {{ "candidates": [{{ "agent": "claude", "model": "claude-sonnet-5-5" }}] }},
                "tester": {{ "candidates": [{{ "agent": "claude" }}] }},
                "reviewer": {{ "candidates": [{{ "agent": "{reviewer}" }}] }}
              }}
            }}
          }}
        }}"#
    );
    serde_json::from_str(&json).unwrap()
}

fn teams(e: &Env, cfg: RolesConfig) -> Arc<Teams> {
    Arc::new(Teams::new(
        e.manager.clone(),
        e.bus.clone(),
        RolesSource::Fixed(Box::new(cfg)),
    ))
}

fn request(e: &Env) -> TeamRequest {
    TeamRequest {
        goal: "add subtract".into(),
        repo: e.repo.clone(),
        tags: vec![],
        complexity: None,
        profile: None,
        choices: Vec::new(),
    }
}

/// An orchestrator's plan with a coder and a reviewer.
const CODE_AND_REVIEW: &str = r#"{"steps":[{"role":"coder","task":"write subtract"},{"role":"reviewer","task":"review it"}]}"#;

/// A fake `claude` that answers the orchestrator with `plan` (its JSON reply) and runs `otherwise`
/// for every other stage. Each call's arguments are appended to `<root>/calls`.
fn orchestrating_claude(e: &Env, plan: &str, otherwise: &str) {
    let reply = e.root.join("orchestrator.jsonl");
    let lines = [
        serde_json::json!({ "type": "system", "subtype": "init", "session_id": "orch", "model": "claude-haiku-5-5" }),
        serde_json::json!({ "type": "result", "subtype": "success", "is_error": false, "result": plan }),
    ];
    let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(&reply, body).unwrap();
    let calls = e.root.join("calls");
    fake(
        &e.bin,
        "claude",
        &format!(
            "printf '%s\\n===\\n' \"$*\" >> '{}'\ncase \"$*\" in\n  *'You are the orchestrator'*) cat '{}' ;;\n  *) {otherwise} ;;\nesac",
            calls.display(),
            reply.display()
        ),
    );
}

/// The arguments of every `claude` call so far, one entry per call.
fn calls(e: &Env) -> Vec<String> {
    std::fs::read_to_string(e.root.join("calls"))
        .unwrap_or_default()
        .split("\n===\n")
        .filter(|c| !c.trim().is_empty())
        .map(String::from)
        .collect()
}

/// Wait until the team is no longer running (or the time runs out).
async fn settled(teams: &Teams, id: &str) -> Team {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let team = teams.get(id).unwrap();
        if team.status != TeamStatus::Running || Instant::now() > deadline {
            return team;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A claude reply file: `messages` as assistant text, then `result` as the finished summary.
fn claude_reply(e: &Env, name: &str, messages: &[&str], result: &str) -> PathBuf {
    let path = e.root.join(name);
    let mut lines = vec![
        serde_json::json!({ "type": "system", "subtype": "init", "session_id": name, "model": "claude-haiku-5-5" }),
    ];
    for text in messages {
        lines.push(serde_json::json!({
            "type": "assistant",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": text }] }
        }));
    }
    lines.push(serde_json::json!({ "type": "result", "subtype": "success", "is_error": false, "result": result }));
    std::fs::write(
        &path,
        lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )
    .unwrap();
    path
}

// When the orchestrator cannot plan, the coder alone works on the goal, in the team's worktree,
// and the note says why. Each cause is checked: prose instead of JSON, a task over the limit, a
// role named twice, and an orchestrator session that fails. The user's checkout is not touched.
#[tokio::test(flavor = "multi_thread")]
async fn the_coder_alone_works_on_the_goal_when_the_orchestrator_cannot_plan() {
    let long = format!(
        r#"{{"steps":[{{"role":"coder","task":"{}"}}]}}"#,
        "x".repeat(rookd::teams::TASK_MAX + 1)
    );
    let fixture_reply = format!("cat '{}'", fixture("claude", "basic-tool-call"));
    let cases: [(&str, String, &str); 4] = [
        (
            "prose",
            "I would use the coder.".into(),
            "the orchestrator gave no plan (the reply has no JSON)",
        ),
        (
            "long task",
            long,
            "the orchestrator gave no plan (the coder's task is longer than 1000 characters)",
        ),
        (
            "twice",
            r#"{"steps":[{"role":"coder","task":"a"},{"role":"coder","task":"b"}]}"#.into(),
            "the orchestrator gave no plan (the coder appears twice)",
        ),
        ("failed", String::new(), "the orchestrator failed"),
    ];
    for (case, plan, cause) in cases {
        let e = env();
        if case == "failed" {
            let calls = e.root.join("calls");
            fake(
                &e.bin,
                "claude",
                &format!(
                    "printf '%s\\n===\\n' \"$*\" >> '{}'\ncase \"$*\" in\n  *'You are the orchestrator'*) exit 3 ;;\n  *) {fixture_reply} ;;\nesac",
                    calls.display()
                ),
            );
        } else {
            orchestrating_claude(&e, &plan, &fixture_reply);
        }
        fake(&e.bin, "codex", "echo 'codex must not run' >&2; exit 9");
        let t = teams(&e, roles("codex"));
        let started = t.start(request(&e)).await.unwrap();
        assert_eq!(started.profile, "team");
        let done = settled(&t, &started.id).await;
        assert_eq!(done.status, TeamStatus::Done, "{case}: {done:?}");
        let ran: Vec<(Role, &str)> = done
            .stages
            .iter()
            .map(|s| (s.role, s.agent.as_str()))
            .collect();
        assert_eq!(
            ran,
            vec![(Role::Orchestrator, "claude"), (Role::Coder, "claude")],
            "{case}"
        );
        assert_eq!(done.planned_by, PlannedBy::Every, "{case}");
        let note = done.plan_note.clone().unwrap();
        assert_eq!(
            note,
            format!("{cause}; the coder works on the goal alone"),
            "{case}"
        );
        assert_eq!(done.steps.len(), 1, "{case}");
        assert_eq!(done.steps[0].role, Role::Coder);
        assert!(done.steps[0].task.is_empty());
        assert!(done.roles.iter().all(|l| l.role == Role::Coder), "{case}");
        let coder = calls(&e).pop().unwrap();
        assert!(coder.contains("You are the coder"), "{case}");
        assert!(coder.contains("Goal:\nadd subtract"), "{case}");
        assert!(done.worktree.starts_with(e.root.join("worktrees")));
        assert_ne!(done.worktree, e.repo);
        assert_eq!(git(&e.repo, &["status", "--porcelain"]), "");
    }
}

// With no orchestrator candidate that can run, the coder alone works on the goal and no orchestrator starts.
#[tokio::test(flavor = "multi_thread")]
async fn without_an_orchestrator_the_coder_alone_works_on_the_goal() {
    let e = env();
    fake(
        &e.bin,
        "claude",
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let mut cfg = serde_json::to_value(roles("codex")).unwrap();
    cfg["profiles"]["team"]["roles"]["orchestrator"]["candidates"][0]["agent"] = "cursor".into();
    let t = teams(&e, serde_json::from_value(cfg).unwrap());
    let started = t.start(request(&e)).await.unwrap();
    let done = settled(&t, &started.id).await;
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    let ran: Vec<Role> = done.stages.iter().map(|s| s.role).collect();
    assert_eq!(ran, vec![Role::Coder]);
    let note = done.plan_note.unwrap();
    assert_eq!(
        note,
        "no orchestrator candidate can take this now; the coder works on the goal alone"
    );
}

// The planner's files, change and check reach the coder even when its reply is longer than the
// handoff and its finished summary is capped; what it said earlier in its session does not.
#[tokio::test(flavor = "multi_thread")]
async fn the_planners_plan_reaches_the_coder_and_its_transcript_does_not() {
    let e = env();
    let plan = format!(
        "Files: math.txt\nChange: add a subtract line\nVerify: grep subtract math.txt\nRisks: {}",
        "\u{3c1}".repeat(rookd::teams::HANDOFF_MAX)
    );
    let planner = claude_reply(
        &e,
        "planner.jsonl",
        &["TRANSCRIPT-ONLY: let me look around first", &plan],
        "Files: math.txt",
    );
    let reply = e.root.join("orchestrator.jsonl");
    std::fs::write(
        &reply,
        format!(
            "{}\n",
            serde_json::json!({ "type": "result", "subtype": "success", "is_error": false,
                "result": r#"{"steps":[{"role":"planner","task":"plan subtract"},{"role":"coder","task":"write subtract"}]}"# })
        ),
    )
    .unwrap();
    let calls_file = e.root.join("calls");
    fake(
        &e.bin,
        "claude",
        &format!(
            "printf '%s\\n===\\n' \"$*\" >> '{calls}'\ncase \"$*\" in\n  *'You are the orchestrator'*) cat '{orch}' ;;\n  *'You are the planner'*) cat '{planner}' ;;\n  *) cat '{fx}' ;;\nesac",
            calls = calls_file.display(),
            orch = reply.display(),
            planner = planner.display(),
            fx = fixture("claude", "basic-tool-call"),
        ),
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let done = settled(&t, &started.id).await;
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    let ran: Vec<Role> = done.stages.iter().map(|s| s.role).collect();
    assert_eq!(ran, vec![Role::Orchestrator, Role::Planner, Role::Coder]);
    let coder = calls(&e).pop().unwrap();
    assert!(coder.contains("You are the coder"));
    assert!(
        coder.contains(
            "From the planner:\nFiles: math.txt\nChange: add a subtract line\nVerify: grep subtract math.txt"
        ),
        "{coder}"
    );
    assert!(!coder.contains("TRANSCRIPT-ONLY"), "{coder}");
    let risks = coder.matches('\u{3c1}').count();
    assert!(
        risks > 0 && risks < rookd::teams::HANDOFF_MAX,
        "the plan is cut to the handoff limit: {risks}"
    );
}

// A role no candidate can take now ends the team as deferred, with the reason, and starts nothing
// for that role. The reviewer here is Claude too: the coder's vendor, so it cannot review.
#[tokio::test(flavor = "multi_thread")]
async fn a_team_is_deferred_when_no_candidate_can_take_a_role() {
    let e = env();
    orchestrating_claude(
        &e,
        CODE_AND_REVIEW,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let t = teams(&e, roles("claude"));
    let started = t.start(request(&e)).await.unwrap();
    let done = settled(&t, &started.id).await;
    assert_eq!(done.status, TeamStatus::Deferred, "{done:?}");
    let detail = done.detail.unwrap();
    assert!(
        detail.starts_with("no reviewer candidate can take this now"),
        "{detail}"
    );
    assert!(detail.contains("same vendor as the coder"), "{detail}");
    assert!(
        done.stages
            .iter()
            .all(|s| s.role != rookd::routing::Role::Reviewer),
        "the reviewer never started"
    );
}

// Stop: the running stage's session is stopped and no later stage starts.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_team_stops_its_running_stage() {
    let e = env();
    fake(&e.bin, "claude", "sleep 30");
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();

    // Wait for the planner's session to exist before stopping.
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline
        && t.get(&started.id)
            .unwrap()
            .stages
            .iter()
            .all(|s| s.session_id.is_none())
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    t.stop(&started.id).await.unwrap();
    let stopped = settled(&t, &started.id).await;
    assert_eq!(stopped.status, TeamStatus::Stopped, "{stopped:?}");
    assert_eq!(stopped.stages.len(), 1, "no later stage started");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_team_is_an_error_and_a_bad_profile_is_refused() {
    let e = env();
    let t = teams(&e, roles("codex"));
    assert!(matches!(
        t.get("nope"),
        Err(rookd::teams::TeamError::Unknown(_))
    ));
    let mut req = request(&e);
    req.profile = Some("missing".into());
    assert!(matches!(
        t.start(req).await,
        Err(rookd::teams::TeamError::Invalid(_))
    ));
    // A refused start makes no team and no worktree.
    assert!(t.list().is_empty());
}

fn wait_until(t: &Teams, id: &str, want: impl Fn(&Team) -> bool) -> Team {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let team = t.get(id).unwrap();
        if want(&team) || Instant::now() > deadline {
            return team;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// A role no candidate can take waits for a person to choose an agent. Choosing one resumes the
// team, which then runs that role on the chosen agent and finishes.
#[tokio::test(flavor = "multi_thread")]
async fn choosing_an_agent_for_a_deferred_role_lets_the_team_finish() {
    let e = env();
    orchestrating_claude(
        &e,
        CODE_AND_REVIEW,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    fake(
        &e.bin,
        "codex",
        &format!("cat '{}'", fixture("codex", "basic-tool-call")),
    );
    let t = teams(&e, roles("claude"));
    let started = t.start(request(&e)).await.unwrap();
    let waiting = wait_until(&t, &started.id, |t| t.status == TeamStatus::Deferred);
    assert_eq!(waiting.status, TeamStatus::Deferred, "{waiting:?}");
    assert!(
        waiting
            .detail
            .unwrap()
            .starts_with("no reviewer candidate can take this now")
    );

    let team = t
        .set_role(&started.id, Role::Reviewer, Some("codex".into()), None)
        .unwrap();
    assert!(team.roles.iter().any(|l| l.role == Role::Reviewer
        && l.agent.as_deref() == Some("codex")
        && l.source == rookd::teams::RoleSource::Chosen));

    let done = wait_until(&t, &started.id, |t| {
        matches!(
            t.status,
            TeamStatus::Done | TeamStatus::Failed | TeamStatus::Stopped
        )
    });
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    assert_eq!(done.stages.last().unwrap().agent, "codex");
}

// Choices are checked, a stage that has started cannot change, and an ended team takes none.
#[tokio::test(flavor = "multi_thread")]
async fn a_role_choice_is_checked_and_a_started_stage_cannot_change() {
    let e = env();
    // The orchestrator leaves the tester out; the planner then runs (and waits).
    orchestrating_claude(
        &e,
        r#"{"steps":[{"role":"planner","task":"p"},{"role":"coder","task":"c"},{"role":"reviewer","task":"r"}]}"#,
        "sleep 30",
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let id = started.id.clone();
    let running = wait_until(&t, &id, |t| t.stages.len() == 2);
    assert_eq!(running.stages[0].role, Role::Orchestrator);
    assert_eq!(running.stages[1].role, Role::Planner);
    assert!(running.roles.iter().all(|l| l.role != Role::Tester));

    let refused = |r: Result<Team, rookd::teams::TeamError>| r.err().map(|e| e.to_string());
    assert!(
        refused(t.set_role(&id, Role::Orchestrator, Some("claude".into()), None))
            .unwrap()
            .contains("only the planner")
    );
    assert!(
        refused(t.set_role(&id, Role::Planner, Some("claude".into()), None))
            .unwrap()
            .contains("already started")
    );
    assert!(
        refused(t.set_role(&id, Role::Tester, Some("cursor".into()), None))
            .unwrap()
            .contains("no structured adapter for cursor")
    );
    assert!(
        refused(t.set_role(
            &id,
            Role::Tester,
            Some("grok".into()),
            Some("grok-4".into())
        ))
        .unwrap()
        .contains("picks its own model")
    );
    assert!(
        refused(t.set_role(&id, Role::Coder, Some("claude".into()), Some("-x".into())))
            .unwrap()
            .contains("model must be an id")
    );

    assert!(
        refused(t.set_role(&id, Role::Tester, Some("codex".into()), None))
            .unwrap()
            .contains("not in this round's plan")
    );
    // A role that has not started can change, and the plan shows it as chosen.
    let team = t
        .set_role(&id, Role::Reviewer, Some("claude".into()), None)
        .unwrap();
    assert!(team.roles.iter().any(|l| l.role == Role::Reviewer
        && l.agent.as_deref() == Some("claude")
        && l.source == rookd::teams::RoleSource::Chosen));
    // Clearing it goes back to the routed choice.
    let back = t.set_role(&id, Role::Reviewer, None, None).unwrap();
    assert!(back.roles.iter().any(|l| l.role == Role::Reviewer
        && l.agent.as_deref() == Some("codex")
        && l.source == rookd::teams::RoleSource::Routed));

    t.stop(&id).await.unwrap();
    settled(&t, &id).await;
    assert!(
        refused(t.set_role(&id, Role::Tester, Some("codex".into()), None))
            .unwrap()
            .contains("has ended")
    );
}

// A small goal: the orchestrator gives it to the coder alone, with a task. Only that stage runs,
// the plan shows only the coder, and the coder's prompt carries the task.
#[tokio::test(flavor = "multi_thread")]
async fn the_orchestrator_runs_only_the_roles_the_goal_needs() {
    let e = env();
    orchestrating_claude(
        &e,
        r#"Plan: {"steps":[{"role":"coder","task":"push the branch and open the pull request"}]}"#,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    assert_eq!(started.planned_by, PlannedBy::Pending);
    let done = settled(&t, &started.id).await;
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    assert_eq!(done.planned_by, PlannedBy::Orchestrator);
    assert_eq!(done.plan_note, None);
    let roles: Vec<Role> = done.stages.iter().map(|s| s.role).collect();
    assert_eq!(roles, vec![Role::Orchestrator, Role::Coder]);
    assert_eq!(done.steps.len(), 1);
    assert_eq!(
        done.steps[0].task,
        "push the branch and open the pull request"
    );
    assert!(done.roles.iter().all(|l| l.role == Role::Coder));

    let calls = calls(&e);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].contains("You are the orchestrator"));
    assert!(calls[1].contains("You are the coder"));
    assert!(calls[1].contains("Your task:\npush the branch and open the pull request"));
}

/// A codex reply file: one agent message, as the fixture shows them.
fn codex_reply(e: &Env, name: &str, text: &str) -> PathBuf {
    let path = e.root.join(name);
    let lines = [
        serde_json::json!({ "type": "thread.started", "thread_id": name }),
        serde_json::json!({ "type": "turn.started" }),
        serde_json::json!({ "type": "item.completed", "item": { "id": "item_0", "type": "agent_message", "text": text } }),
        serde_json::json!({ "type": "turn.completed", "usage": { "input_tokens": 1, "cached_input_tokens": 0, "cache_write_input_tokens": 0, "output_tokens": 1, "reasoning_output_tokens": 0 } }),
    ];
    std::fs::write(
        &path,
        lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )
    .unwrap();
    path
}

// The reviewer's comments send the work back to the same agents, in order: the coder fixes, the
// tester updates the tests, the reviewer reviews again. The team is done once it leaves none open.
#[tokio::test(flavor = "multi_thread")]
async fn reviewer_comments_send_the_work_back_until_none_is_open() {
    let e = env();
    orchestrating_claude(
        &e,
        r#"{"steps":[{"role":"coder","task":"write subtract"},{"role":"tester","task":"test it"},{"role":"reviewer","task":"review it"}]}"#,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let first = codex_reply(
        &e,
        "first.jsonl",
        "math.txt:1 no subtract\nVERDICT: COMMENTS",
    );
    let second = codex_reply(
        &e,
        "second.jsonl",
        "math.txt:2 missing edge case\nVERDICT: COMMENTS",
    );
    let approved = codex_reply(&e, "approved.jsonl", "all fixed\nVERDICT: APPROVED");
    let release = e.root.join("release-review");
    let count = e.root.join("reviews");
    fake(
        &e.bin,
        "codex",
        &format!(
            r#"echo x >> '{count}'
case "$(wc -l < '{count}' | tr -d ' ')" in
    1) cat '{first}' ;;
    2) cat '{second}' ;;
    *) while [ ! -f '{release}' ]; do sleep 0.05; done
       cat '{approved}' ;;
esac"#,
            count = count.display(),
            first = first.display(),
            second = second.display(),
            approved = approved.display(),
            release = release.display(),
        ),
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let awaiting_review = wait_until(&t, &started.id, |team| {
        team.status != TeamStatus::Running
            || team
                .stages
                .iter()
                .filter(|s| s.role == Role::Reviewer)
                .count()
                == 3
    });
    std::fs::write(&release, "").unwrap();
    assert_eq!(awaiting_review.status, TeamStatus::Running);
    let review = awaiting_review.stages.last().unwrap();
    assert_eq!(review.role, Role::Reviewer);
    assert_eq!(review.state, rookd::teams::StageState::Running);

    let done = settled(&t, &started.id).await;
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    let ran: Vec<(Role, &str, u32)> = done
        .stages
        .iter()
        .map(|s| (s.role, s.agent.as_str(), s.round))
        .collect();
    assert_eq!(
        ran,
        vec![
            (Role::Orchestrator, "claude", 0),
            (Role::Coder, "claude", 0),
            (Role::Tester, "claude", 0),
            (Role::Reviewer, "codex", 0),
            (Role::Coder, "claude", 0),
            (Role::Tester, "claude", 0),
            (Role::Reviewer, "codex", 0),
            (Role::Coder, "claude", 0),
            (Role::Tester, "claude", 0),
            (Role::Reviewer, "codex", 0),
        ]
    );
    assert_eq!(done.steps.len(), 3, "the plan itself does not change");

    let calls = calls(&e);
    assert_eq!(calls.len(), 7, "{calls:?}");
    let fix = &calls[3];
    assert!(fix.contains("You are the coder"));
    assert!(fix.contains("Fix every one"), "{fix}");
    assert!(
        fix.contains("From the reviewer:\nmath.txt:1 no subtract"),
        "{fix}"
    );
    assert!(calls[4].contains("You are the tester"));
    assert!(calls[4].contains("From the coder:"));
    assert!(calls[4].contains("Files you may touch: test files only"));
    assert!(
        calls[5].contains("From the reviewer:\nmath.txt:2 missing edge case"),
        "{calls:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_with_no_verdict_leaves_no_comment_open() {
    let e = env();
    orchestrating_claude(
        &e,
        r#"{"steps":[{"role":"coder","task":"write subtract"},{"role":"reviewer","task":"review it"}]}"#,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let comments = codex_reply(
        &e,
        "comments.jsonl",
        "math.txt:1 no subtract\nVERDICT: COMMENTS",
    );
    let no_verdict = codex_reply(&e, "no-verdict.jsonl", "I did not finish checking the fix.");
    let reviewed = e.root.join("reviewed");
    fake(
        &e.bin,
        "codex",
        &format!(
            "if [ -f '{reviewed}' ]; then cat '{no_verdict}'; else touch '{reviewed}'; cat '{comments}'; fi",
            reviewed = reviewed.display(),
            comments = comments.display(),
            no_verdict = no_verdict.display(),
        ),
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let end = settled(&t, &started.id).await;
    assert_eq!(end.status, TeamStatus::Done, "{end:?}");
    let reviews = end.stages.iter().filter(|s| s.role == Role::Reviewer);
    assert_eq!(reviews.count(), 2);
}

// A reviewer that never approves does not loop forever: after the most revisions the team fails.
#[tokio::test(flavor = "multi_thread")]
async fn a_reviewer_that_never_approves_ends_the_team_as_failed() {
    let e = env();
    orchestrating_claude(
        &e,
        r#"{"steps":[{"role":"coder","task":"write subtract"},{"role":"reviewer","task":"review it"}]}"#,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let never = codex_reply(&e, "never.jsonl", "still wrong\nVERDICT: COMMENTS");
    fake(&e.bin, "codex", &format!("cat '{}'", never.display()));
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let end = settled(&t, &started.id).await;
    assert_eq!(end.status, TeamStatus::Failed, "{end:?}");
    let revisions = rookd::teams::MAX_REVISIONS;
    let expected = format!("the reviewer still had open comments after {revisions} revisions");
    assert_eq!(end.detail.as_deref(), Some(expected.as_str()));
    let reviews = end
        .stages
        .iter()
        .filter(|s| s.role == Role::Reviewer)
        .count();
    assert_eq!(reviews as u32, 1 + rookd::teams::MAX_REVISIONS);
}

// A follow-up on a team that has ended runs in the same worktree: the orchestrator plans the new
// goal knowing what the last round did, and the new stages are its next round.
#[tokio::test(flavor = "multi_thread")]
async fn a_follow_up_is_planned_again_in_the_same_worktree() {
    let e = env();
    orchestrating_claude(
        &e,
        r#"{"steps":[{"role":"coder","task":"do it"}]}"#,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let first = settled(&t, &started.id).await;
    assert_eq!(first.status, TeamStatus::Done, "{first:?}");

    let next = t
        .follow_up(&started.id, "open the pull request".into())
        .await
        .unwrap();
    assert_eq!(next.status, TeamStatus::Running);
    assert_eq!(next.planned_by, PlannedBy::Pending);
    assert_eq!(next.follow_ups, vec!["open the pull request".to_string()]);
    let done = settled(&t, &started.id).await;
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    assert_eq!(done.worktree, first.worktree);
    let rounds: Vec<(Role, u32)> = done.stages.iter().map(|s| (s.role, s.round)).collect();
    assert_eq!(
        rounds,
        vec![
            (Role::Orchestrator, 0),
            (Role::Coder, 0),
            (Role::Orchestrator, 1),
            (Role::Coder, 1),
        ]
    );

    let calls = calls(&e);
    assert_eq!(calls.len(), 4, "{calls:?}");
    let orchestrator = &calls[2];
    assert!(orchestrator.contains("Goal:\nopen the pull request"));
    assert!(orchestrator.contains("Earlier on this team (same worktree):\nGoal: add subtract"));
    assert!(orchestrator.contains("The coder said: Sample project for Rook agent spikes."));
    assert!(calls[3].contains("Earlier on this team"));
    assert!(t.follow_up("nope", "x".into()).await.is_err());
}

// A message sent while the team works waits for the step that runs to finish. Then the
// orchestrator plans a new round with the message, knowing which steps were left, and the team
// finishes that round instead of the old one.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_while_the_team_works_is_planned_before_the_next_step() {
    let e = env();
    orchestrating_claude(
        &e,
        r#"{"steps":[{"role":"planner","task":"plan it"},{"role":"coder","task":"write it"}]}"#,
        &format!("sleep 1; cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let id = started.id.clone();
    let planning = wait_until(&t, &id, |t| {
        t.stages.iter().any(|s| s.role == Role::Planner)
    });
    assert_eq!(planning.status, TeamStatus::Running, "{planning:?}");

    let queued = t.follow_up(&id, "use a bigint".into()).await.unwrap();
    assert_eq!(queued.status, TeamStatus::Running);
    assert_eq!(queued.queued, vec!["use a bigint".to_string()]);
    assert!(
        queued.follow_ups.is_empty(),
        "the round has not started yet"
    );

    let done = wait_until(&t, &id, |t| {
        t.status != TeamStatus::Running
            && t.stages
                .iter()
                .any(|s| s.round == 1 && s.role == Role::Coder)
    });
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    assert!(done.queued.is_empty());
    assert_eq!(done.follow_ups, vec!["use a bigint".to_string()]);
    let rounds: Vec<(Role, u32)> = done.stages.iter().map(|s| (s.role, s.round)).collect();
    assert_eq!(
        rounds,
        vec![
            (Role::Orchestrator, 0),
            (Role::Planner, 0),
            (Role::Orchestrator, 1),
            (Role::Planner, 1),
            (Role::Coder, 1),
        ],
        "the old round's coder never ran"
    );

    let calls = calls(&e);
    let orchestrator = &calls[2];
    assert!(orchestrator.contains("You are the orchestrator"));
    assert!(orchestrator.contains(
        "Goal:\nadd subtract\n\nAdded by the person while the team worked:\nuse a bigint"
    ));
    assert!(orchestrator.contains("The work continues, so do not start over"));
    // The stages of the new round keep the goal the team started with.
    assert!(calls[4].contains("You are the coder") || calls[4].contains("You are the planner"));
    assert!(calls[4].contains("Goal:\nadd subtract\n\nAdded by the person"));
    assert!(orchestrator.contains("It ended before every step ran: a person sent a new message."));
    assert!(orchestrator.contains("Not done yet:\n- the coder: write it"));
}

// Stop drops the messages queued so far. A message after the stop starts the next round at once,
// so stop and send redirects the team without waiting for the step that ran. A team holds a
// bounded number of messages.
#[tokio::test(flavor = "multi_thread")]
async fn stop_then_a_message_redirects_the_team_at_once() {
    let e = env();
    orchestrating_claude(
        &e,
        r#"{"steps":[{"role":"planner","task":"plan it"}]}"#,
        "sleep 30",
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let id = started.id.clone();
    wait_until(&t, &id, |t| {
        t.stages
            .iter()
            .any(|s| s.role == Role::Planner && s.session_id.is_some())
    });

    for n in 0..rookd::teams::QUEUE_MAX {
        t.follow_up(&id, format!("message {n}")).await.unwrap();
    }
    let full = t.follow_up(&id, "one too many".into()).await.unwrap_err();
    assert!(full.to_string().contains("messages waiting"), "{full}");

    let stopped = t.stop(&id).await.unwrap();
    assert!(stopped.queued.is_empty(), "a stop drops the queue");
    let stopped = settled(&t, &id).await;
    assert_eq!(stopped.status, TeamStatus::Stopped, "{stopped:?}");
    assert!(stopped.follow_ups.is_empty());

    let next = t
        .follow_up(&id, "write the docs instead".into())
        .await
        .unwrap();
    assert_eq!(next.status, TeamStatus::Running);
    assert_eq!(next.follow_ups, vec!["write the docs instead".to_string()]);
    assert!(next.queued.is_empty());
    let working = wait_until(&t, &id, |t| {
        t.stages
            .iter()
            .any(|s| s.round == 1 && s.role == Role::Planner)
    });
    assert!(
        working
            .stages
            .iter()
            .any(|s| s.round == 1 && s.role == Role::Planner),
        "{working:?}"
    );
    let calls = calls(&e);
    let orchestrator = calls
        .iter()
        .rev()
        .find(|c| c.contains("You are the orchestrator"))
        .unwrap();
    assert!(orchestrator.contains("Goal:\nwrite the docs instead"));
    assert!(orchestrator.contains("It ended before every step ran: a person stopped it."));
    assert!(orchestrator.contains("Not done yet:\n- the planner: plan it"));
    t.stop(&id).await.unwrap();
    settled(&t, &id).await;
}

/// A fake `claude` that answers the orchestrator with `plan`, the planner with `planner` (a reply
/// file), and runs `otherwise` for every other stage. Calls are appended to `<root>/calls`.
fn planning_claude(e: &Env, plan: &str, planner: &Path, otherwise: &str) {
    planning_claude_with_exit(e, plan, planner, 0, otherwise);
}

fn planning_claude_with_exit(e: &Env, plan: &str, planner: &Path, exit: u8, otherwise: &str) {
    let reply = e.root.join("orchestrator.jsonl");
    std::fs::write(
        &reply,
        format!(
            "{}\n",
            serde_json::json!({ "type": "result", "subtype": "success", "is_error": false, "result": plan })
        ),
    )
    .unwrap();
    fake(
        &e.bin,
        "claude",
        &format!(
            "printf '%s\\n===\\n' \"$*\" >> '{calls}'\ncase \"$*\" in\n  *'You are the orchestrator'*) cat '{orch}' ;;\n  *'You are the planner'*) cat '{planner}'; exit {exit} ;;\n  *) {otherwise} ;;\nesac",
            calls = e.root.join("calls").display(),
            orch = reply.display(),
            planner = planner.display(),
        ),
    );
}

const EVERY_ROLE: &str = r#"{"steps":[{"role":"planner","task":"plan 5E"},{"role":"coder","task":"build 5E"},{"role":"tester","task":"test 5E"},{"role":"reviewer","task":"review 5E"}]}"#;

// The run that wasted two sessions: the orchestrator planned every role, and the planner found the
// work was a one-line docs change. Its `NEXT: coder` drops the tester and the reviewer, which
// never start; the team shows what was dropped.
#[tokio::test(flavor = "multi_thread")]
async fn the_planner_drops_the_later_steps_its_research_shows_have_nothing_to_do() {
    let e = env();
    let planner = claude_reply(
        &e,
        "planner.jsonl",
        &[],
        "Files: docs/ROADMAP.md\nChange: mark 5E done; the code is already in the tree\nVerify: git diff --check\nNEXT: coder",
    );
    planning_claude(
        &e,
        EVERY_ROLE,
        &planner,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    fake(
        &e.bin,
        "codex",
        "echo 'the reviewer must not run' >&2; exit 9",
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let done = settled(&t, &started.id).await;
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    let ran: Vec<Role> = done.stages.iter().map(|s| s.role).collect();
    assert_eq!(ran, vec![Role::Orchestrator, Role::Planner, Role::Coder]);
    let planned: Vec<Role> = done.steps.iter().map(|s| s.role).collect();
    assert_eq!(planned, vec![Role::Planner, Role::Coder]);
    let dropped: Vec<(Role, &str)> = done
        .dropped
        .iter()
        .map(|s| (s.role, s.task.as_str()))
        .collect();
    assert_eq!(
        dropped,
        vec![(Role::Tester, "test 5E"), (Role::Reviewer, "review 5E")]
    );
    assert!(
        done.roles
            .iter()
            .all(|l| matches!(l.role, Role::Planner | Role::Coder)),
        "{:?}",
        done.roles
    );
    // A dropped role cannot be chosen for: it is not in the plan any more.
    let refused = t
        .set_role(&started.id, Role::Tester, Some("claude".into()), None)
        .unwrap_err();
    assert!(refused.to_string().contains("ended"), "{refused}");

    let calls = calls(&e);
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(
        calls[1].contains("After you this round: coder, tester, reviewer."),
        "{}",
        calls[1]
    );
    assert!(calls[2].contains("You are the coder"));
    assert!(calls[2].contains("From the planner:\nFiles: docs/ROADMAP.md"));
}

// `NEXT: none` ends the round after the planner: nothing needed changing.
#[tokio::test(flavor = "multi_thread")]
async fn a_planner_that_finds_nothing_to_change_ends_the_round() {
    let e = env();
    let planner = claude_reply(
        &e,
        "planner.jsonl",
        &[],
        "The roadmap already says 5E is done.\nNEXT: none",
    );
    planning_claude(&e, EVERY_ROLE, &planner, "exit 9");
    fake(&e.bin, "codex", "exit 9");
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let done = settled(&t, &started.id).await;
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    let ran: Vec<Role> = done.stages.iter().map(|s| s.role).collect();
    assert_eq!(ran, vec![Role::Orchestrator, Role::Planner]);
    assert_eq!(done.dropped.len(), 3);
}

// A planner with no `NEXT:` line, or one it cannot read, keeps every planned step.
#[tokio::test(flavor = "multi_thread")]
async fn a_planner_without_a_next_line_keeps_the_plan() {
    let e = env();
    let planner = claude_reply(
        &e,
        "planner.jsonl",
        &[],
        "Files: math.txt\nNext: run the tests",
    );
    planning_claude(
        &e,
        r#"{"steps":[{"role":"planner","task":"plan it"},{"role":"coder","task":"write it"},{"role":"tester","task":"test it"}]}"#,
        &planner,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let done = settled(&t, &started.id).await;
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    let ran: Vec<Role> = done.stages.iter().map(|s| s.role).collect();
    assert_eq!(
        ran,
        vec![Role::Orchestrator, Role::Planner, Role::Coder, Role::Tester]
    );
    assert!(done.dropped.is_empty());
}

// More work asked for while the coder runs, before the tester and reviewer have started: the
// orchestrator puts a coder first in the next round and keeps the tester and reviewer after it,
// so each runs once on all the work instead of once per change.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_while_the_coder_works_runs_another_coder_before_one_test_and_one_review() {
    let e = env();
    let first = e.root.join("first.jsonl");
    let again = e.root.join("again.jsonl");
    for (path, plan) in [
        (
            &first,
            r#"{"steps":[{"role":"coder","task":"write subtract"},{"role":"tester","task":"test it"},{"role":"reviewer","task":"review it"}]}"#,
        ),
        (
            &again,
            r#"{"steps":[{"role":"coder","task":"handle negatives too"},{"role":"tester","task":"test subtract and negatives"},{"role":"reviewer","task":"review both"}]}"#,
        ),
    ] {
        std::fs::write(
            path,
            format!(
                "{}\n",
                serde_json::json!({ "type": "result", "subtype": "success", "is_error": false, "result": plan })
            ),
        )
        .unwrap();
    }
    let release = e.root.join("release-coder");
    fake(
        &e.bin,
        "claude",
        &format!(
            r#"printf '%s\n===\n' "$*" >> '{calls}'
case "$*" in
  *'You are the orchestrator'*'ALSO-NEGATIVES'*) cat '{again}' ;;
  *'You are the orchestrator'*) cat '{first}' ;;
  *'You are the coder'*'write subtract'*) while [ ! -f '{release}' ]; do sleep 0.05; done; cat '{fx}' ;;
  *) cat '{fx}' ;;
esac"#,
            calls = e.root.join("calls").display(),
            again = again.display(),
            first = first.display(),
            release = release.display(),
            fx = fixture("claude", "basic-tool-call"),
        ),
    );
    let approved = codex_reply(&e, "approved.jsonl", "fine\nVERDICT: APPROVED");
    fake(&e.bin, "codex", &format!("cat '{}'", approved.display()));
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let id = started.id.clone();
    wait_until(&t, &id, |t| {
        t.stages
            .iter()
            .any(|s| s.role == Role::Coder && s.session_id.is_some())
    });
    let queued = t
        .follow_up(&id, "ALSO-NEGATIVES: handle negative numbers".into())
        .await
        .unwrap();
    assert_eq!(queued.queued.len(), 1);
    std::fs::write(&release, "").unwrap();

    let done = wait_until(&t, &id, |t| {
        t.status != TeamStatus::Running
            && t.stages
                .iter()
                .any(|s| s.round == 1 && s.role == Role::Reviewer)
    });
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    let ran: Vec<(Role, u32)> = done.stages.iter().map(|s| (s.role, s.round)).collect();
    assert_eq!(
        ran,
        vec![
            (Role::Orchestrator, 0),
            (Role::Coder, 0),
            (Role::Orchestrator, 1),
            (Role::Coder, 1),
            (Role::Tester, 1),
            (Role::Reviewer, 1),
        ],
        "the tester and the reviewer run once, after both coders"
    );
    let calls = calls(&e);
    let orchestrator = calls
        .iter()
        .rev()
        .find(|c| c.contains("You are the orchestrator"))
        .unwrap();
    assert!(
        orchestrator.contains("Not done yet:\n- the tester: test it\n- the reviewer: review it")
    );
    assert!(orchestrator.contains("put the coder first with the new work"));
    let coder = calls
        .iter()
        .rev()
        .find(|c| c.contains("You are the coder"))
        .unwrap();
    assert!(coder.contains("Your task:\nhandle negatives too"));
    assert!(coder.contains("The coder said: Sample project for Rook agent spikes."));
}

/// Replay each role's reply and let the coder exit with the specified status after replying.
fn scripted_team(
    e: &Env,
    plan: &str,
    coder: &Path,
    coder_exit: u8,
    tester: &Path,
    reviewers: &[&Path],
) {
    let orch = e.root.join("orchestrator.jsonl");
    std::fs::write(
        &orch,
        format!(
            "{}\n",
            serde_json::json!({ "type": "result", "subtype": "success", "is_error": false, "result": plan })
        ),
    )
    .unwrap();
    fake(
        &e.bin,
        "claude",
        &format!(
            "printf '%s\\n===\\n' \"$*\" >> '{calls}'\ncase \"$*\" in\n  *'You are the orchestrator'*) cat '{orch}' ;;\n  *'You are the coder'*) cat '{coder}'; exit {coder_exit} ;;\n  *) cat '{tester}' ;;\nesac",
            calls = e.root.join("calls").display(),
            orch = orch.display(),
            coder = coder.display(),
            tester = tester.display(),
        ),
    );
    // The reviewer runs on codex: its n-th reply is the n-th of `reviewers`, the last one after.
    let seen = e.root.join("reviews");
    let picks: String = reviewers
        .iter()
        .enumerate()
        .map(|(n, r)| format!("  {n}) cat '{}' ;;\n", r.display()))
        .collect();
    let last = reviewers.last().unwrap();
    fake(
        &e.bin,
        "codex",
        &format!(
            "n=$(cat '{seen}' 2>/dev/null || echo 0); echo $((n+1)) > '{seen}'\ncase $n in\n{picks}  *) cat '{last}' ;;\nesac",
            seen = seen.display(),
            last = last.display(),
        ),
    );
}

const CODER_TESTER_REVIEWER: &str = r#"{"steps":[{"role":"coder","task":"open it"},{"role":"tester","task":"test it"},{"role":"reviewer","task":"review it"}]}"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_successful_coder_hands_off_to_the_tester_and_reviewer() {
    let e = env();
    let coder = claude_reply(&e, "coder.jsonl", &[], "opened the PR");
    let tester = claude_reply(&e, "tester.jsonl", &[], "tests pass");
    let reviewer = codex_reply(&e, "reviewer.jsonl", "fine\nVERDICT: APPROVED");
    scripted_team(&e, CODER_TESTER_REVIEWER, &coder, 0, &tester, &[&reviewer]);
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let end = settled(&t, &started.id).await;

    assert_eq!(end.status, TeamStatus::Done, "{end:?}");
    let states: Vec<_> = end.stages.iter().map(|s| (s.role, s.state)).collect();
    assert_eq!(
        states,
        vec![
            (Role::Orchestrator, StageState::Done),
            (Role::Coder, StageState::Done),
            (Role::Tester, StageState::Done),
            (Role::Reviewer, StageState::Done),
        ]
    );
    let calls = calls(&e);
    let tester_prompt = calls
        .iter()
        .find(|c| c.contains("You are the tester"))
        .unwrap();
    assert!(tester_prompt.contains("opened the PR"), "{tester_prompt}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_coder_ends_the_round_when_no_later_stage_is_required() {
    let e = env();
    let coder = claude_reply(&e, "coder.jsonl", &[], "could not open the PR");
    scripted_team(
        &e,
        r#"{"steps":[{"role":"coder","task":"open it"}]}"#,
        &coder,
        3,
        &e.root.join("unexpected-tester.jsonl"),
        &[&e.root.join("unexpected-reviewer.jsonl")],
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let end = settled(&t, &started.id).await;

    assert_eq!(end.status, TeamStatus::Failed, "{end:?}");
    assert_eq!(end.detail.as_deref(), Some("the coder stage failed"));
    let states: Vec<_> = end.stages.iter().map(|s| (s.role, s.state)).collect();
    assert_eq!(
        states,
        vec![
            (Role::Orchestrator, StageState::Done),
            (Role::Coder, StageState::Failed),
        ]
    );
}

// A coder that exits non-zero after doing its work (the signing failure that left the PR open but
// the tester and reviewer unrun): its summary is handed on, the later stages run, and the team is
// failed once they are done.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_stage_is_handed_on_and_the_later_stages_still_run() {
    let e = env();
    let coder = claude_reply(&e, "coder.jsonl", &[], "opened the PR");
    let tester = claude_reply(&e, "tester.jsonl", &[], "tests pass");
    let reviewer = codex_reply(&e, "reviewer.jsonl", "fine\nVERDICT: APPROVED");
    scripted_team(&e, CODER_TESTER_REVIEWER, &coder, 3, &tester, &[&reviewer]);
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let end = settled(&t, &started.id).await;
    assert_eq!(end.status, TeamStatus::Failed, "{end:?}");
    assert_eq!(end.detail.as_deref(), Some("the coder stage failed"));
    let states: Vec<(Role, StageState)> = end.stages.iter().map(|s| (s.role, s.state)).collect();
    assert_eq!(
        states,
        vec![
            (Role::Orchestrator, StageState::Done),
            (Role::Coder, StageState::Failed),
            (Role::Tester, StageState::Done),
            (Role::Reviewer, StageState::Done),
        ]
    );
    let calls = calls(&e);
    let tester_prompt = calls
        .iter()
        .find(|c| c.contains("You are the tester"))
        .unwrap();
    assert!(
        tester_prompt.contains("(the coder stage failed)"),
        "{tester_prompt}"
    );
    assert!(tester_prompt.contains("opened the PR"), "{tester_prompt}");
}

// Revisions still run after a failed stage, and the team stays failed when they approve.
#[tokio::test(flavor = "multi_thread")]
async fn revisions_run_after_a_failed_stage_and_the_team_stays_failed() {
    let e = env();
    let coder = claude_reply(&e, "coder.jsonl", &[], "opened the PR");
    let tester = claude_reply(&e, "tester.jsonl", &[], "tests pass");
    let comments = codex_reply(&e, "r1.jsonl", "fix it\nVERDICT: COMMENTS");
    let approved = codex_reply(&e, "r2.jsonl", "fine\nVERDICT: APPROVED");
    scripted_team(
        &e,
        CODER_TESTER_REVIEWER,
        &coder,
        3,
        &tester,
        &[&comments, &approved],
    );
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let end = settled(&t, &started.id).await;
    assert_eq!(end.status, TeamStatus::Failed, "{end:?}");
    assert_eq!(end.detail.as_deref(), Some("the coder stage failed"));
    let ran: Vec<Role> = end.stages.iter().map(|s| s.role).collect();
    assert_eq!(
        ran,
        vec![
            Role::Orchestrator,
            Role::Coder,
            Role::Tester,
            Role::Reviewer,
            Role::Coder,
            Role::Tester,
            Role::Reviewer,
        ]
    );
}

// A coder that keeps failing while the reviewer keeps commenting: the retry counter is not reset
// by a failed stage, so the round ends after exactly `MAX_REVISIONS` revisions.
#[tokio::test(flavor = "multi_thread")]
async fn a_failing_coder_and_a_reviewer_with_comments_stop_after_the_revision_limit() {
    let e = env();
    let coder = claude_reply(&e, "coder.jsonl", &[], "opened the PR");
    let tester = claude_reply(&e, "tester.jsonl", &[], "tests pass");
    let comments = codex_reply(&e, "r1.jsonl", "fix it\nVERDICT: COMMENTS");
    scripted_team(&e, CODER_TESTER_REVIEWER, &coder, 3, &tester, &[&comments]);
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let end = settled(&t, &started.id).await;
    assert_eq!(end.status, TeamStatus::Failed, "{end:?}");
    let revisions = rookd::teams::MAX_REVISIONS;
    let expected = format!(
        "the coder stage failed, and the reviewer still had open comments after {revisions} revisions"
    );
    assert_eq!(end.detail.as_deref(), Some(expected.as_str()));

    let mut expected_stages = vec![(Role::Orchestrator, StageState::Done)];
    for _ in 0..=revisions {
        expected_stages.extend([
            (Role::Coder, StageState::Failed),
            (Role::Tester, StageState::Done),
            (Role::Reviewer, StageState::Done),
        ]);
    }
    let stages: Vec<_> = end.stages.iter().map(|s| (s.role, s.state)).collect();
    assert_eq!(stages, expected_stages, "{end:?}");
}

// A planner that fails does not get to drop the stages after it with its `NEXT:` line: the
// planned stages still run and the team reports the planner failure.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_planner_cannot_drop_the_planned_stages() {
    let e = env();
    let planner = claude_reply(&e, "planner.jsonl", &[], "Files: none\nNEXT: none");
    planning_claude_with_exit(
        &e,
        EVERY_ROLE,
        &planner,
        3,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let reviewer = codex_reply(&e, "reviewer.jsonl", "fine\nVERDICT: APPROVED");
    fake(&e.bin, "codex", &format!("cat '{}'", reviewer.display()));
    let t = teams(&e, roles("codex"));
    let started = t.start(request(&e)).await.unwrap();
    let end = settled(&t, &started.id).await;
    assert_eq!(end.status, TeamStatus::Failed, "{end:?}");
    assert_eq!(end.detail.as_deref(), Some("the planner stage failed"));
    let stages: Vec<_> = end.stages.iter().map(|s| (s.role, s.state)).collect();
    assert_eq!(
        stages,
        vec![
            (Role::Orchestrator, StageState::Done),
            (Role::Planner, StageState::Failed),
            (Role::Coder, StageState::Done),
            (Role::Tester, StageState::Done),
            (Role::Reviewer, StageState::Done),
        ]
    );
    assert!(end.dropped.is_empty(), "{:?}", end.dropped);
}

// A finished team is read back whole after a daemon restart: the goal, the plan, every stage with
// its session, and a new message starts another round in the same worktree.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_team_is_read_back_whole_after_a_restart() {
    let e = env();
    orchestrating_claude(
        &e,
        r#"{"steps":[{"role":"coder","task":"write subtract"}]}"#,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let first = teams(&e, roles("claude"));
    let started = first.start(request(&e)).await.unwrap();
    let done = settled(&first, &started.id).await;
    assert_eq!(done.status, TeamStatus::Done, "{done:?}");
    assert!(done.stages.len() >= 2, "{done:?}");

    // A new `Teams` on the same store is what a restarted daemon has.
    let second = teams(&e, roles("claude"));
    assert_eq!(second.restore().await, 1);
    let back = second.get(&started.id).unwrap();
    assert_eq!(back, done);
    assert_eq!(second.list().len(), 1);

    let again = second
        .follow_up(&started.id, "also add multiply".into())
        .await
        .unwrap();
    assert_eq!(again.follow_ups, vec!["also add multiply".to_string()]);
    assert_eq!(again.worktree, done.worktree);
    let finished = settled(&second, &started.id).await;
    assert_eq!(finished.status, TeamStatus::Done, "{finished:?}");
}

// A team that was working when the daemon went away is read back stopped, with its running stage
// stopped and its queued messages gone; what it had done stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_team_that_was_working_is_read_back_stopped() {
    let e = env();
    fake(&e.bin, "claude", "sleep 30");
    let first = teams(&e, roles("codex"));
    let started = first.start(request(&e)).await.unwrap();
    first
        .follow_up(&started.id, "and then this".into())
        .await
        .unwrap();

    // Wait until the store holds the running stage with its session.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let saved = e.bus.store().teams_async().await.unwrap();
        if saved
            .iter()
            .any(|j| j.contains("\"sessionId\":\"") && j.contains("and then this"))
        {
            break;
        }
        assert!(Instant::now() < deadline, "the team was never saved");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let second = teams(&e, roles("codex"));
    assert_eq!(second.restore().await, 1);
    let back = second.get(&started.id).unwrap();
    assert_eq!(back.status, TeamStatus::Stopped, "{back:?}");
    assert!(back.detail.as_deref().unwrap_or("").contains("restarted"));
    assert!(back.queued.is_empty());
    assert!(!back.stages.is_empty());
    assert!(back.stages.iter().all(|s| s.state == StageState::Stopped));
    assert_eq!(back.goal, "add subtract");

    first.stop(&started.id).await.unwrap();
    settled(&first, &started.id).await;
}

// The person picks who takes a role when the team starts. The pick is used instead of the routed
// one, and a later round keeps it; clearing it goes back to routing. A pick no agent can run
// refuses the start.
#[tokio::test(flavor = "multi_thread")]
async fn a_role_chosen_at_the_start_holds_for_later_rounds() {
    let e = env();
    orchestrating_claude(
        &e,
        r#"{"steps":[{"role":"coder","task":"write subtract"}]}"#,
        &format!("cat '{}'", fixture("claude", "basic-tool-call")),
    );
    let t = teams(&e, roles("codex"));
    let mut bad = request(&e);
    bad.choices = vec![RoleChoice {
        role: Role::Coder,
        agent: "cursor".into(),
        model: None,
    }];
    assert!(t.start(bad).await.is_err());
    assert!(t.list().is_empty());

    let mut chosen = request(&e);
    chosen.choices = vec![
        RoleChoice {
            role: Role::Orchestrator,
            agent: "claude".into(),
            model: Some("claude-opus-5-5".into()),
        },
        RoleChoice {
            role: Role::Coder,
            agent: "claude".into(),
            model: Some("claude-opus-5-5".into()),
        },
    ];
    let id = t.start(chosen).await.unwrap().id;
    let first = settled(&t, &id).await;
    assert_eq!(first.status, TeamStatus::Done, "{first:?}");
    t.follow_up(&id, "and negatives".into()).await.unwrap();
    let second = settled(&t, &id).await;
    assert_eq!(second.status, TeamStatus::Done, "{second:?}");
    let ran: Vec<(Role, Option<&str>)> = second
        .stages
        .iter()
        .map(|s| (s.role, s.model.as_deref()))
        .collect();
    assert_eq!(
        ran,
        [
            (Role::Orchestrator, Some("claude-opus-5-5")),
            (Role::Coder, Some("claude-opus-5-5"))
        ]
        .repeat(2)
    );
}

// A message arrives while the coder runs and the orchestrator then cannot plan: the coder takes
// the new work and the testing already planned still runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_the_orchestrator_cannot_plan_keeps_the_pending_steps() {
    let e = env();
    let plan = e.root.join("plan.jsonl");
    std::fs::write(
        &plan,
        format!(
            "{}\n",
            serde_json::json!({ "type": "result", "subtype": "success", "is_error": false,
                "result": r#"{"steps":[{"role":"coder","task":"write subtract"},{"role":"tester","task":"test it"}]}"# })
        ),
    )
    .unwrap();
    let release = e.root.join("release-coder");
    fake(
        &e.bin,
        "claude",
        &format!(
            r#"case "$*" in
  *'You are the orchestrator'*'negatives'*) exit 1 ;;
  *'You are the orchestrator'*) cat '{plan}' ;;
  *'You are the coder'*'write subtract'*) while [ ! -f '{release}' ]; do sleep 0.05; done; cat '{fx}' ;;
  *) cat '{fx}' ;;
esac"#,
            plan = plan.display(),
            release = release.display(),
            fx = fixture("claude", "basic-tool-call"),
        ),
    );
    let t = teams(&e, roles("codex"));
    let id = t.start(request(&e)).await.unwrap().id;
    wait_until(&t, &id, |t| {
        t.stages
            .iter()
            .any(|s| s.role == Role::Coder && s.session_id.is_some())
    });
    t.follow_up(&id, "negatives".into()).await.unwrap();
    std::fs::write(&release, "").unwrap();
    let done = wait_until(&t, &id, |t| {
        t.status != TeamStatus::Running && t.stages.iter().any(|s| s.round == 1)
    });
    let ran: Vec<Role> = done
        .stages
        .iter()
        .filter(|s| s.round == 1)
        .map(|s| s.role)
        .collect();
    assert_eq!(ran, vec![Role::Orchestrator, Role::Coder, Role::Tester]);
    assert!(
        done.plan_note.as_deref().unwrap().contains("pending steps"),
        "{done:?}"
    );
}
