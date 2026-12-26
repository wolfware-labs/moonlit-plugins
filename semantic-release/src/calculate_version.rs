//! `calculate-version` — compute the next semantic version from a base version,
//! branch prerelease mapping, and the commit set. Fully offline.

use std::collections::BTreeMap;

use globset::Glob;
use moonlit_pdk::prelude::*;
use semver::Version;

use crate::models::{ConventionalCommit, SrShared};
use crate::version::{
    calculate_next, check_label, with_metadata, with_prerelease, without_metadata, AnalyzerConfig,
};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct CalculateVersionInput {
    /// Version used when there is no base version to bump from. Defaults to "1.0.0".
    initial_version: String,
    /// Current version to bump. Omit to derive from the initial version.
    base_version: Option<String>,
    /// Branch name, matched against `prereleaseMappings` for prerelease labels.
    branch: String,
    /// Commits to analyze. Omit to use the commits stored by the `analyze` step.
    commits: Option<Vec<ConventionalCommit>>,
    /// Rules mapping commit types/scopes to version bumps.
    conventional_commit_rules: AnalyzerConfig,
    /// Branch-name → prerelease-label map (e.g. "develop" → "beta").
    prerelease_mappings: BTreeMap<String, String>,
}

impl Default for CalculateVersionInput {
    fn default() -> Self {
        Self {
            initial_version: "1.0.0".to_string(),
            base_version: None,
            branch: String::new(),
            commits: None,
            conventional_commit_rules: AnalyzerConfig::create_default(),
            prerelease_mappings: BTreeMap::new(),
        }
    }
}

#[derive(Default)]
pub struct CalculateVersion;

/// Output published by `calculate-version`. When there is no new version only
/// `hasNewVersion` is present; the version fields appear on the new-version path.
#[derive(Serialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CalculateVersionOutput {
    has_new_version: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_full_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_prerelease: Option<bool>,
}

impl Middleware for CalculateVersion {
    const NAME: &'static str = "calculate-version";
    const DESCRIPTION: &'static str = "calculate the next semantic version";
    type Input = CalculateVersionInput;
    type Output = CalculateVersionOutput;

    fn execute(&self, ctx: &Context, cfg: Self::Input) -> MiddlewareResult<Self::Output> {
        let commits = cfg
            .commits
            .clone()
            .unwrap_or_else(|| ctx.state::<SrShared>().commits.get());
        if commits.is_empty() {
            return MiddlewareResult::failure("No commits provided for version calculation.");
        }

        let next = match next_version(&cfg, &commits) {
            Ok(next) => next,
            Err(e) => return MiddlewareResult::failure(e),
        };

        match next {
            None => MiddlewareResult::ok(CalculateVersionOutput {
                has_new_version: false,
                ..Default::default()
            }),
            Some(v) => {
                let next_version = without_metadata(v.clone()).to_string();
                let next_full = v.to_string();
                let is_pre = !v.pre.is_empty();
                MiddlewareResult::ok(CalculateVersionOutput {
                    has_new_version: true,
                    next_version: Some(next_version),
                    next_full_version: Some(next_full),
                    is_prerelease: Some(is_pre),
                })
            }
        }
    }
}

/// The next version with its build metadata, or `None` when the commits imply no
/// bump. An error is the step's failure message. Every label in the mappings is
/// checked, not only the branch's own, so a bad one fails before its first
/// prerelease. `commits` is guaranteed non-empty.
fn next_version(
    cfg: &CalculateVersionInput,
    commits: &[ConventionalCommit],
) -> Result<Option<Version>, String> {
    for label in cfg
        .prerelease_mappings
        .values()
        .filter_map(|v| non_empty(v))
    {
        check_label(label)?;
    }
    let suffix = resolve_suffix(&cfg.prerelease_mappings, &cfg.branch);

    let next = match cfg.base_version.as_deref().and_then(non_empty) {
        None => {
            let initial = Version::parse(&cfg.initial_version)
                .map_err(|e| format!("Invalid initialVersion '{}': {e}", cfg.initial_version))?;
            Some(match suffix {
                Some(label) => with_prerelease(initial, label, 1)?,
                None => initial,
            })
        }
        Some(raw) => {
            let base =
                Version::parse(raw).map_err(|e| format!("Invalid baseVersion '{raw}': {e}"))?;
            calculate_next(&base, commits, suffix, &cfg.conventional_commit_rules)?
        }
    };
    next.map(|v| with_metadata(v, &newest_sha_metadata(commits)))
        .transpose()
}

