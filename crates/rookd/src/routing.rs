//! Agent routing: which agent and model takes each workflow role of a task, given the task's tags
//! and complexity and how much plan capacity each subscription has left.
//!
//! The profiles are data in `config/agent-roles.json` (embedded here, so the daemon and the repo
//! check read the same file). A file at `$ROOK_HOME/agent-roles.json` replaces them when present,
//! and is validated on every use. `docs/AGENT_ROLES.md` explains the rules; the TypeScript
//! `resolveRoles` in `tools/checks/src/agent-roles.ts` is the reference this module follows.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use rook_protocol::{PlanUsageSnapshot, PlanWindow, Provider};
use serde::{Deserialize, Serialize};

/// The profiles that ship with Rook.
pub const EMBEDDED: &str = include_str!("../../../config/agent-roles.json");

/// Agents Rook can start a session for today (a structured adapter exists).
const RUNNABLE: [&str; 4] = ["claude", "codex", "grok", "antigravity"];
/// Cloud agents that may take a workflow role. Local models are for RAG only.
const ALLOWED_AGENTS: [&str; 6] = ["claude", "codex", "cursor", "gemini", "antigravity", "grok"];
const OMITTED_AGENTS: [&str; 1] = ["junie"];
const RAG_ONLY_AGENTS: [&str; 2] = ["local", "generic"];
const EFFORTS: [&str; 3] = ["low", "medium", "high"];

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Orchestrator,
    Planner,
    Coder,
    Tester,
    Reviewer,
}

