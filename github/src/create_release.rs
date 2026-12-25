//! `github create-release` — create a GitHub Release, then comment/label related items.

use moonlit_pdk::changelog::{self, Category};
use moonlit_pdk::prelude::*;
use serde_json::json;

use crate::api;
use crate::config::GithubPluginConfig;
use crate::context::resolve_context;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ItemRef {
    /// Pull request or issue number.
    number: i64,
}

#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct CreateReleaseInput {
    /// Release name/title. Required.
    name: String,
    /// Git tag the release points at. Required.
    tag: String,
    /// Commit SHA or branch the tag is created at when it does not exist yet. Defaults to the repository's default branch.
    target_commitish: Option<String>,
    /// Label to add to the related PRs/issues after the release is created.
    label: Option<String>,
    /// Release body markdown. Overrides the changelog-rendered body when set.
    body: Option<String>,
    /// Structured changelog categories rendered into the release body when `body` is unset.
    changelog: Vec<Category>,
    /// Create the release as a draft. Defaults to false.
    draft: bool,
    /// Mark the release as a prerelease. Defaults to false.
    prerelease: bool,
    /// Pull requests to comment on and label after the release.
    pull_requests: Vec<ItemRef>,
    /// Issues to comment on and label after the release.
    issues: Vec<ItemRef>,
}

#[derive(Default)]
pub struct CreateRelease;

/// Output published by `create-release`: the release name and its HTML URL.
#[derive(Serialize, schemars::JsonSchema)]
pub struct CreateReleaseOutput {
    pub name: String,
    pub url: String,
}

impl Middleware for CreateRelease {
    const NAME: &'static str = "create-release";
    const DESCRIPTION: &'static str = "create a GitHub release and annotate related items";
    type Input = CreateReleaseInput;
    type Output = CreateReleaseOutput;

    fn execute(&self, ctx: &Context, cfg: Self::Input) -> MiddlewareResult<Self::Output> {
        if cfg.name.trim().is_empty() {
            return MiddlewareResult::failure("Release name is required.");
        }
        if cfg.tag.trim().is_empty() {
            return MiddlewareResult::failure("Release tag is required.");
        }
        let body_blank = cfg.body.as_deref().map(str::trim).unwrap_or("").is_empty();
        if body_blank && cfg.changelog.is_empty() {
            return MiddlewareResult::failure("Release body or changelog is required.");
        }
        let context = match resolve_context(ctx) {
            Ok(c) => c,
            Err(f) => return f,
        };
        let token = ctx.plugin_config::<GithubPluginConfig>().token.clone();

        let body = if body_blank {
            changelog::render(&cfg.changelog, &context.commit_url_prefix())
        } else {
            cfg.body.clone().unwrap_or_default()
        };

        let mut payload = json!({
            "tag_name": cfg.tag,
            "name": cfg.name,
            "body": body,
            "draft": cfg.draft,
            "prerelease": cfg.prerelease,
        });
        if let Some(t) = cfg
            .target_commitish
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            payload["target_commitish"] = json!(t);
        }
        let resp = match api::post_json(
            ctx,
            &token,
            &format!("/repos/{}/{}/releases", context.owner, context.repo),
            &payload,
        ) {
            Ok(r) => r,
            Err(e) => return MiddlewareResult::failure(e),
        };
        let created: serde_json::Value = match resp.json() {
            Ok(v) => v,
            Err(e) => return MiddlewareResult::failure(e),
        };
        let out_name = created["name"].as_str().unwrap_or(&cfg.name).to_string();
        let out_url = created["html_url"].as_str().unwrap_or("").to_string();

        // Comment + optional label on each related PR/issue (warn-and-continue).
        // Byte-for-byte 1.x `GetReleaseComment` text (no trailing newline).
        let comment = format!(
            ":rocket: **New Release Published!**\n\n\
             :tada: A new version of the project has just been released!\n\n\
             **:bookmark: Link:** [`{}`]({})",
            out_name, out_url
        );
        let numbers: Vec<i64> = cfg
            .pull_requests
            .iter()
            .chain(cfg.issues.iter())
            .map(|i| i.number)
            .collect();
        for number in numbers {
            let cpath = format!(
                "/repos/{}/{}/issues/{number}/comments",
                context.owner, context.repo
            );
            if let Err(e) = api::post_json(ctx, &token, &cpath, &json!({ "body": comment })) {
                ctx.log_warn(&format!("Failed to comment on #{number}: {e}"));
            }
            if let Some(label) = &cfg.label {
                let lpath = format!(
                    "/repos/{}/{}/issues/{number}/labels",
                    context.owner, context.repo
                );
                if let Err(e) = api::post_json(ctx, &token, &lpath, &json!({ "labels": [label] })) {
                    ctx.log_warn(&format!("Failed to label #{number}: {e}"));
                }
            }
        }

        MiddlewareResult::ok(CreateReleaseOutput {
            name: out_name,
            url: out_url,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::GithubShared;
    use moonlit_pdk::changelog::Entry;
    use moonlit_pdk::process::{OutputChunk, StdioStream};
    use moonlit_pdk::testing::{run, MockHost};

    fn origin() -> OutputChunk {
        OutputChunk {
            stream: StdioStream::Stdout,
            text: "https://github.com/o/r.git".into(),
        }
    }
    fn base<'a>(
        host: &'a MockHost,
        sh: &'a GithubShared,
        pc: &'a GithubPluginConfig,
    ) -> Context<'a> {
        Context::new(host, "/repo".into(), "s".into())
            .with_state(sh)
            .with_plugin_config(pc)
    }

