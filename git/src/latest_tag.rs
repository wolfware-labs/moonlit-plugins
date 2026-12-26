//! `git latest-tag` — newest tag matching a pattern; stores its commit SHA.

use crate::shared::{ensure_repo, git, GitShared};
use moonlit_pdk::prelude::*;
use regex::RegexBuilder;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct LatestTagInput {
    /// Plain text a tag must start with, in any case, stripped from `name` (e.g. "v").
    prefix: String,
    /// Plain text a tag must end with, in any case, stripped from `name`.
    suffix: String,
    /// Regex the tag core (between prefix and suffix) must match. Defaults to a semver "X.Y.Z" pattern.
    pattern: String,
}

impl Default for LatestTagInput {
    fn default() -> Self {
        // Manual Default so a missing `pattern` takes the 1.x default rather than
        // the empty string `#[derive(Default)]` would give.
        Self {
            prefix: String::new(),
            suffix: String::new(),
            pattern: "[0-9]+.[0-9]+.[0-9]+.*".to_string(),
        }
    }
}

/// Output published by `latest-tag`. All fields are absent when no tag matched
/// (that path returns an empty output with a warning), so each is optional.
#[derive(Serialize, Default, schemars::JsonSchema)]
pub struct LatestTagOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "fullName")]
    full_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "commitSha")]
    commit_sha: Option<String>,
}

#[derive(Default)]
pub struct LatestTag;

impl Middleware for LatestTag {
    const NAME: &'static str = "latest-tag";
    const DESCRIPTION: &'static str = "newest tag matching a pattern (stores its commit SHA)";
    type Input = LatestTagInput;
    type Output = LatestTagOutput;

    fn execute(&self, ctx: &Context, cfg: Self::Input) -> MiddlewareResult<Self::Output> {
        // Cleared first, so that a step that fails or finds no tag leaves no earlier one behind.
        let latest_tag_sha = &ctx.state::<GitShared>().latest_tag_sha;
        latest_tag_sha.set(None);

        if let Err(f) = ensure_repo(ctx) {
            return f;
        }
        // Group 1 is the tag core: it opens before any group of the pattern's own.
        let tag_pattern = format!(
            "^{}({}){}$",
            regex::escape(&cfg.prefix),
            cfg.pattern,
            regex::escape(&cfg.suffix)
        );
        let compile = |regex: &str| RegexBuilder::new(regex).case_insensitive(true).build();
        // The pattern must be a whole regex by itself: the group can hide its errors.
        let re = match compile(&cfg.pattern).and_then(|_| compile(&tag_pattern)) {
            Ok(re) => re,
            Err(_) => {
                return MiddlewareResult::failure(format!("Invalid tag pattern: {}", cfg.pattern))
            }
        };
        let listing = match git(ctx)
            .arg("for-each-ref")
            .arg("--sort=-creatordate")
            .arg("--format=%(refname:short) %(objectname) %(*objectname)")
            .arg("refs/tags")
            .run()
        {
            Ok(o) if o.success() => o,
            Ok(o) => {
                return MiddlewareResult::failure(format!(
                    "Git command failed with exit code {}",
                    o.exit_code
                ))
            }
            Err(e) => return MiddlewareResult::failure(e),
        };

        for line in listing.stdout().lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let mut parts = line.split(' ');
            let refname = parts.next().unwrap_or("");
            let objectname = parts.next().unwrap_or("");
            let star = parts.next().unwrap_or("");
            let Some(core) = re.captures(refname).and_then(|c| c.get(1)) else {
                continue;
            };
            let commit_sha = if star.is_empty() { objectname } else { star }.to_string();
            let name = core.as_str().to_string();
            let full_name = refname.to_string();

            latest_tag_sha.set(Some(commit_sha.clone()));

            return MiddlewareResult::ok(LatestTagOutput {
                name: Some(name),
                full_name: Some(full_name),
                commit_sha: Some(commit_sha),
            });
        }