/// `sha-<7 chars of the newest-by-date commit>`. Unparseable dates sort earliest
/// (they never win a tie over a parseable newer commit); ties resolve to the last
/// in input order (`max_by_key` semantics). `commits` is guaranteed non-empty.
fn newest_sha_metadata(commits: &[ConventionalCommit]) -> String {
    let newest = commits
        .iter()
        .max_by_key(|c| chrono::DateTime::parse_from_rfc3339(&c.date).ok())
        .expect("commits is non-empty");
    format!("sha-{:.7}", newest.sha)
}

/// Exact key wins (empty value -> stable/None); otherwise the alphabetically-first
/// glob (BTreeMap iterates in sorted order) that matches `branch`.
fn resolve_suffix<'a>(map: &'a BTreeMap<String, String>, branch: &str) -> Option<&'a str> {
    if let Some(v) = map.get(branch) {
        return non_empty(v);
    }
    for (pattern, v) in map {
        if let Ok(glob) = Glob::new(pattern) {
            if glob.compile_matcher().is_match(branch) {
                return non_empty(v);
            }
        }
    }
    None
}

fn non_empty(v: &str) -> Option<&str> {
    (!v.trim().is_empty()).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlit_pdk::testing::{run, MockHost};
    use serde_json::Value;

    fn cfg(json: Value) -> CalculateVersionInput {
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
    fn ctx_run(
        shared: &SrShared,
        c: CalculateVersionInput,
    ) -> moonlit_pdk::bindings::MiddlewareResult {
        let host = MockHost::new();
        let ctx = Context::new(&host, "/w".into(), "s".into()).with_state(shared);
        run(&CalculateVersion, &ctx, c).into_wit()
    }
    fn commit(sha: &str, kind: &str, date: &str) -> Value {
        serde_json::json!({ "sha": sha, "type": kind, "date": date })
    }

    #[test]
    fn empty_commits_fail_with_exact_message() {
        let shared = SrShared::default();
        let w = ctx_run(&shared, CalculateVersionInput::default());
        assert!(!w.successful);
        assert_eq!(
            w.error_message.as_deref(),
            Some("No commits provided for version calculation.")
        );
    }

    #[test]
    fn first_release_stable_emits_initial_version() {
        let shared = SrShared::default();
        let c = cfg(
            serde_json::json!({ "commits": [commit("abc1234def", "chore", "2026-01-01T00:00:00Z")] }),
        );
        let w = ctx_run(&shared, c);
        let out = outputs(w);
        assert_eq!(out["hasNewVersion"], serde_json::json!(true));
        assert_eq!(out["nextVersion"], "1.0.0");
        assert_eq!(out["nextFullVersion"], "1.0.0+sha-abc1234");
        assert_eq!(out["isPrerelease"], serde_json::json!(false));
    }

    #[test]
    fn first_release_mapped_label_is_prerelease() {
        let shared = SrShared::default();
        let c = cfg(serde_json::json!({
            "branch": "develop",
            "prereleaseMappings": { "develop": "beta" },
            "commits": [commit("abc1234def", "chore", "2026-01-01T00:00:00Z")]
        }));
        let out = outputs(ctx_run(&shared, c));
        assert_eq!(out["nextVersion"], "1.0.0-beta.1");
        assert_eq!(out["nextFullVersion"], "1.0.0-beta.1+sha-abc1234");
        assert_eq!(out["isPrerelease"], serde_json::json!(true));
    }

    #[test]
    fn no_bump_emits_has_new_version_false_only() {
        let shared = SrShared::default();
        let c = cfg(serde_json::json!({
            "baseVersion": "1.2.3",
            "commits": [commit("abc1234def", "chore", "2026-01-01T00:00:00Z")]
        }));
        let out = outputs(ctx_run(&shared, c));
        assert_eq!(out["hasNewVersion"], serde_json::json!(false));
        assert!(!out.contains_key("nextVersion"));
    }

    #[test]
    fn feat_bump_from_base() {
        let shared = SrShared::default();
        let c = cfg(serde_json::json!({
            "baseVersion": "1.2.3",
            "commits": [commit("abc1234def", "feat", "2026-01-01T00:00:00Z")]
        }));
        let out = outputs(ctx_run(&shared, c));
        assert_eq!(out["nextVersion"], "1.3.0");
        assert_eq!(out["nextFullVersion"], "1.3.0+sha-abc1234");
    }

    #[test]
    fn commits_fall_back_to_shared_state() {
        let shared = SrShared::default();
        shared.commits.set(vec![crate::models::ConventionalCommit {
            sha: "deadbee".into(),
            kind: "feat".into(),
            date: "2026-01-01T00:00:00Z".into(),
            ..Default::default()
        }]);
        let c = cfg(serde_json::json!({ "baseVersion": "1.2.3" }));
        let out = outputs(ctx_run(&shared, c));
        assert_eq!(out["nextVersion"], "1.3.0");
        assert_eq!(out["nextFullVersion"], "1.3.0+sha-deadbee");
    }

    #[test]
    fn metadata_uses_newest_commit_by_date() {
        let shared = SrShared::default();
        let c = cfg(serde_json::json!({
            "baseVersion": "1.2.3",
            "commits": [
                commit("oldold0", "feat", "2026-01-01T00:00:00Z"),
                commit("new1234", "feat", "2026-03-01T00:00:00Z")
            ]
        }));
        let out = outputs(ctx_run(&shared, c));
        assert_eq!(out["nextFullVersion"], "1.3.0+sha-new1234");
    }

    #[test]
    fn glob_mapping_matches_branch() {
        let shared = SrShared::default();
        let c = cfg(serde_json::json!({
            "baseVersion": "1.2.3", "branch": "feature/x",
            "prereleaseMappings": { "feature/*": "beta" },
            "commits": [commit("abc1234def", "feat", "2026-01-01T00:00:00Z")]
        }));
        let out = outputs(ctx_run(&shared, c));
        assert_eq!(out["nextVersion"], "1.3.0-beta.1");
    }

    #[test]
    fn exact_mapping_wins_over_glob_and_empty_is_stable() {
        let shared = SrShared::default();
        let c = cfg(serde_json::json!({
            "baseVersion": "1.2.3", "branch": "feature/x",
            "prereleaseMappings": { "feature/x": "", "feature/*": "beta" },
            "commits": [commit("abc1234def", "feat", "2026-01-01T00:00:00Z")]
        }));
        let out = outputs(ctx_run(&shared, c));
        assert_eq!(out["nextVersion"], "1.3.0");
        assert_eq!(out["isPrerelease"], serde_json::json!(false));
    }

    #[test]
    fn alphabetically_first_glob_wins_when_both_match() {
        let shared = SrShared::default();
        // "r*" and "release/*" both match "release/1"; "r*" sorts first (BTreeMap order).
        let c = cfg(serde_json::json!({
            "baseVersion": "1.2.3", "branch": "release/1",
            "prereleaseMappings": { "r*": "alpha", "release/*": "beta" },
            "commits": [commit("abc1234def", "feat", "2026-01-01T00:00:00Z")]
        }));
        let out = outputs(ctx_run(&shared, c));
        assert_eq!(out["nextVersion"], "1.3.0-alpha.1");
    }

    fn failure_message(c: CalculateVersionInput) -> String {
        let w = ctx_run(&SrShared::default(), c);
        assert!(!w.successful, "the step must fail");
        w.error_message.expect("a failure has a message")
    }

    #[test]
    fn major_overflow_names_the_base_version() {
        assert_bump_overflow(&format!("{}.2.3", u64::MAX), "major", "feat", true);
    }

    #[test]
    fn minor_overflow_names_the_base_version() {
        assert_bump_overflow(&format!("1.{}.3", u64::MAX), "minor", "feat", false);
    }

    #[test]
    fn patch_overflow_names_the_base_version() {
        assert_bump_overflow(&format!("1.2.{}", u64::MAX), "patch", "fix", false);
    }

    fn assert_bump_overflow(version: &str, part: &str, kind: &str, breaking: bool) {
        for (suffix, label) in [("", ""), ("-beta.1", "alpha")] {
            let base = format!("{version}{suffix}");
            let mut change = commit("abc1234def", kind, "2026-01-01T00:00:00Z");
            change["isBreakingChange"] = breaking.into();
            let c = cfg(serde_json::json!({
                "baseVersion": base, "branch": "develop",
                "prereleaseMappings": { "develop": label },
                "commits": [change]
            }));
            assert_eq!(
                failure_message(c),
                format!("Cannot increment {part} version in baseVersion '{base}'.")
            );
        }
    }

    #[test]
    fn oversized_prerelease_counter_fails_the_step_and_names_the_base_version() {
        let base = "1.2.0-beta.12345678901234567890";
        let c = cfg(serde_json::json!({
            "baseVersion": base, "branch": "develop",
            "prereleaseMappings": { "develop": "beta" },
            "commits": [commit("abc1234def", "feat", "2026-01-01T00:00:00Z")]
        }));
        assert_eq!(
            failure_message(c),
            format!("Cannot increment prerelease counter in baseVersion '{base}'.")
        );
    }

    #[test]
    fn invalid_prerelease_label_fails_and_is_named() {
        for (label, reason) in [
            ("beta_1", "unexpected character in pre-release identifier"),
            ("01", "invalid leading zero in pre-release identifier"),
            (
                "beta.",
                "empty identifier segment in pre-release identifier",
            ),
            ("beta+x", "unexpected character in pre-release identifier"),
        ] {
            for base in ["", "1.2.3"] {
                let c = cfg(serde_json::json!({
                    "baseVersion": base, "branch": "develop",
                    "prereleaseMappings": { "develop": label },
                    "commits": [commit("abc1234def", "feat", "2026-01-01T00:00:00Z")]
                }));
                assert_eq!(
                    failure_message(c),
                    format!("Invalid prerelease label '{label}': {reason}")
                );
            }
        }
    }

    #[test]
    fn invalid_prerelease_label_fails_on_every_branch() {
        let c = cfg(serde_json::json!({
            "baseVersion": "1.2.3", "branch": "main",
            "prereleaseMappings": { "develop": "beta_1", "main": "" },
            "commits": [commit("abc1234def", "chore", "2026-01-01T00:00:00Z")]
        }));
        assert_eq!(
            failure_message(c),
            "Invalid prerelease label 'beta_1': unexpected character in pre-release identifier"
        );
    }

    #[test]
    fn sha_outside_semver_metadata_fails_and_is_named() {
        for base in ["", "1.2.3"] {
            let c = cfg(serde_json::json!({
                "baseVersion": base,
                "commits": [commit("ééééabcdef", "feat", "2026-01-01T00:00:00Z")]
            }));
            assert_eq!(
                failure_message(c),
                "Invalid build metadata 'sha-ééééabc': unexpected character in build metadata"
            );
        }
    }

    #[test]
    fn invalid_initial_version_fails_and_is_named() {
        let c = cfg(serde_json::json!({
            "initialVersion": "x",
            "commits": [commit("abc1234def", "feat", "2026-01-01T00:00:00Z")]
        }));
        assert_eq!(
            failure_message(c),
            "Invalid initialVersion 'x': unexpected character 'x' while parsing major version number"
        );
    }

    #[test]
    fn invalid_base_version_fails_and_is_named() {
        let c = cfg(serde_json::json!({
            "baseVersion": "x",
            "commits": [commit("abc1234def", "feat", "2026-01-01T00:00:00Z")]
        }));
        assert_eq!(
            failure_message(c),
            "Invalid baseVersion 'x': unexpected character 'x' while parsing major version number"
        );
    }

    #[test]
    fn build_metadata_is_not_checked_when_no_version_results() {
        let c = cfg(serde_json::json!({
            "baseVersion": "1.2.3",
            "commits": [commit("abc_123", "chore", "2026-01-01T00:00:00Z")]
        }));
        let w = ctx_run(&SrShared::default(), c);
        assert!(w.successful, "failed: {:?}", w.error_message);
        assert_eq!(outputs(w)["hasNewVersion"], serde_json::json!(false));
    }

    #[test]
    fn first_invalid_label_in_key_order_is_reported_before_the_versions() {
        let c = cfg(serde_json::json!({
            "baseVersion": "x", "branch": "main",
            "prereleaseMappings": { "b": "beta_2", "a": "beta_1" },
            "commits": [commit("abc1234def", "feat", "2026-01-01T00:00:00Z")]
        }));
        assert_eq!(
            failure_message(c),
            "Invalid prerelease label 'beta_1': unexpected character in pre-release identifier"
        );
    }

    #[test]
    fn a_label_of_only_spaces_is_stable() {
        let c = cfg(serde_json::json!({
            "baseVersion": "1.2.3", "branch": "develop",
            "prereleaseMappings": { "develop": "  " },
            "commits": [commit("abc1234def", "feat", "2026-01-01T00:00:00Z")]
        }));
        let w = ctx_run(&SrShared::default(), c);
        assert!(w.successful, "failed: {:?}", w.error_message);
        let out = outputs(w);
        assert_eq!(out["nextVersion"], "1.3.0");
        assert_eq!(out["isPrerelease"], serde_json::json!(false));
    }
}
