//! `analyze` — parse raw commits into conventional commits, apply scope filters,
//! store them in shared state, and emit them (1.x `ConvertCommits`).

use moonlit_pdk::prelude::*;

use crate::convert::convert_all;
use crate::models::{check_shas, Commit, ConventionalCommit, SrShared};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct AnalyzeInput {
    /// Raw commits to parse, typically wired from the git plugin's `commits.details` output.
    commits: Vec<Commit>,
    /// Only keep commits whose scope is in this list. Omit to keep all scopes.
    include_scopes: Option<Vec<String>>,
    /// Drop commits whose scope is in this list. Omit to exclude none.
    exclude_scopes: Option<Vec<String>>,
    /// Keep commits that have no scope. Defaults to true.
    include_unscoped: bool,
}

impl Default for AnalyzeInput {
    fn default() -> Self {
        Self {
            commits: Vec::new(),
            include_scopes: None,
            exclude_scopes: None,
            include_unscoped: true,
        }
    }
}

#[derive(Default)]
pub struct Analyze;

/// Output published by `analyze`: the parsed conventional commits and their count.
#[derive(Serialize, schemars::JsonSchema)]
pub struct AnalyzeOutput {
    commits: Vec<ConventionalCommit>,
    #[serde(rename = "commitCount")]
    commit_count: i64,
}

impl Middleware for Analyze {
    const NAME: &'static str = "analyze";
    const DESCRIPTION: &'static str = "parse raw commits into conventional commits";
    type Input = AnalyzeInput;
    type Output = AnalyzeOutput;

    fn execute(&self, ctx: &Context, cfg: Self::Input) -> MiddlewareResult<Self::Output> {
        // Cleared first, so that a failure leaves no earlier step's commits behind.
        let shared = &ctx.state::<SrShared>().commits;
        shared.set(Vec::new());

        let filtered: Vec<ConventionalCommit> = convert_all(&cfg.commits)
            .into_iter()
            .filter(|c| keep(c, &cfg))
            .collect();
        if let Err(e) = check_shas(&filtered) {
            return MiddlewareResult::failure(e);
        }
        shared.set(filtered.clone());
        let count = filtered.len() as i64;
        MiddlewareResult::ok(AnalyzeOutput {
            commits: filtered,
            commit_count: count,
        })
    }
}

