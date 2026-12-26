//! The pure version engine: bump analysis + semver arithmetic helpers +
//! `calculate_next`. No I/O — the golden tests exercise every branch.

use moonlit_pdk::prelude::Deserialize;
use semver::{BuildMetadata, Prerelease, Version};

use crate::models::{ConventionalCommit, ReleaseRule, VersionBumpType};

fn default_true() -> bool {
    true
}

/// Bump rules + the "breaking is always major" switch. Defaults to `create_default`.
#[derive(Deserialize, Clone, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzerConfig {
    /// Treat any breaking change as a major bump, regardless of the matched rule. Defaults to true.
    #[serde(default = "default_true")]
    pub breaking_changes_always_major: bool,
    /// Ordered type/scope → bump rules. Defaults to the standard conventional-commit set.
    #[serde(default = "default_release_rules")]
    pub rules: Vec<ReleaseRule>,
}

/// The 1.x default release-rule set, in match order. Extracted so an omitted
/// `rules` key on a partial config override still gets the full default set
/// (`#[serde(default = "default_release_rules")]`), matching 1.x's binder
/// semantics where a partial nested override kept `CreateDefault()`'s rules.
fn default_release_rules() -> Vec<ReleaseRule> {
    vec![
        ReleaseRule::new("feat", VersionBumpType::Minor),
        ReleaseRule::new("fix", VersionBumpType::Patch),
        ReleaseRule::new("perf", VersionBumpType::Patch),
        ReleaseRule::new("revert", VersionBumpType::Patch),
        ReleaseRule::new("docs", VersionBumpType::None),
        ReleaseRule::new("style", VersionBumpType::None),
        ReleaseRule::new("chore", VersionBumpType::None),
        ReleaseRule::new("refactor", VersionBumpType::None),
        ReleaseRule::new("test", VersionBumpType::None),
        ReleaseRule::new("build", VersionBumpType::None),
        ReleaseRule::new("ci", VersionBumpType::None),
    ]
}

impl Default for AnalyzerConfig {
    fn default() -> Self {
        Self::create_default()
    }
}

impl AnalyzerConfig {
    pub fn create_default() -> Self {
        Self {
            breaking_changes_always_major: true,
            rules: default_release_rules(),
        }
    }

    /// Highest per-commit bump across all commits.
    pub fn analyze(&self, commits: &[ConventionalCommit]) -> VersionBumpType {
        commits
            .iter()
            .map(|c| self.determine_bump(c))
            .max()
            .unwrap_or(VersionBumpType::None)
    }

    fn determine_bump(&self, c: &ConventionalCommit) -> VersionBumpType {
        if self.breaking_changes_always_major && c.is_breaking_change {
            return VersionBumpType::Major;
        }
        self.rules
            .iter()
            .find(|r| r.matches(c))
            .map(|r| r.release)
            .unwrap_or(VersionBumpType::None)
    }
}

pub fn bumped(v: &Version, bump: VersionBumpType) -> Result<Version, String> {
    let increment = |value: u64, part: &str| {
        value
            .checked_add(1)
            .ok_or_else(|| format!("Cannot increment {part} version in baseVersion '{v}'."))
    };
    Ok(match bump {
        VersionBumpType::Major => Version::new(increment(v.major, "major")?, 0, 0),
        VersionBumpType::Minor => Version::new(v.major, increment(v.minor, "minor")?, 0),
        VersionBumpType::Patch => Version::new(v.major, v.minor, increment(v.patch, "patch")?),
        VersionBumpType::None => unreachable!("bumped() is never called with None"),
    })
}

pub fn version_level(v: &Version) -> VersionBumpType {
    if v.major > 0 && v.minor == 0 && v.patch == 0 {
        VersionBumpType::Major
    } else if v.minor > 0 && v.patch == 0 {
        VersionBumpType::Minor
    } else {
        VersionBumpType::Patch
    }
}

fn prerelease_info(v: &Version) -> Option<(&str, &str)> {
    let mut parts = v.pre.as_str().split('.');
    Some((parts.next()?, parts.next()?))
}

fn next_iteration(counter: &str) -> Option<i64> {
    match counter.parse::<i64>() {
        Ok(iteration) => iteration.checked_add(1),
        Err(_) if counter.bytes().all(|b| b.is_ascii_digit()) => None,
        Err(_) => Some(1),
    }
}

