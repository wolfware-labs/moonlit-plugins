//! `gitlab create-release` — create a GitLab release, then comment/label related items.

use moonlit_pdk::changelog::{self, Category};
use moonlit_pdk::prelude::*;
use serde_json::{json, Value};

use crate::api;
use crate::config::GitlabPluginConfig;
use crate::context::{resolve_context, GitlabContext};

/// Most merge requests and issues, together, that one run comments on and labels. A label
/// doubles the requests, and GitLab.com allows 60 comments in a minute.
const MAX_ITEMS: usize = 100;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ItemRef {
    /// Merge request or issue internal ID (iid).
    #[serde(alias = "number")]
    iid: i64,
}

#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct CreateReleaseInput {
    /// Release name/title. Required.
    name: String,
    /// Git tag the release points at. Required.
    tag: String,
    /// Label to add to the related MRs/issues after the release is created.
    label: Option<String>,
    /// Release description markdown. Overrides the changelog-rendered body when set.
    body: Option<String>,
    /// Structured changelog categories rendered into the release description when `body` is unset.
    changelog: Vec<Category>,
    /// Create the release as a draft. Defaults to false.
    draft: bool,
    /// Mark the release as a prerelease. Defaults to false.
    prerelease: bool,
    /// Merge requests to comment on and label after the release.
    #[serde(alias = "pullRequests")]
    merge_requests: Vec<ItemRef>,
    /// Issues to comment on and label after the release.
    issues: Vec<ItemRef>,
}

#[derive(Default)]
pub struct CreateRelease;

/// Output published by `create-release`: the release name and its URL.
#[derive(Serialize, schemars::JsonSchema)]
pub struct CreateReleaseOutput {
    pub name: String,
    pub url: String,
}

impl Middleware for CreateRelease {
    const NAME: &'static str = "create-release";
    const DESCRIPTION: &'static str = "create a GitLab release and annotate related items";
    type Input = CreateReleaseInput;
    type Output = CreateReleaseOutput;

    fn execute(&self, ctx: &Context, mut cfg: Self::Input) -> MiddlewareResult<Self::Output> {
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
        if cfg.draft {
            ctx.log_warn("GitLab does not support draft releases; ignoring the draft flag.");
        }
        let context = match resolve_context(ctx) {
            Ok(c) => c,
            Err(f) => return f,
        };
        let api_base = context.api_base();
        let token = ctx.plugin_config::<GitlabPluginConfig>().token.clone();

        // GitLab has no native prerelease flag: suffix the name instead.
        let release_name = if cfg.prerelease {
            format!("{} (pre-release)", cfg.name)
        } else {
            cfg.name.clone()
        };

        let body = if body_blank {
            changelog::render(&cfg.changelog, &context.commit_url_prefix())
        } else {
            cfg.body.clone().unwrap_or_default()
        };

        let payload = json!({
            "name": release_name,
            "tag_name": cfg.tag,
            "ref": "HEAD",
            "description": body,
        });
        let resp = match api::post_json(
            ctx,
            &api_base,
            &token,
            &format!("/projects/{}/releases", context.project_id),
            &payload,
        ) {
            Ok(r) => r,
            Err(e) => return MiddlewareResult::failure(e),
        };
        let created: Value = match resp.json() {
            Ok(v) => v,
            Err(e) => return MiddlewareResult::failure(e),
        };
        let out_name = created["name"]
            .as_str()
            .unwrap_or(&release_name)
            .to_string();
        let out_url = created["_links"]["self"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| format!("{}/-/releases/{}", context.web_url(), cfg.tag));

        // Comment + optional label on each related MR/issue (warn-and-continue).
        // Same comment body text as the github plugin.
        let comment = format!(
            ":rocket: **New Release Published!**\n\n\
             :tada: A new version of the project has just been released!\n\n\
             **:bookmark: Link:** [`{}`]({})",
            out_name, out_url
        );
        let total = cfg.merge_requests.len() + cfg.issues.len();
        cfg.merge_requests.truncate(MAX_ITEMS);
        cfg.issues.truncate(MAX_ITEMS - cfg.merge_requests.len());
        annotate(
            ctx,
            &api_base,
            &token,
            &context,
            "merge_requests",
            "merge request",
            &cfg.merge_requests,
            &comment,
            cfg.label.as_deref(),
        );
        annotate(
            ctx,
            &api_base,
            &token,
            &context,
            "issues",
            "issue",
            &cfg.issues,
            &comment,
            cfg.label.as_deref(),
        );

        let result = MiddlewareResult::ok(CreateReleaseOutput {
            name: out_name,
            url: out_url,
        });
        if total > MAX_ITEMS {
            return result.with_warning(format!(
                "Skipped {} of {total} related merge requests and issues: \
                 create-release comments on and labels at most {MAX_ITEMS}.",
                total - MAX_ITEMS
            ));
        }
        result
    }
}