        MiddlewareResult::ok(LatestTagOutput::default()).with_warning("No matching tags found.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::GitShared;
    use moonlit_pdk::process::{OutputChunk, StdioStream};
    use moonlit_pdk::testing::{run, MockHost};

    fn out(text: &str) -> OutputChunk {
        OutputChunk {
            stream: StdioStream::Stdout,
            text: text.to_string(),
        }
    }

    #[test]
    fn matches_prefixed_tag_strips_prefix_and_stores_sha() {
        // Lightweight tag has an empty *objectname (trailing space).
        let host = MockHost::new()
            .with_process_result(0, vec![out(".git")]) // ensure_repo
            .with_process_result(
                0,
                vec![out("v2.1.0 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa ")],
            );
        let shared = GitShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let cfg = LatestTagInput {
            prefix: "v".to_string(),
            ..Default::default()
        };
        let w = run(&LatestTag, &ctx, cfg).into_wit();
        assert!(w.successful);
        let map: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        assert_eq!(map["name"], "\"2.1.0\"");
        assert_eq!(map["fullName"], "\"v2.1.0\"");
        assert_eq!(
            map["commitSha"],
            "\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\""
        );
        assert_eq!(
            shared.latest_tag_sha.get(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string())
        );
    }

    #[test]
    fn annotated_tag_uses_peeled_commit() {
        // Annotated tag: objectname is the tag object, *objectname the commit.
        let host = MockHost::new()
            .with_process_result(0, vec![out(".git")])
            .with_process_result(
                0,
                vec![out(
                    "1.0.0 tttttttttttttttttttttttttttttttttttttttt cccccccccccccccccccccccccccccccccccccccc",
                )],
            );
        let shared = GitShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let w = run(&LatestTag, &ctx, LatestTagInput::default()).into_wit();
        assert!(w.successful);
        let map: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        assert_eq!(
            map["commitSha"],
            "\"cccccccccccccccccccccccccccccccccccccccc\""
        );
    }

    #[test]
    fn no_match_warns_and_succeeds_without_outputs() {
        let host = MockHost::new()
            .with_process_result(0, vec![out(".git")])
            .with_process_result(0, vec![out("release-candidate zzzz ")]);
        let shared = GitShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let result = run(&LatestTag, &ctx, LatestTagInput::default());
        assert!(result.is_success());
        assert_eq!(result.warnings(), &["No matching tags found.".to_string()]);
        assert!(result.into_wit().output.is_empty());
        assert_eq!(shared.latest_tag_sha.get(), None);
    }

    #[test]
    fn bad_pattern_fails() {
        // All but the first compile once they are pasted between a prefix and a
        // suffix, or into a group.
        for pattern in ["[", "a)(b", "?:[0-9]+", "(?x)[0-9]+ # major"] {
            let host = MockHost::new().with_process_result(0, vec![out(".git")]);
            let shared = GitShared::default();
            let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
            let cfg = LatestTagInput {
                pattern: pattern.to_string(),
                ..affixes("v", "")
            };
            let w = run(&LatestTag, &ctx, cfg).into_wit();
            assert!(!w.successful, "{pattern} was accepted");
            assert_eq!(
                w.error_message,
                Some(format!("Invalid tag pattern: {pattern}"))
            );
        }
    }

    #[test]
    fn a_step_that_finds_no_tag_clears_the_earlier_one() {
        let in_repo = || MockHost::new().with_process_result(0, vec![out(".git")]);
        let bad_pattern = LatestTagInput {
            pattern: "[".to_string(),
            ..Default::default()
        };
        let cases = [
            (
                "not a repository",
                MockHost::new().with_process_result(128, vec![]),
                LatestTagInput::default(),
            ),
            ("bad pattern", in_repo(), bad_pattern),
            (
                "failed listing",
                in_repo().with_process_result(128, vec![]),
                LatestTagInput::default(),
            ),
            (
                "listing not started",
                in_repo().with_process_error("spawn failed"),
                LatestTagInput::default(),
            ),
            (
                "no match",
                in_repo().with_process_result(0, vec![out("nightly aaaa ")]),
                LatestTagInput::default(),
            ),
        ];
        for (case, host, cfg) in cases {
            let shared = GitShared::default();
            shared.latest_tag_sha.set(Some("earlier".to_string()));
            let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
            let w = run(&LatestTag, &ctx, cfg).into_wit();
            assert_eq!(w.successful, case == "no match", "{case}");
            assert_eq!(shared.latest_tag_sha.get(), None, "{case}");
        }
    }

    /// Runs `latest-tag` over tags given newest first and returns the matched
    /// `name` and `fullName`, or `None` when no tag matched.
    fn latest(tags: &[&str], cfg: LatestTagInput) -> Option<(String, String)> {
        let listing: String = tags.iter().map(|tag| format!("{tag} aaaa \n")).collect();
        let host = MockHost::new()
            .with_process_result(0, vec![out(".git")]) // ensure_repo
            .with_process_result(0, vec![out(&listing)]); // for-each-ref
        let shared = GitShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let w = run(&LatestTag, &ctx, cfg).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        let map: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let text = |key: &str| {
            map.get(key)
                .map(|v| serde_json::from_str::<String>(v).unwrap())
        };
        text("name").zip(text("fullName"))
    }

    fn affixes(prefix: &str, suffix: &str) -> LatestTagInput {
        LatestTagInput {
            prefix: prefix.to_string(),
            suffix: suffix.to_string(),
            ..Default::default()
        }
    }

    fn found(name: &str, full_name: &str) -> Option<(String, String)> {
        Some((name.to_string(), full_name.to_string()))
    }

    #[test]
    fn prefix_and_suffix_match_as_plain_text() {
        assert_eq!(
            latest(
                &["releaseXv9.9.9", "release.v1.2.3"],
                affixes("release.v", "")
            ),
            found("1.2.3", "release.v1.2.3")
        );
        assert_eq!(
            latest(&["9.9.9-lts", "1.2.3.lts"], affixes("", ".lts")),
            found("1.2.3", "1.2.3.lts")
        );
        for prefix in ["pkg(", "c++-", "a|b", "v$"] {
            let tag = format!("{prefix}1.2.3");
            assert_eq!(latest(&[&tag], affixes(prefix, "")), found("1.2.3", &tag));
        }
    }

    #[test]
    fn prefix_and_suffix_are_stripped_in_any_case() {
        assert_eq!(
            latest(&["V1.2.3-LTS"], affixes("v", "-lts")),
            found("1.2.3", "V1.2.3-LTS")
        );
    }

    #[test]
    fn a_pattern_with_alternatives_stays_between_prefix_and_suffix() {
        let cfg = || LatestTagInput {
            pattern: "[0-9]+|nightly".to_string(),
            ..affixes("v", "-x")
        };
        assert_eq!(latest(&["v7", "nightly-x"], cfg()), None);
        assert_eq!(
            latest(&["v7", "vnightly-x"], cfg()),
            found("nightly", "vnightly-x")
        );
    }

    #[test]
    fn a_group_in_the_pattern_does_not_change_the_name() {
        let cfg = LatestTagInput {
            pattern: "(?P<major>[0-9]+)[.]([0-9]+)".to_string(),
            ..affixes("v", "")
        };
        assert_eq!(latest(&["v1.2"], cfg), found("1.2", "v1.2"));
    }
}