/// Checks that a non-empty `label` can start a prerelease `<label>.<iteration>`. The
/// error is a complete message that names it.
pub fn check_label(label: &str) -> Result<(), String> {
    match Prerelease::new(label) {
        Ok(_) => Ok(()),
        Err(e) => Err(invalid_label(label, e)),
    }
}

fn invalid_label(label: &str, e: semver::Error) -> String {
    format!("Invalid prerelease label '{label}': {e}")
}

pub fn with_prerelease(mut v: Version, label: &str, iteration: i64) -> Result<Version, String> {
    v.pre =
        Prerelease::new(&format!("{label}.{iteration}")).map_err(|e| invalid_label(label, e))?;
    Ok(v)
}

pub fn without_prerelease(mut v: Version) -> Version {
    v.pre = Prerelease::EMPTY;
    v
}

/// Sets the build metadata. The error is a complete message that names it.
pub fn with_metadata(mut v: Version, meta: &str) -> Result<Version, String> {
    v.build =
        BuildMetadata::new(meta).map_err(|e| format!("Invalid build metadata '{meta}': {e}"))?;
    Ok(v)
}

pub fn without_metadata(mut v: Version) -> Version {
    v.build = BuildMetadata::EMPTY;
    v
}

/// Port of 1.x `SemanticVersionCalculator.CalculateNextVersion`. `suffix == None`
/// is the stable channel; `Some(label)` is a prerelease channel. Returns `None`
/// when the commit set implies no bump, and an error for an invalid prerelease
/// label or a version increment that overflows. Callers guarantee `commits` is non-empty.
pub fn calculate_next(
    base: &Version,
    commits: &[ConventionalCommit],
    suffix: Option<&str>,
    analyzer: &AnalyzerConfig,
) -> Result<Option<Version>, String> {
    let bump = analyzer.analyze(commits);
    if bump == VersionBumpType::None {
        return Ok(None);
    }

    let next = match suffix {
        None if base.pre.is_empty() => bumped(base, bump)?,
        None => without_prerelease(base.clone()),
        Some(sfx) => match prerelease_info(base) {
            Some((label, counter)) if label == sfx && bump <= version_level(base) => {
                let iteration = next_iteration(counter).ok_or_else(|| {
                    format!("Cannot increment prerelease counter in baseVersion '{base}'.")
                })?;
                let v = Version::new(base.major, base.minor, base.patch);
                with_prerelease(v, label, iteration)?
            }
            _ => with_prerelease(bumped(base, bump)?, sfx, 1)?,
        },
    };
    Ok(Some(next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ConventionalCommit;
    use semver::Version;

    fn c(kind: &str, breaking: bool) -> ConventionalCommit {
        ConventionalCommit {
            kind: kind.into(),
            is_breaking_change: breaking,
            ..Default::default()
        }
    }

    #[test]
    fn default_rules_map_types_to_bumps() {
        let a = AnalyzerConfig::create_default();
        assert_eq!(a.analyze(&[c("feat", false)]), VersionBumpType::Minor);
        assert_eq!(a.analyze(&[c("fix", false)]), VersionBumpType::Patch);
        assert_eq!(a.analyze(&[c("perf", false)]), VersionBumpType::Patch);
        assert_eq!(a.analyze(&[c("revert", false)]), VersionBumpType::Patch);
        assert_eq!(a.analyze(&[c("chore", false)]), VersionBumpType::None);
        assert_eq!(a.analyze(&[c("docs", false)]), VersionBumpType::None);
        assert_eq!(a.analyze(&[c("unknown", false)]), VersionBumpType::None);
    }

    #[test]
    fn breaking_forces_major_and_highest_bump_wins() {
        let a = AnalyzerConfig::create_default();
        assert_eq!(a.analyze(&[c("fix", true)]), VersionBumpType::Major);
        assert_eq!(
            a.analyze(&[c("chore", false), c("feat", false), c("fix", false)]),
            VersionBumpType::Minor
        );
    }

    #[test]
    fn version_level_classifies_base() {
        assert_eq!(
            version_level(&Version::parse("2.0.0").unwrap()),
            VersionBumpType::Major
        );
        assert_eq!(
            version_level(&Version::parse("1.2.0").unwrap()),
            VersionBumpType::Minor
        );
        assert_eq!(
            version_level(&Version::parse("1.2.3").unwrap()),
            VersionBumpType::Patch
        );
    }

    #[test]
    fn prerelease_info_extracts_label_and_iteration() {
        assert_eq!(
            prerelease_info(&Version::parse("1.0.0-beta.3").unwrap()),
            Some(("beta", "3"))
        );
        assert_eq!(prerelease_info(&Version::parse("1.0.0").unwrap()), None);
        assert_eq!(prerelease_info(&Version::parse("1.0.0-rc").unwrap()), None);
    }

    #[test]
    fn helpers_build_versions() {
        let v = Version::parse("1.2.3").unwrap();
        assert_eq!(
            bumped(&v, VersionBumpType::Major).unwrap().to_string(),
            "2.0.0"
        );
        assert_eq!(
            bumped(&v, VersionBumpType::Minor).unwrap().to_string(),
            "1.3.0"
        );
        assert_eq!(
            bumped(&v, VersionBumpType::Patch).unwrap().to_string(),
            "1.2.4"
        );
        assert_eq!(
            with_prerelease(v.clone(), "beta", 1).unwrap().to_string(),
            "1.2.3-beta.1"
        );
        assert_eq!(
            with_metadata(v.clone(), "sha-abc1234").unwrap().to_string(),
            "1.2.3+sha-abc1234"
        );
        let pre = Version::parse("1.2.3-beta.1+sha-x").unwrap();
        assert_eq!(without_prerelease(pre.clone()).to_string(), "1.2.3+sha-x");
        assert_eq!(without_metadata(pre).to_string(), "1.2.3-beta.1");
    }

    fn feats(n: usize) -> Vec<ConventionalCommit> {
        (0..n).map(|_| c("feat", false)).collect()
    }

    fn one(kind: &str, breaking: bool) -> Vec<ConventionalCommit> {
        vec![c(kind, breaking)]
    }

    fn calc(base: &str, suffix: Option<&str>, commits: &[ConventionalCommit]) -> Option<String> {
        let a = AnalyzerConfig::create_default();
        calculate_next(&Version::parse(base).unwrap(), commits, suffix, &a)
            .unwrap()
            .map(|v| v.to_string())
    }

    #[test]
    fn no_bump_returns_none() {
        assert_eq!(calc("1.2.3", None, &one("chore", false)), None);
    }

    #[test]
    fn stable_channel_numeric_bumps() {
        assert_eq!(
            calc("1.2.3", None, &one("feat", false)).as_deref(),
            Some("1.3.0")
        );
        assert_eq!(
            calc("1.2.3", None, &one("fix", false)).as_deref(),
            Some("1.2.4")
        );
        assert_eq!(
            calc("1.2.3", None, &one("feat", true)).as_deref(),
            Some("2.0.0")
        );
    }

    #[test]
    fn each_numeric_component_can_reach_the_limit() {
        let max = u64::MAX;
        let previous = max - 1;
        assert_eq!(
            calc(&format!("{previous}.{max}.{max}"), None, &one("feat", true)),
            Some(format!("{max}.0.0"))
        );
        assert_eq!(
            calc(
                &format!("{max}.{previous}.{max}"),
                None,
                &one("feat", false)
            ),
            Some(format!("{max}.{max}.0"))
        );
        assert_eq!(
            calc(&format!("{max}.{max}.{previous}"), None, &one("fix", false)),
            Some(format!("{max}.{max}.{max}"))
        );
    }

    #[test]
    fn a_higher_bump_cannot_restart_a_prerelease_after_overflow() {
        let base = Version::parse(&format!("1.{}.3-beta.2", u64::MAX)).unwrap();
        assert_eq!(
            calculate_next(
                &base,
                &one("feat", false),
                Some("beta"),
                &AnalyzerConfig::default(),
            ),
            Err(format!(
                "Cannot increment minor version in baseVersion '{base}'."
            ))
        );
    }

    #[test]
    fn stable_channel_promotes_prerelease_without_numeric_bump() {
        // base is a prerelease, target is stable -> strip prerelease, no numeric bump
        assert_eq!(
            calc("1.3.0-beta.2", None, &one("feat", false)).as_deref(),
            Some("1.3.0")
        );
    }

    #[test]
    fn prerelease_iterates_when_bump_within_level() {
        // base 2.0.0-beta.1 (level Major), feat (Minor) <= Major -> iterate
        assert_eq!(
            calc("2.0.0-beta.1", Some("beta"), &one("feat", false)).as_deref(),
            Some("2.0.0-beta.2")
        );
    }

    #[test]
    fn prerelease_counter_at_the_limit_cannot_advance() {
        let base = Version::parse(&format!("1.2.0-beta.{}", i64::MAX)).unwrap();
        assert_eq!(
            calculate_next(
                &base,
                &one("feat", false),
                Some("beta"),
                &AnalyzerConfig::default()
            ),
            Err(format!(
                "Cannot increment prerelease counter in baseVersion '{base}'."
            ))
        );
    }

    #[test]
    fn prerelease_counter_can_reach_the_limit() {
        let base = format!("1.2.0-beta.{}", i64::MAX - 1);
        assert_eq!(
            calc(&base, Some("beta"), &one("feat", false)),
            Some(format!("1.2.0-beta.{}", i64::MAX))
        );
    }

    #[test]
    fn prerelease_keeps_the_existing_rules_for_other_identifiers() {
        for (base, expected) in [
            ("1.2.0-beta.preview", "1.2.0-beta.1"),
            ("1.2.0-beta.12345678901234567890a", "1.2.0-beta.1"),
            ("1.2.0-beta.-2", "1.2.0-beta.-1"),
            ("1.2.0-beta.-12345678901234567890", "1.2.0-beta.1"),
            ("1.2.0-beta", "1.3.0-beta.1"),
        ] {
            assert_eq!(
                calc(base, Some("beta"), &one("feat", false)).as_deref(),
                Some(expected),
                "{base}"
            );
        }
    }

    #[test]
    fn unused_prerelease_counter_does_not_need_to_fit() {
        let base = "1.2.0-beta.12345678901234567890";
        assert_eq!(
            calc(base, Some("alpha"), &one("feat", false)).as_deref(),
            Some("1.3.0-alpha.1")
        );
        assert_eq!(
            calc(base, Some("beta"), &one("feat", true)).as_deref(),
            Some("2.0.0-beta.1")
        );
        assert_eq!(
            calc(base, None, &one("feat", false)).as_deref(),
            Some("1.2.0")
        );
        assert_eq!(calc(base, Some("beta"), &one("docs", false)), None);
    }

    #[test]
    fn prerelease_numeric_bumps_and_restarts_when_bump_exceeds_level() {
        // base 1.2.0-beta.3 (level Minor), feat! (Major) > Minor -> bump to 2.0.0, restart .1
        assert_eq!(
            calc("1.2.0-beta.3", Some("beta"), &one("feat", true)).as_deref(),
            Some("2.0.0-beta.1")
        );
    }

    #[test]
    fn channel_switch_bumps_and_restarts_at_one() {
        // base 1.2.0-alpha.2, target label beta (differs) -> numeric bump + beta.1
        assert_eq!(
            calc("1.2.0-alpha.2", Some("beta"), &one("feat", false)).as_deref(),
            Some("1.3.0-beta.1")
        );
    }

    #[test]
    fn multiple_commits_use_highest_bump() {
        assert_eq!(calc("1.2.3", None, &feats(3)).as_deref(), Some("1.3.0"));
    }

    #[test]
    fn partial_override_preserves_default_rules() {
        let cfg: AnalyzerConfig = moonlit_pdk::config::from_json_value(
            &serde_json::json!({ "breakingChangesAlwaysMajor": false }).to_string(),
        )
        .unwrap();
        assert_eq!(cfg.analyze(&[c("feat", false)]), VersionBumpType::Minor);
        assert!(!cfg.breaking_changes_always_major);
    }

    #[test]
    fn explicit_empty_rules_are_honored() {
        let cfg: AnalyzerConfig =
            moonlit_pdk::config::from_json_value(&serde_json::json!({ "rules": [] }).to_string())
                .unwrap();
        assert_eq!(cfg.analyze(&[c("feat", false)]), VersionBumpType::None);
    }
}