/// Comment on and optionally label each item. MRs and issues have different API
/// path segments (`merge_requests` vs `issues`), so the collection + display kind
/// are passed in. Failures warn and continue (never fail the release).
#[allow(clippy::too_many_arguments)]
fn annotate(
    ctx: &Context,
    api_base: &str,
    token: &str,
    context: &GitlabContext,
    collection: &str,
    kind: &str,
    items: &[ItemRef],
    comment: &str,
    label: Option<&str>,
) {
    for item in items {
        let note_path = format!(
            "/projects/{}/{}/{}/notes",
            context.project_id, collection, item.iid
        );
        if let Err(e) = api::post_json(
            ctx,
            api_base,
            token,
            &note_path,
            &json!({ "body": comment }),
        ) {
            ctx.log_warn(&format!("Failed to comment on {kind} {}: {e}", item.iid));
        }
        if let Some(label) = label {
            let lpath = format!(
                "/projects/{}/{}/{}?add_labels={}",
                context.project_id,
                collection,
                item.iid,
                encode_query(label),
            );
            if let Err(e) = api::put(ctx, api_base, token, &lpath) {
                ctx.log_warn(&format!("Failed to label {kind} {}: {e}", item.iid));
            }
        }
    }
}

/// Percent-encode a query-parameter value (labels may contain spaces, etc.). The
/// unreserved set is RFC 3986's `A-Za-z0-9-._~`; everything else is `%XX`.
fn encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::GitlabShared;
    use moonlit_pdk::changelog::Entry;
    use moonlit_pdk::http::HttpMethod;
    use moonlit_pdk::process::{OutputChunk, StdioStream};
    use moonlit_pdk::testing::{run, MockHost};

    fn origin() -> OutputChunk {
        OutputChunk {
            stream: StdioStream::Stdout,
            text: "https://gitlab.com/o/r.git".into(),
        }
    }
    fn pc() -> GitlabPluginConfig {
        GitlabPluginConfig {
            token: "t".into(),
            base_url: "https://gitlab.com".into(),
        }
    }
    fn ctx_with<'a>(
        host: &'a MockHost,
        sh: &'a GitlabShared,
        cfg: &'a GitlabPluginConfig,
    ) -> Context<'a> {
        Context::new(host, "/repo".into(), "s".into())
            .with_state(sh)
            .with_plugin_config(cfg)
    }

    #[test]
    fn blank_name_fails_before_http() {
        let host = MockHost::new();
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            tag: "v1".into(),
            body: Some("x".into()),
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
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
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0".into(),
            tag: "v1".into(),
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(!w.successful);
        assert_eq!(
            w.error_message.as_deref(),
            Some("Release body or changelog is required.")
        );
    }

    #[test]
    fn a_failed_context_lookup_fails_the_step_before_any_request() {
        let host = MockHost::new().with_process_result(2, vec![]);
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(!w.successful);
        assert_eq!(
            w.error_message.as_deref(),
            Some("Remote 'origin' not found.")
        );
        let commands = host.recorded_commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].program, "git");
        assert_eq!(commands[0].args, ["remote", "get-url", "origin"]);
        assert!(host.recorded_requests().is_empty());
    }

    #[test]
    fn a_failed_release_request_fails_the_step_before_any_comment() {
        for (status, body, expected) in [
            (422, "taken", "GitLab API request failed (HTTP 422): taken"),
            (
                201,
                "not json",
                "response json: expected ident at line 1 column 2",
            ),
        ] {
            let host = MockHost::new()
                .with_process_result(0, vec![origin()])
                .with_http_response(status, body.as_bytes());
            let sh = GitlabShared::default();
            let cfg = pc();
            let ctx = ctx_with(&host, &sh, &cfg);
            let config = CreateReleaseInput {
                name: "1.0.0".into(),
                tag: "v1.0.0".into(),
                body: Some("notes".into()),
                merge_requests: vec![ItemRef { iid: 7 }],
                ..Default::default()
            };
            let w = run(&CreateRelease, &ctx, config).into_wit();
            assert!(!w.successful);
            assert_eq!(w.error_message.as_deref(), Some(expected));
            let requests = host.recorded_requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].method, HttpMethod::Post);
            assert_eq!(
                requests[0].path_with_query,
                "/api/v4/projects/o%2Fr/releases"
            );
        }
    }

    #[test]
    fn creates_release_and_emits_name_and_url() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(
                201,
                br#"{"name":"1.0.0","_links":{"self":"https://gitlab.com/o/r/-/releases/v1.0.0"}}"#,
            );
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(w.successful);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        assert_eq!(m["name"], "\"1.0.0\"");
        assert_eq!(m["url"], "\"https://gitlab.com/o/r/-/releases/v1.0.0\"");
        let reqs = host.recorded_requests();
        assert_eq!(reqs[0].path_with_query, "/api/v4/projects/o%2Fr/releases");
        let body: serde_json::Value =
            serde_json::from_slice(reqs[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(body["tag_name"], "v1.0.0");
        assert_eq!(body["ref"], "HEAD");
        assert_eq!(body["name"], "1.0.0");
        assert_eq!(body["description"], "notes");
    }

    #[test]
    fn prerelease_appends_marker_to_name() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(
                201,
                br#"{"name":"1.0.0 (pre-release)","_links":{"self":"u"}}"#,
            );
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            prerelease: true,
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(w.successful);
        let reqs = host.recorded_requests();
        let body: serde_json::Value =
            serde_json::from_slice(reqs[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(body["name"], "1.0.0 (pre-release)");
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        assert_eq!(m["name"], "\"1.0.0 (pre-release)\"");
    }

    #[test]
    fn draft_warns_and_is_ignored() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(201, br#"{"name":"1.0.0","_links":{"self":"u"}}"#);
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            draft: true,
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(w.successful);
        assert!(host
            .logs()
            .iter()
            .any(|(_, m)| m == "GitLab does not support draft releases; ignoring the draft flag."));
    }

    #[test]
    fn absent_body_renders_changelog_into_description() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(201, br#"{"name":"1.0.0","_links":{"self":"u"}}"#);
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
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
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(w.successful);
        let reqs = host.recorded_requests();
        let body: serde_json::Value =
            serde_json::from_slice(reqs[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(
            body["description"],
            "## :sparkles: Features\n#### New\n- y ([abcdef1](https://gitlab.com/o/r/-/commit/abcdef1234))\n\n"
        );
    }

    #[test]
    fn comments_on_related_merge_request() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(
                201,
                br#"{"name":"1.0.0","_links":{"self":"https://gitlab.com/o/r/-/releases/v1.0.0"}}"#,
            ) // release POST
            .with_http_response(201, b"{}"); // MR note POST
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            merge_requests: vec![ItemRef { iid: 7 }],
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(w.successful);
        let reqs = host.recorded_requests();
        assert_eq!(reqs.len(), 2);
        assert_eq!(
            reqs[1].path_with_query,
            "/api/v4/projects/o%2Fr/merge_requests/7/notes"
        );
        let cbody: serde_json::Value =
            serde_json::from_slice(reqs[1].body.as_deref().unwrap()).unwrap();
        assert_eq!(
            cbody["body"],
            ":rocket: **New Release Published!**\n\n:tada: A new version of the project has just been released!\n\n**:bookmark: Link:** [`1.0.0`](https://gitlab.com/o/r/-/releases/v1.0.0)"
        );
    }

    #[test]
    fn labels_issue_via_type_specific_path() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(201, br#"{"name":"1.0.0","_links":{"self":"u"}}"#) // release POST
            .with_http_response(201, b"{}") // issue note POST
            .with_http_response(200, b"{}"); // issue label PUT
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            label: Some("released".into()),
            issues: vec![ItemRef { iid: 9 }],
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(w.successful);
        let reqs = host.recorded_requests();
        assert_eq!(
            reqs[1].path_with_query,
            "/api/v4/projects/o%2Fr/issues/9/notes"
        );
        assert_eq!(
            reqs[2].path_with_query,
            "/api/v4/projects/o%2Fr/issues/9?add_labels=released"
        );
    }

    struct Annotated {
        paths: Vec<String>,
        warnings: Vec<String>,
    }

    /// Merge requests start at 1 and issues at 1001. The paths exclude the release itself.
    fn annotated(merge_requests: i64, issues: i64, label: Option<&str>) -> Annotated {
        let mut host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(201, br#"{"name":"1.0.0","_links":{"self":"u"}}"#);
        for _ in 0..merge_requests + issues {
            host = host.with_http_response(201, b"{}");
            if label.is_some() {
                host = host.with_http_response(200, b"{}");
            }
        }
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            label: label.map(str::to_string),
            merge_requests: (1..=merge_requests).map(|iid| ItemRef { iid }).collect(),
            issues: (1001..1001 + issues).map(|iid| ItemRef { iid }).collect(),
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        assert!(host.logs().is_empty());
        let requests = host.recorded_requests();
        assert_eq!(
            requests[0].path_with_query,
            "/api/v4/projects/o%2Fr/releases"
        );
        Annotated {
            paths: requests
                .into_iter()
                .skip(1)
                .map(|r| r.path_with_query)
                .collect(),
            warnings: w.warnings,
        }
    }

    #[test]
    fn items_over_the_limit_are_skipped_with_a_warning() {
        let sent = annotated(60, 60, None);
        let expected: Vec<_> = (1..=60)
            .map(|iid| format!("/api/v4/projects/o%2Fr/merge_requests/{iid}/notes"))
            .chain((1001..=1040).map(|iid| format!("/api/v4/projects/o%2Fr/issues/{iid}/notes")))
            .collect();
        assert_eq!(sent.paths, expected);
        assert_eq!(
            sent.warnings,
            ["Skipped 20 of 120 related merge requests and issues: \
              create-release comments on and labels at most 100."]
        );
    }

    #[test]
    fn merge_requests_alone_can_reach_the_limit() {
        let sent = annotated(101, 1, Some("released"));
        assert_eq!(sent.paths.len(), 200);
        assert_eq!(
            sent.paths[198..],
            [
                "/api/v4/projects/o%2Fr/merge_requests/100/notes",
                "/api/v4/projects/o%2Fr/merge_requests/100?add_labels=released"
            ]
        );
        assert_eq!(
            sent.warnings,
            ["Skipped 2 of 102 related merge requests and issues: \
              create-release comments on and labels at most 100."]
        );
    }

    #[test]
    fn exactly_the_limit_gives_no_warning() {
        let sent = annotated(40, 60, None);
        assert_eq!(sent.paths.len(), 100);
        assert!(sent.warnings.is_empty());
    }

    #[test]
    fn one_item_over_the_limit_is_skipped_with_a_warning() {
        let sent = annotated(101, 0, None);
        assert_eq!(sent.paths.len(), 100);
        assert_eq!(
            sent.warnings,
            ["Skipped 1 of 101 related merge requests and issues: \
              create-release comments on and labels at most 100."]
        );
    }

    #[test]
    fn a_refused_comment_or_label_is_logged_and_the_step_goes_on() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()]) // resolve_context
            .with_http_response(201, br#"{"name":"1.0.0","_links":{"self":"u"}}"#) // release
            .with_http_response(422, b"locked") // comment on MR 7
            .with_http_response(404, b"gone") // label MR 7
            .with_http_response(201, b"{}") // comment on MR 8
            .with_http_response(200, b"{}") // label MR 8
            .with_http_response(201, b"{}") // comment on issue 9
            .with_http_response(200, b"{}"); // label issue 9
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            label: Some("released".into()),
            merge_requests: vec![ItemRef { iid: 7 }, ItemRef { iid: 8 }],
            issues: vec![ItemRef { iid: 9 }],
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        assert!(w.warnings.is_empty());
        assert_eq!(
            host.logs(),
            [
                (
                    LogLevel::Warn,
                    "Failed to comment on merge request 7: GitLab API request failed (HTTP 422): locked"
                        .to_string()
                ),
                (
                    LogLevel::Warn,
                    "Failed to label merge request 7: GitLab API request failed (HTTP 404): gone"
                        .to_string()
                ),
            ]
        );
        let requests = host.recorded_requests();
        let sent: Vec<_> = requests
            .iter()
            .map(|r| (r.method, r.path_with_query.as_str()))
            .collect();
        assert_eq!(
            sent,
            [
                (HttpMethod::Post, "/api/v4/projects/o%2Fr/releases"),
                (
                    HttpMethod::Post,
                    "/api/v4/projects/o%2Fr/merge_requests/7/notes"
                ),
                (
                    HttpMethod::Put,
                    "/api/v4/projects/o%2Fr/merge_requests/7?add_labels=released"
                ),
                (
                    HttpMethod::Post,
                    "/api/v4/projects/o%2Fr/merge_requests/8/notes"
                ),
                (
                    HttpMethod::Put,
                    "/api/v4/projects/o%2Fr/merge_requests/8?add_labels=released"
                ),
                (HttpMethod::Post, "/api/v4/projects/o%2Fr/issues/9/notes"),
                (
                    HttpMethod::Put,
                    "/api/v4/projects/o%2Fr/issues/9?add_labels=released"
                ),
            ]
        );
    }

    #[test]
    fn item_ref_accepts_number_alias() {
        let r: ItemRef = serde_json::from_str(r#"{"number":5}"#).unwrap();
        assert_eq!(r.iid, 5);
    }

    #[test]
    fn pull_requests_alias_is_accepted() {
        let cfg: CreateReleaseInput =
            serde_json::from_str(r#"{"pullRequests":[{"iid":7}]}"#).unwrap();
        let iids: Vec<_> = cfg.merge_requests.iter().map(|r| r.iid).collect();
        assert_eq!(iids, [7]);
    }

    #[test]
    fn blank_tag_fails_with_exact_message() {
        let host = MockHost::new();
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0".into(),
            body: Some("x".into()),
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(!w.successful);
        assert_eq!(w.error_message.as_deref(), Some("Release tag is required."));
        assert!(host.recorded_requests().is_empty());
    }

    #[test]
    fn labels_merge_request_with_url_encoded_label() {
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(201, br#"{"name":"1.0.0","_links":{"self":"u"}}"#) // release POST
            .with_http_response(201, b"{}") // MR note POST
            .with_http_response(200, b"{}"); // MR label PUT
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = CreateReleaseInput {
            name: "1.0.0".into(),
            tag: "v1.0.0".into(),
            body: Some("notes".into()),
            label: Some("to release".into()),
            merge_requests: vec![ItemRef { iid: 7 }],
            ..Default::default()
        };
        let w = run(&CreateRelease, &ctx, config).into_wit();
        assert!(w.successful);
        let reqs = host.recorded_requests();
        assert_eq!(
            reqs[1].path_with_query,
            "/api/v4/projects/o%2Fr/merge_requests/7/notes"
        );
        // The space in the label is percent-encoded in the add_labels query param.
        assert_eq!(
            reqs[2].path_with_query,
            "/api/v4/projects/o%2Fr/merge_requests/7?add_labels=to%20release"
        );
    }
}