    #[test]
    fn blank_name_fails_before_http() {
        let host = MockHost::new();
        let sh = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = base(&host, &sh, &pc);
        let cfg = CreateReleaseInput {
            tag: "v1".into(),
            body: Some("x".into()),
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, cfg).into_wit();
        assert!(!w.successful);
        assert_eq!(
            w.error_message.as_deref(),
            Some("Release name is required.")
        );
        assert!(host.recorded_requests().is_empty());
    }

    #[test]
    fn blank_body_and_empty_changelog_fails() {
        let host = MockHost::new();
        let sh = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = base(&host, &sh, &pc);
        let cfg = CreateReleaseInput {
            name: "1.0".into(),
            tag: "v1".into(),
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, cfg).into_wit();
        assert!(!w.successful);
        assert_eq!(
            w.error_message.as_deref(),
            Some("Release body or changelog is required.")
        );
    }

    #[test]
    fn a_failed_release_request_fails_the_step_before_any_comment() {
        for (status, body, expected) in [
            (422, "taken", "GitHub API request failed (HTTP 422): taken"),
            (
                201,
                "not json",
                "response json: expected ident at line 1 column 2",
            ),
        ] {
            let host = MockHost::new()
                .with_process_result(0, vec![origin()])
                .with_http_response(status, body.as_bytes());
            let sh = GithubShared::default();
            let pc = GithubPluginConfig { token: "t".into() };
            let ctx = base(&host, &sh, &pc);
            let cfg = CreateReleaseInput {
                name: "1.0.0".into(),
                tag: "v1.0.0".into(),
                body: Some("notes".into()),
                pull_requests: vec![ItemRef { number: 7 }],
                ..Default::default()
            };
            let w = run(&CreateRelease, &ctx, cfg).into_wit();
            assert!(!w.successful);
            assert_eq!(w.error_message.as_deref(), Some(expected));
            let requests = host.recorded_requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].path_with_query, "/repos/o/r/releases");
        }
    }

    #[test]
    fn creates_release_and_emits_name_and_url() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()]) // resolve_context
            .with_http_response(
                201,
                br#"{"name":"1.0.0","html_url":"https://github.com/o/r/releases/1"}"#,
            );
        let sh = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = base(&host, &sh, &pc);
        let cfg = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, cfg).into_wit();
        assert!(w.successful);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        assert_eq!(m["name"], "\"1.0.0\"");
        assert_eq!(m["url"], "\"https://github.com/o/r/releases/1\"");
        // release POST body carried our fields
        let reqs = host.recorded_requests();
        let body: serde_json::Value =
            serde_json::from_slice(reqs[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(body["tag_name"], "v1.0.0");
        assert_eq!(body["draft"], false);
    }

    #[test]
    fn absent_body_renders_changelog_into_release_body() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()]) // resolve_context
            .with_http_response(
                201,
                br#"{"name":"1.0.0","html_url":"https://github.com/o/r/releases/1"}"#,
            );
        let sh = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = base(&host, &sh, &pc);
        let cfg = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: None,
            changelog: vec![Category {
                name: "Features".into(),
                icon: ":sparkles:".into(),
                summary: "New".into(),
                entries: vec![Entry {
                    sha: "abcdef1234".into(),
                    description: "y".into(),
                }],
            }],
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, cfg).into_wit();
        assert!(w.successful);
        // The release POST body should equal changelog::render with the repo's commit prefix.
        let reqs = host.recorded_requests();
        let body: serde_json::Value =
            serde_json::from_slice(reqs[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(
            body["body"],
            "## :sparkles: Features\n#### New\n- y ([abcdef1](https://github.com/o/r/commit/abcdef1234))\n\n"
        );
    }

    #[test]
    fn comments_on_related_pull_request() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()]) // resolve_context
            .with_http_response(
                201,
                br#"{"name":"1.0.0","html_url":"https://github.com/o/r/releases/1"}"#,
            ) // release POST
            .with_http_response(201, b"{}"); // comment POST
        let sh = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = base(&host, &sh, &pc);
        let cfg = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            pull_requests: vec![ItemRef { number: 7 }],
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, cfg).into_wit();
        assert!(w.successful);
        let reqs = host.recorded_requests();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[1].path_with_query, "/repos/o/r/issues/7/comments");
        let cbody: serde_json::Value =
            serde_json::from_slice(reqs[1].body.as_deref().unwrap()).unwrap();
        assert_eq!(
            cbody["body"],
            ":rocket: **New Release Published!**\n\n:tada: A new version of the project has just been released!\n\n**:bookmark: Link:** [`1.0.0`](https://github.com/o/r/releases/1)"
        );
    }

    #[test]
    fn target_commitish_is_sent_only_when_set() {
        for (target, expected) in [(Some("abc123"), Some("abc123")), (None, None)] {
            let host = MockHost::new()
                .with_process_result(0, vec![origin()])
                .with_http_response(201, br#"{"name":"1.0.0","html_url":"u"}"#);
            let sh = GithubShared::default();
            let pc = GithubPluginConfig { token: "t".into() };
            let ctx = base(&host, &sh, &pc);
            let cfg = CreateReleaseInput {
                name: "1.0.0".into(),
                tag: "git-v1.0.0".into(),
                body: Some("notes".into()),
                target_commitish: target.map(str::to_string),
                ..Default::default()
            };
            assert!(run(&CreateRelease, &ctx, cfg).is_success());
            let body: serde_json::Value =
                serde_json::from_slice(host.recorded_requests()[0].body.as_deref().unwrap())
                    .unwrap();
            assert_eq!(
                body.get("target_commitish").and_then(|v| v.as_str()),
                expected
            );
        }
    }
}