/// 1.x `CheckCommit`: unscoped -> includeUnscoped; else includeScopes (if any) wins,
/// then excludeScopes (if any), else keep. Scope comparison is case-sensitive (1.x).
fn keep(c: &ConventionalCommit, cfg: &AnalyzeInput) -> bool {
    match &c.scope {
        None => cfg.include_unscoped,
        Some(scope) => {
            if let Some(inc) = cfg.include_scopes.as_ref().filter(|v| !v.is_empty()) {
                return inc.iter().any(|s| s == scope);
            }
            if let Some(exc) = cfg.exclude_scopes.as_ref().filter(|v| !v.is_empty()) {
                return !exc.iter().any(|s| s == scope);
            }
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlit_pdk::testing::{run, MockHost};
    use serde_json::Value;

    fn cfg(json: Value) -> AnalyzeInput {
        moonlit_pdk::config::from_json_value(&json.to_string()).unwrap()
    }

    fn outputs(
        w: moonlit_pdk::bindings::MiddlewareResult,
    ) -> std::collections::HashMap<String, Value> {
        w.output
            .into_iter()
            .map(|(k, v)| (k, serde_json::from_str(&v).unwrap()))
            .collect()
    }

    #[test]
    fn converts_and_counts_and_writes_shared() {
        let shared = SrShared::default();
        let host = MockHost::new();
        let ctx = Context::new(&host, "/w".into(), "s".into()).with_state(&shared);
        let c = cfg(serde_json::json!({
            "commits": [
                { "sha": "aaaaaaa1", "date": "2026-01-01T00:00:00Z", "message": "feat: a" },
                { "sha": "bbbbbbb1", "date": "2026-01-02T00:00:00Z", "message": "chore: b" }
            ]
        }));
        let w = run(&Analyze, &ctx, c).into_wit();
        assert!(w.successful);
        let out = outputs(w);
        assert_eq!(out["commitCount"], serde_json::json!(2));
        assert_eq!(out["commits"].as_array().unwrap().len(), 2);
        assert_eq!(out["commits"][0]["type"], "feat");
        // shared state now holds the two parsed commits
        assert_eq!(shared.commits.get().len(), 2);
    }

    #[test]
    fn drops_unscoped_when_include_unscoped_false() {
        let shared = SrShared::default();
        let host = MockHost::new();
        let ctx = Context::new(&host, "/w".into(), "s".into()).with_state(&shared);
        let c = cfg(serde_json::json!({
            "includeUnscoped": false,
            "commits": [
                { "sha": "a1", "date": "2026-01-01T00:00:00Z", "message": "feat: no scope" },
                { "sha": "b1", "date": "2026-01-01T00:00:00Z", "message": "feat(cli): scoped" }
            ]
        }));
        let w = run(&Analyze, &ctx, c).into_wit();
        let out = outputs(w);
        assert_eq!(out["commitCount"], serde_json::json!(1));
        assert_eq!(out["commits"][0]["scope"], "cli");
    }

    #[test]
    fn include_scopes_takes_precedence_over_exclude_scopes() {
        let shared = SrShared::default();
        let host = MockHost::new();
        let ctx = Context::new(&host, "/w".into(), "s".into()).with_state(&shared);
        let c = cfg(serde_json::json!({
            "includeScopes": ["cli"],
            "excludeScopes": ["cli"],
            "commits": [
                { "sha": "a1", "date": "2026-01-01T00:00:00Z", "message": "feat(cli): kept" },
                { "sha": "b1", "date": "2026-01-01T00:00:00Z", "message": "feat(api): dropped" }
            ]
        }));
        let w = run(&Analyze, &ctx, c).into_wit();
        let out = outputs(w);
        assert_eq!(out["commitCount"], serde_json::json!(1));
        assert_eq!(out["commits"][0]["scope"], "cli");
    }

    #[test]
    fn empty_commits_succeed_with_zero_count() {
        let shared = SrShared::default();
        let host = MockHost::new();
        let ctx = Context::new(&host, "/w".into(), "s".into()).with_state(&shared);
        let w = run(&Analyze, &ctx, AnalyzeInput::default()).into_wit();
        assert!(w.successful);
        let out = outputs(w);
        assert_eq!(out["commitCount"], serde_json::json!(0));
    }

    #[test]
    fn a_sha_that_is_not_hexadecimal_fails_and_shares_nothing() {
        for (sha, named) in [
            ("not-a-sha", "not-a-sha"),
            ("abc123g", "abc123g"),
            ("abc 123", "abc 123"),
            ("abc\n123", "abc\\n123"),
        ] {
            let shared = SrShared::default();
            shared.commits.set(vec![ConventionalCommit::default()]);
            let host = MockHost::new();
            let ctx = Context::new(&host, "/w".into(), "s".into()).with_state(&shared);
            let c = cfg(serde_json::json!({
                "commits": [
                    { "sha": "abc1234", "date": "2026-01-01T00:00:00Z", "message": "feat: a" },
                    { "sha": sha, "date": "2026-01-02T00:00:00Z", "message": "feat: b" },
                    { "sha": "second-bad", "date": "2026-01-03T00:00:00Z", "message": "feat: c" }
                ]
            }));
            let w = run(&Analyze, &ctx, c).into_wit();
            assert!(!w.successful, "{sha:?} must fail");
            assert_eq!(
                w.error_message,
                Some(format!(
                    "Invalid commit sha '{named}': expected only hexadecimal digits"
                ))
            );
            assert!(shared.commits.get().is_empty());
        }
    }

    #[test]
    fn hexadecimal_and_omitted_shas_are_accepted() {
        let shared = SrShared::default();
        let host = MockHost::new();
        let ctx = Context::new(&host, "/w".into(), "s".into()).with_state(&shared);
        let c = cfg(serde_json::json!({
            "commits": [
                { "sha": "0123456789abcdefABCDEF", "message": "feat: a" },
                { "message": "feat: b" }
            ]
        }));
        let w = run(&Analyze, &ctx, c).into_wit();
        assert!(w.successful, "failed: {:?}", w.error_message);
        assert_eq!(shared.commits.get().len(), 2);
    }

    #[test]
    fn a_commit_dropped_by_scope_is_not_checked() {
        let shared = SrShared::default();
        let host = MockHost::new();
        let ctx = Context::new(&host, "/w".into(), "s".into()).with_state(&shared);
        let c = cfg(serde_json::json!({
            "excludeScopes": ["api"],
            "commits": [
                { "sha": "abc1234", "message": "feat(cli): kept" },
                { "sha": "not-a-sha", "message": "feat(api): dropped" }
            ]
        }));
        let w = run(&Analyze, &ctx, c).into_wit();
        assert!(w.successful, "failed: {:?}", w.error_message);
        assert_eq!(outputs(w)["commitCount"], serde_json::json!(1));
    }
}