impl Role {
    pub const ALL: [Role; 5] = [
        Role::Orchestrator,
        Role::Planner,
        Role::Coder,
        Role::Tester,
        Role::Reviewer,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Role::Orchestrator => "orchestrator",
            Role::Planner => "planner",
            Role::Coder => "coder",
            Role::Tester => "tester",
            Role::Reviewer => "reviewer",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Window {
    FiveHour,
    Weekly,
}

impl Window {
    fn name(self) -> &'static str {
        match self {
            Window::FiveHour => "fiveHour",
            Window::Weekly => "weekly",
        }
    }
}

/// How hard a task is. `High` counts as the `hard` tag, which unlocks the candidates tagged for it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Complexity {
    Low,
    Standard,
    High,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RolesConfig {
    pub version: u32,
    pub default_profile: String,
    pub switch_at_utilization: f32,
    #[serde(default)]
    pub auto_switch: Vec<AutoSwitch>,
    pub profiles: BTreeMap<String, Profile>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AutoSwitch {
    pub when: When,
    pub profile: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum When {
    Usage {
        agent: String,
        window: Window,
        #[serde(rename = "atLeast")]
        at_least: f32,
    },
    Tag {
        tag: String,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub description: String,
    pub roles: BTreeMap<Role, RoleSpec>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoleSpec {
    pub candidates: Vec<Candidate>,
    /// How many candidates run side by side (default 1).
    pub parallel: Option<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub agent: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Eligible only when the task carries one of these tags.
    pub for_tags: Option<Vec<String>>,
}

/// Plan-window utilization as a fraction (0–1), per agent. Missing means not exposed.
pub type Capacity = HashMap<String, HashMap<Window, f32>>;

fn parallel_of(spec: &RoleSpec) -> usize {
    spec.parallel.unwrap_or(1) as usize
}

/// The vendor behind an agent: the reviewer must come from another vendor than the coder.
pub fn vendor_of(agent: &str) -> &str {
    match agent {
        "claude" => "anthropic",
        "codex" => "openai",
        "grok" => "xai",
        "gemini" | "antigravity" => "google",
        "junie" => "jetbrains",
        "cursor" => "cursor",
        other => other,
    }
}

/// Everything the config must satisfy, as messages (empty when it is valid). Mirrors
/// `validateRoles` in the repo check.
pub fn validate(cfg: &RolesConfig) -> Vec<String> {
    let mut v = Vec::new();
    if cfg.version != 1 {
        v.push(format!("version must be 1 (got {})", cfg.version));
    }
    if !cfg.profiles.contains_key(&cfg.default_profile) {
        v.push(format!(
            "defaultProfile \"{}\" is not a defined profile",
            cfg.default_profile
        ));
    }
    if !(cfg.switch_at_utilization > 0.0 && cfg.switch_at_utilization <= 1.0) {
        v.push(format!(
            "switchAtUtilization must be in (0, 1] (got {})",
            cfg.switch_at_utilization
        ));
    }
    for (i, rule) in cfg.auto_switch.iter().enumerate() {
        if !cfg.profiles.contains_key(&rule.profile) {
            v.push(format!(
                "autoSwitch[{i}] targets unknown profile \"{}\"",
                rule.profile
            ));
        }
        if let When::Usage {
            agent, at_least, ..
        } = &rule.when
        {
            if !ALLOWED_AGENTS.contains(&agent.as_str()) {
                v.push(format!("autoSwitch[{i}] unknown agent \"{agent}\""));
            }
            if !(*at_least > 0.0 && *at_least <= 1.0) {
                v.push(format!("autoSwitch[{i}] atLeast must be in (0, 1]"));
            }
        }
    }
    for (name, profile) in &cfg.profiles {
        for role in Role::ALL {
            if !profile.roles.contains_key(&role) {
                v.push(format!("{name}: missing role \"{}\"", role.name()));
            }
        }
        for (role, spec) in &profile.roles {
            let where_ = format!("{name}.{}", role.name());
            let parallel = parallel_of(spec);
            if spec.parallel == Some(0) {
                v.push(format!("{where_}: parallel must be a positive integer"));
            }
            let mut seen: Vec<(&str, Option<&str>)> = Vec::new();
            for c in &spec.candidates {
                let agent = c.agent.as_str();
                if RAG_ONLY_AGENTS.contains(&agent) {
                    v.push(format!(
                        "{where_}: \"{agent}\" is reserved for local RAG and cannot take a workflow role"
                    ));
                } else if OMITTED_AGENTS.contains(&agent) {
                    v.push(format!(
                        "{where_}: \"{agent}\" is omitted for now and cannot take a workflow role"
                    ));
                } else if !ALLOWED_AGENTS.contains(&agent) {
                    v.push(format!("{where_}: unknown agent \"{agent}\""));
                }
                if let Some(e) = c.effort.as_deref().filter(|e| !EFFORTS.contains(e)) {
                    v.push(format!("{where_}: unknown effort \"{e}\""));
                }
                if c.for_tags.as_ref().is_some_and(Vec::is_empty) {
                    v.push(format!("{where_}: forTags must not be empty"));
                }
                let key = (agent, c.model.as_deref());
                if seen.contains(&key) && c.for_tags.is_none() {
                    v.push(format!(
                        "{where_}: duplicate candidate {agent}/{}",
                        c.model.as_deref().unwrap_or("default")
                    ));
                }
                seen.push(key);
            }
            let always = spec
                .candidates
                .iter()
                .filter(|c| c.for_tags.is_none())
                .count();
            if always < parallel + 1 {
                v.push(format!(
                    "{where_}: needs {} untagged candidates (primary + fallback)",
                    parallel + 1
                ));
            }
        }
        // The reviewer must never share a vendor with whoever wrote the code.
        if let (Some(coder), Some(reviewer)) = (
            profile.roles.get(&Role::Coder),
            profile.roles.get(&Role::Reviewer),
        ) {
            let need = parallel_of(reviewer) + 1;
            for c in &coder.candidates {
                let others = reviewer
                    .candidates
                    .iter()
                    .filter(|r| r.for_tags.is_none() && vendor_of(&r.agent) != vendor_of(&c.agent))
                    .count();
                if others < need {
                    v.push(format!(
                        "{name}: reviewer needs {need} untagged candidates from a vendor other than {} (coder {}/{})",
                        vendor_of(&c.agent),
                        c.agent,
                        c.model.as_deref().unwrap_or("default")
                    ));
                }
            }
        }
    }
    v
}

/// The config in force: `$ROOK_HOME/agent-roles.json` when the user has one, else the shipped
/// profiles. A user file that does not parse or validate is an error, not a silent fallback.
pub fn load(user_file: Option<&Path>) -> Result<RolesConfig, String> {
    let (text, source) = match user_file.map(|p| (p, std::fs::read_to_string(p))) {
        Some((path, Ok(text))) => (text, path.display().to_string()),
        Some((_, Err(e))) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("could not read the roles file: {e}"));
        }
        _ => (EMBEDDED.to_string(), "the built-in profiles".to_string()),
    };
    let cfg: RolesConfig = serde_json::from_str(&text).map_err(|e| format!("{source}: {e}"))?;
    let problems = validate(&cfg);
    if problems.is_empty() {
        Ok(cfg)
    } else {
        Err(format!("{source}: {}", problems.join("; ")))
    }
}

/// Plan capacity per agent from the plan snapshots the store keeps. Claude's windows come from
/// Anthropic and Codex's from OpenAI; the other agents expose none (they count as unlimited here).
pub fn capacity(plans: &[PlanUsageSnapshot]) -> Capacity {
    let mut cap: Capacity = HashMap::new();
    for p in plans {
        let agent = match p.provider {
            Provider::Anthropic => "claude",
            Provider::Openai => "codex",
            _ => continue,
        };
        let window = match p.window {
            PlanWindow::FiveHour => Window::FiveHour,
            PlanWindow::Weekly => Window::Weekly,
            _ => continue,
        };
        let Some(pct) = p.used_pct else { continue };
        let fraction = (pct / 100.0).clamp(0.0, 1.0);
        let slot = cap
            .entry(agent.to_string())
            .or_default()
            .entry(window)
            .or_insert(0.0);
        *slot = slot.max(fraction);
    }
    cap
}

/// The tags a task routes by: its own, plus `hard` for high complexity.
pub fn routing_tags(tags: &[String], complexity: Option<Complexity>) -> Vec<String> {
    let mut out: Vec<String> = tags.to_vec();
    if complexity == Some(Complexity::High) && !out.iter().any(|t| t == "hard") {
        out.push("hard".into());
    }
    out
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Skip {
    pub candidate: Candidate,
    /// Why this candidate was not used, in words a person can act on.
    pub reason: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Assignment {
    pub picks: Vec<Candidate>,
    /// True when a pick is not the role's first eligible candidate.
    pub fallback: bool,
    /// True when fewer candidates than `parallel` can take the role.
    pub exhausted: bool,
    pub skipped: Vec<Skip>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Resolution {
    pub profile: String,
    pub reason: String,
    pub roles: BTreeMap<Role, Assignment>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RoutingError {
    UnknownProfile(String),
}

impl std::fmt::Display for RoutingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RoutingError::UnknownProfile(name) => write!(f, "unknown profile \"{name}\""),
        }
    }
}

/// Which profile a task uses: the explicit one, else the first matching `autoSwitch` rule, else
/// the default. Returns the profile name and why it was chosen.
pub fn select_profile(
    cfg: &RolesConfig,
    explicit: Option<&str>,
    tags: &[String],
    capacity: &Capacity,
) -> Result<(String, String), RoutingError> {
    if let Some(name) = explicit {
        if !cfg.profiles.contains_key(name) {
            return Err(RoutingError::UnknownProfile(name.into()));
        }
        return Ok((name.into(), "chosen by you".into()));
    }
    for rule in &cfg.auto_switch {
        match &rule.when {
            When::Tag { tag } if tags.contains(tag) => {
                return Ok((rule.profile.clone(), format!("task tagged \"{tag}\"")));
            }
            When::Usage {
                agent,
                window,
                at_least,
            } => {
                let used = capacity
                    .get(agent)
                    .and_then(|w| w.get(window))
                    .copied()
                    .unwrap_or(0.0);
                if used >= *at_least {
                    return Ok((
                        rule.profile.clone(),
                        format!(
                            "{agent} {} usage at {}%",
                            window.name(),
                            (used * 100.0).round()
                        ),
                    ));
                }
            }
            When::Tag { .. } => {}
        }
    }
    Ok((cfg.default_profile.clone(), "default".into()))
}

/// The agent's first plan window at or over the switch point, if any.
fn exhausted_window(agent: &str, capacity: &Capacity, limit: f32) -> Option<(Window, f32)> {
    let windows = capacity.get(agent)?;
    [Window::FiveHour, Window::Weekly]
        .into_iter()
        .find_map(|w| windows.get(&w).filter(|u| **u >= limit).map(|u| (w, *u)))
}

/// Pick the agent(s) for every role of `profile_name`: eligible candidates (tags, reviewer vendor),
/// then the ones that can run now (an agent with a window at the switch point, or without an
/// adapter, is skipped). The reviewer never shares a vendor with the coder's picks.
pub fn resolve_profile(
    cfg: &RolesConfig,
    profile_name: &str,
    reason: &str,
    tags: &[String],
    capacity: &Capacity,
) -> Result<Resolution, RoutingError> {
    let profile = cfg
        .profiles
        .get(profile_name)
        .ok_or_else(|| RoutingError::UnknownProfile(profile_name.into()))?;
    let mut roles = BTreeMap::new();
    let mut coder_vendors: Vec<String> = Vec::new();
    for role in Role::ALL {
        let Some(spec) = profile.roles.get(&role) else {
            roles.insert(
                role,
                Assignment {
                    picks: vec![],
                    fallback: false,
                    exhausted: true,
                    skipped: vec![],
                },
            );
            continue;
        };
        let want = parallel_of(spec);
        let mut skipped = Vec::new();
        let mut eligible: Vec<&Candidate> = Vec::new();
        for c in &spec.candidates {
            if let Some(needed) = c
                .for_tags
                .as_ref()
                .filter(|needed| !needed.iter().any(|t| tags.contains(t)))
            {
                skipped.push(Skip {
                    candidate: c.clone(),
                    reason: format!("only for tasks tagged {}", needed.join(" or ")),
                });
                continue;
            }
            if role == Role::Reviewer && coder_vendors.iter().any(|v| v == vendor_of(&c.agent)) {
                skipped.push(Skip {
                    candidate: c.clone(),
                    reason: "same vendor as the coder".into(),
                });
                continue;
            }
            eligible.push(c);
        }
        let mut usable: Vec<usize> = Vec::new();
        for (i, c) in eligible.iter().enumerate() {
            if usable.len() == want {
                break;
            }
            if !RUNNABLE.contains(&c.agent.as_str()) {
                skipped.push(Skip {
                    candidate: (*c).clone(),
                    reason: format!("no structured adapter for {} yet", c.agent),
                });
            } else if let Some((w, used)) =
                exhausted_window(&c.agent, capacity, cfg.switch_at_utilization)
            {
                skipped.push(Skip {
                    candidate: (*c).clone(),
                    reason: format!(
                        "{} {} window at {}% (switches at {}%)",
                        c.agent,
                        w.name(),
                        (used * 100.0).round(),
                        (cfg.switch_at_utilization * 100.0).round()
                    ),
                });
            } else {
                usable.push(i);
            }
        }
        let picks: Vec<Candidate> = usable.iter().map(|&i| eligible[i].clone()).collect();
        let fallback = usable.iter().enumerate().any(|(pos, &i)| pos != i);
        if role == Role::Coder {
            coder_vendors = picks
                .iter()
                .map(|p| vendor_of(&p.agent).to_string())
                .collect();
        }
        roles.insert(
            role,
            Assignment {
                exhausted: picks.len() < want,
                picks,
                fallback,
                skipped,
            },
        );
    }
    Ok(Resolution {
        profile: profile_name.into(),
        reason: reason.into(),
        roles,
    })
}

/// Select the profile for a task, then resolve its roles.
pub fn resolve(
    cfg: &RolesConfig,
    explicit: Option<&str>,
    tags: &[String],
    capacity: &Capacity,
) -> Result<Resolution, RoutingError> {
    let (profile, reason) = select_profile(cfg, explicit, tags, capacity)?;
    resolve_profile(cfg, &profile, &reason, tags, capacity)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> RolesConfig {
        serde_json::from_str(EMBEDDED).unwrap()
    }

    fn tags(t: &[&str]) -> Vec<String> {
        t.iter().map(|s| s.to_string()).collect()
    }

    fn usage(agent: &str, window: Window, used: f32) -> Capacity {
        HashMap::from([(agent.to_string(), HashMap::from([(window, used)]))])
    }

    fn picks(r: &Resolution, role: Role) -> Vec<(String, Option<String>)> {
        r.roles[&role]
            .picks
            .iter()
            .map(|c| (c.agent.clone(), c.model.clone()))
            .collect()
    }

    fn candidate(agent: &str, model: Option<&str>) -> Candidate {
        Candidate {
            agent: agent.into(),
            model: model.map(Into::into),
            effort: None,
            for_tags: None,
        }
    }

    #[test]
    fn the_shipped_profiles_are_valid() {
        assert_eq!(validate(&cfg()), Vec::<String>::new());
    }

    #[test]
    fn a_reviewer_from_the_coders_vendor_is_rejected() {
        let mut c = cfg();
        let balanced = c.profiles.get_mut("balanced").unwrap();
        balanced.roles.get_mut(&Role::Reviewer).unwrap().candidates = vec![
            candidate("claude", Some("claude-sonnet-5-5")),
            candidate("claude", Some("claude-haiku-5-5")),
        ];
        let problems = validate(&c);
        assert!(
            problems
                .iter()
                .any(|m| m.contains("from a vendor other than anthropic")),
            "{problems:?}"
        );
    }

    #[test]
    fn local_models_and_omitted_agents_cannot_take_a_role() {
        let mut c = cfg();
        let spec = c
            .profiles
            .get_mut("balanced")
            .unwrap()
            .roles
            .get_mut(&Role::Tester)
            .unwrap();
        spec.candidates.push(candidate("local", None));
        spec.candidates.push(candidate("junie", None));
        let problems = validate(&c).join("\n");
        assert!(problems.contains("reserved for local RAG"), "{problems}");
        assert!(problems.contains("omitted for now"), "{problems}");
    }

    #[test]
    fn a_standard_task_gets_sonnet_and_a_high_complexity_one_gets_opus() {
        let c = cfg();
        let plain = resolve(&c, None, &[], &HashMap::new()).unwrap();
        assert_eq!(plain.profile, "balanced");
        assert_eq!(plain.reason, "default");
        assert_eq!(
            picks(&plain, Role::Coder),
            vec![("claude".into(), Some("claude-sonnet-5-5".into()))]
        );
        let hard = resolve(
            &c,
            None,
            &routing_tags(&[], Some(Complexity::High)),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(
            picks(&hard, Role::Coder),
            vec![("claude".into(), Some("claude-opus-5-5".into()))]
        );
    }

    #[test]
    fn the_reviewer_is_never_the_coders_vendor() {
        let r = resolve(&cfg(), None, &[], &HashMap::new()).unwrap();
        // Coder is Claude (Anthropic): the reviewer falls to Codex (OpenAI), the first other vendor.
        assert_eq!(picks(&r, Role::Reviewer)[0].0, "codex");
    }

    #[test]
    fn a_critical_task_switches_to_the_quality_profile_with_two_reviewers() {
        let r = resolve(&cfg(), None, &tags(&["critical"]), &HashMap::new()).unwrap();
        assert_eq!(r.profile, "quality");
        assert_eq!(r.reason, "task tagged \"critical\"");
        assert_eq!(r.roles[&Role::Reviewer].picks.len(), 2);
    }

    #[test]
    fn claude_weekly_usage_at_seventy_percent_switches_to_save_claude() {
        let r = resolve(&cfg(), None, &[], &usage("claude", Window::Weekly, 0.72)).unwrap();
        assert_eq!(r.profile, "save-claude");
        assert_eq!(r.reason, "claude weekly usage at 72%");
        assert_eq!(picks(&r, Role::Coder)[0].0, "codex");
    }

    #[test]
    fn a_window_at_the_switch_point_moves_the_role_to_its_fallback_and_says_why() {
        // Five-hour window at 90% (over 85%): Claude cannot take the coder role now, and only the
        // weekly window switches the profile.
        let r = resolve(&cfg(), None, &[], &usage("claude", Window::FiveHour, 0.9)).unwrap();
        assert_eq!(r.profile, "balanced");
        let coder = &r.roles[&Role::Coder];
        assert_eq!(picks(&r, Role::Coder)[0].0, "codex");
        assert!(coder.fallback);
        assert!(!coder.exhausted);
        assert!(
            coder
                .skipped
                .iter()
                .any(|s| s.reason == "claude fiveHour window at 90% (switches at 85%)"),
            "{:?}",
            coder.skipped
        );
    }

    #[test]
    fn a_role_with_no_candidate_left_is_exhausted() {
        let mut c = cfg();
        let spec = c
            .profiles
            .get_mut("balanced")
            .unwrap()
            .roles
            .get_mut(&Role::Planner)
            .unwrap();
        spec.candidates = vec![
            candidate("claude", None),
            candidate("claude", Some("claude-haiku-5-5")),
        ];
        let r = resolve(
            &c,
            Some("balanced"),
            &[],
            &usage("claude", Window::FiveHour, 0.99),
        )
        .unwrap();
        assert!(r.roles[&Role::Planner].picks.is_empty());
        assert!(r.roles[&Role::Planner].exhausted);
    }

    #[test]
    fn the_planner_is_antigravity_now_that_it_has_an_adapter() {
        let r = resolve(&cfg(), Some("save-claude"), &[], &HashMap::new()).unwrap();
        // Planner is Antigravity first, and it runs now (in plan mode).
        assert_eq!(picks(&r, Role::Planner)[0].0, "antigravity");
        assert!(
            !r.roles[&Role::Planner]
                .skipped
                .iter()
                .any(|s| s.reason.contains("antigravity"))
        );
    }

    #[test]
    fn gemini_cli_has_no_adapter_because_its_models_run_through_antigravity() {
        // Gemini CLI does not serve personal Google accounts; its models run through Antigravity.
        assert!(!RUNNABLE.contains(&"gemini"));
        assert!(RUNNABLE.contains(&"antigravity"));
    }

    #[test]
    fn a_tagged_candidate_is_only_used_for_its_tag() {
        let r = resolve(&cfg(), None, &[], &HashMap::new()).unwrap();
        assert!(
            r.roles[&Role::Coder]
                .skipped
                .iter()
                .any(|s| s.reason == "only for tasks tagged hard")
        );
    }

    #[test]
    fn an_explicit_profile_wins_and_an_unknown_one_is_an_error() {
        let c = cfg();
        let r = resolve(&c, Some("quality"), &[], &HashMap::new()).unwrap();
        assert_eq!(r.reason, "chosen by you");
        assert_eq!(
            resolve(&c, Some("nope"), &[], &HashMap::new()).unwrap_err(),
            RoutingError::UnknownProfile("nope".into())
        );
    }

    #[test]
    fn capacity_comes_from_claude_and_codex_plan_windows_only() {
        let snap = |provider, used| PlanUsageSnapshot {
            provider,
            account: "default".into(),
            plan: None,
            window: PlanWindow::Weekly,
            used_pct: Some(used),
            used: None,
            limit: None,
            unit: None,
            resets_at: None,
            observed_at: 0,
            source: rook_protocol::UsageSource::Reported,
        };
        let cap = capacity(&[
            snap(Provider::Anthropic, 74.0),
            snap(Provider::Cursor, 99.0),
        ]);
        assert!((cap["claude"][&Window::Weekly] - 0.74).abs() < 1e-6);
        assert!(!cap.contains_key("cursor"));
    }

    #[test]
    fn a_user_file_replaces_the_profiles_and_a_bad_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agent-roles.json");
        assert!(load(Some(&file)).is_ok(), "no file: the shipped profiles");
        let opus = r#"{ "agent": "claude", "model": "claude-opus-5-5", "forTags": ["hard"] }"#;
        let bad = EMBEDDED.replacen(opus, r#"{ "agent": "local" }"#, 1);
        assert_ne!(bad, EMBEDDED, "the replacement must apply");
        std::fs::write(&file, bad).unwrap();
        let err = load(Some(&file)).unwrap_err();
        assert!(err.contains("reserved for local RAG"), "{err}");
    }
}
