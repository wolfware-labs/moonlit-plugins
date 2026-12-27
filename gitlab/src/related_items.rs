//! `gitlab related-items` — merged MRs (and their closed issues) for a commit set.

use std::collections::HashSet;

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use moonlit_pdk::prelude::*;
use serde::Serialize;
use serde_json::Value;

use crate::api;
use crate::config::GitlabPluginConfig;
use crate::context::{resolve_context, GitlabContext};

/// Most merge requests one run looks up the closed issues of, each with its own request.
const MAX_ISSUE_LOOKUPS: usize = 500;

/// Most issues taken from one merge request, all in one request. GitLab's largest page is 100.
const MAX_ISSUES_PER_MERGE_REQUEST: usize = 50;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CommitRef {
    /// Commit SHA to find related merge requests and issues for.
    sha: String,
    /// Author date in RFC 3339, as `git.commits` publishes it. When every commit has
    /// a valid RFC 3339 date, only merge requests updated since a day before the
    /// oldest of these dates are listed.
    date: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct RelatedItemsInput {
    /// Commits to inspect for merged MRs and their closed issues.
    commits: Vec<CommitRef>,
    /// Include merged merge requests in the result. Defaults to true.
    #[serde(alias = "includePullRequests")]
    include_merge_requests: bool,
    /// Include issues closed by those merge requests. Defaults to true.
    include_issues: bool,
}

impl Default for RelatedItemsInput {
    fn default() -> Self {
        Self {
            commits: Vec::new(),
            include_merge_requests: true,
            include_issues: true,
        }
    }
}

#[derive(Serialize, Clone, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct MrOut {
    iid: i64,
    title: String,
    description: Option<String>,
    state: String,
    created_at: String,
    updated_at: String,
    merged_at: Option<String>,
    merge_commit_sha: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct IssueOut {
    iid: i64,
    title: String,
    description: Option<String>,
    state: String,
    created_at: String,
    updated_at: String,
    closed_at: Option<String>,
    merge_request_iid: i64,
}

/// Output published by `related-items`. Every list is present, also when it is empty,
/// so that a later step can read it. `mrs` and `prs` carry the same merge-request list
/// (a compatibility alias).
#[derive(Serialize, Default, schemars::JsonSchema)]
pub struct RelatedItemsOutput {
    mrs: Vec<MrOut>,
    prs: Vec<MrOut>,
    issues: Vec<IssueOut>,
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}
fn opt(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(String::from)
}

fn map_mr(v: &Value) -> MrOut {
    MrOut {
        iid: v["iid"].as_i64().unwrap_or(0),
        title: s(v, "title"),
        description: opt(v, "description"),
        state: s(v, "state"),
        created_at: s(v, "created_at"),
        updated_at: s(v, "updated_at"),
        merged_at: opt(v, "merged_at"),
        merge_commit_sha: opt(v, "merge_commit_sha"),
    }
}

/// An estimate of the earliest last update a matching merge request can have: the
/// oldest author date, less a day. A commit is normally written before its merge
/// request merges, and the merge updates the merge request. The day covers a clock
/// that is up to a day fast, no more. An old date only lengthens the listing, up to
/// the page cap. `None` when a commit has no readable date.
fn oldest_update(commits: &[CommitRef]) -> Option<DateTime<Utc>> {
    let dates: Option<Vec<DateTime<Utc>>> = commits
        .iter()
        .map(|c| {
            let date = DateTime::parse_from_rfc3339(c.date.as_deref()?).ok()?;
            Some(date.to_utc())
        })
        .collect();
    dates?.into_iter().min().map(|t| t - TimeDelta::days(1))
}

/// Looks up the issues that `mrs` close, newest first. An issue that several close is
/// credited to the first of them. Returns them with a warning for each merge request
/// that closes more than `MAX_ISSUES_PER_MERGE_REQUEST`.
fn look_up_issues(
    ctx: &Context,
    token: &str,
    context: &GitlabContext,
    mrs: &[MrOut],
) -> Result<(Vec<IssueOut>, Vec<String>), String> {
    if mrs.len() > MAX_ISSUE_LOOKUPS {
        return Err(format!(
            "The commits match {} merge requests, and related-items looks up the issues of at most {MAX_ISSUE_LOOKUPS}. \
             Pass fewer commits, or set includeIssues to false.",
            mrs.len()
        ));
    }

    let mut seen: HashSet<i64> = HashSet::new();
    let mut issues = Vec::new();
    let mut warnings = Vec::new();
    for mr in mrs {
        // GitLab's own list of the issues that the merge closes.
        let path = format!(
            "/projects/{}/merge_requests/{}/closes_issues",
            context.project_id, mr.iid
        );
        let (closed, more) = api::get_first(
            ctx,
            &context.api_base(),
            token,
            &path,
            MAX_ISSUES_PER_MERGE_REQUEST,
        )?;
        if more {
            warnings.push(format!(
                "Some issues closed by merge request !{} were skipped: the limit is {MAX_ISSUES_PER_MERGE_REQUEST} per merge request.",
                mr.iid
            ));
        }
        for v in &closed {
            let iid = v["iid"].as_i64().unwrap_or(0);
            if !seen.insert(iid) {
                continue;
            }
            issues.push(IssueOut {
                iid,
                title: s(v, "title"),
                description: opt(v, "description"),
                state: s(v, "state"),
                created_at: s(v, "created_at"),
                updated_at: s(v, "updated_at"),
                closed_at: opt(v, "closed_at"),
                merge_request_iid: mr.iid,
            });
        }
    }
    issues.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok((issues, warnings))
}

#[derive(Default)]
pub struct RelatedItems;

impl Middleware for RelatedItems {
    const NAME: &'static str = "related-items";
    const DESCRIPTION: &'static str = "merged MRs and closed issues for a commit set";
    type Input = RelatedItemsInput;
    type Output = RelatedItemsOutput;

    fn execute(&self, ctx: &Context, cfg: Self::Input) -> MiddlewareResult<Self::Output> {
        if cfg.commits.is_empty() {
            ctx.log_info("No commits provided; skipping related-items lookup.");
            return MiddlewareResult::ok(RelatedItemsOutput::default());
        }
        let context = match resolve_context(ctx) {
            Ok(c) => c,
            Err(f) => return f,
        };
        let api_base = context.api_base();
        let token = ctx.plugin_config::<GitlabPluginConfig>().token.clone();
        // The `Z` form holds no `+`, so it needs no percent-encoding.
        let updated_after = oldest_update(&cfg.commits)
            .map(|t| t.to_rfc3339_opts(SecondsFormat::Secs, true))
            .map(|t| format!("&updated_after={t}"))
            .unwrap_or_default();
        let shas: HashSet<String> = cfg.commits.into_iter().map(|c| c.sha).collect();

        // Fetch raw merged MRs so we can match on BOTH merge_commit_sha and
        // squash_commit_sha (squash-merged MRs record only the latter).
        let mut mrs: Vec<MrOut> = Vec::new();
        if cfg.include_merge_requests {
            let raw = match api::get_paginated(
                ctx,
                &api_base,
                &token,
                &format!(
                    "/projects/{}/merge_requests?state=merged{updated_after}",
                    context.project_id
                ),
            ) {
                Ok(v) => v,
                Err(e) => return MiddlewareResult::failure(e),
            };
            let mut seen_mrs: HashSet<i64> = HashSet::new();
            mrs = raw
                .iter()
                .filter(|v| {
                    let merged = v["merge_commit_sha"]
                        .as_str()
                        .map(|s| shas.contains(s))
                        .unwrap_or(false);
                    let squashed = v["squash_commit_sha"]
                        .as_str()
                        .map(|s| shas.contains(s))
                        .unwrap_or(false);
                    merged || squashed
                })
                .map(map_mr)
                .filter(|mr| seen_mrs.insert(mr.iid))
                .collect();
            mrs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        }

        let (issues, warnings) = if cfg.include_issues {
            match look_up_issues(ctx, &token, &context, &mrs) {
                Ok(found) => found,
                Err(e) => return MiddlewareResult::failure(e),
            }
        } else {
            Default::default()
        };

        let result = MiddlewareResult::ok(RelatedItemsOutput {
            mrs: mrs.clone(),
            prs: mrs,
            issues,
        });
        warnings
            .into_iter()
            .fold(result, |result, warning| result.with_warning(warning))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::GitlabShared;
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

    /// The output of a run that finds nothing: every list, empty.
    fn empty_lists() -> std::collections::HashMap<String, String> {
        ["mrs", "prs", "issues"]
            .map(|list| (list.to_string(), "[]".to_string()))
            .into()
    }

    #[test]
    fn empty_commits_succeeds_without_http() {
        let host = MockHost::new();
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let w = run(&RelatedItems, &ctx, RelatedItemsInput::default()).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        let output: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        assert_eq!(output, empty_lists());
        assert!(host.recorded_requests().is_empty());
    }

    #[test]
    fn a_failed_context_lookup_fails_the_step_before_any_request() {
        let host = MockHost::new().with_process_result(2, vec![]);
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            ..Default::default()
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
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
    fn keeps_mrs_matching_merge_commit_sha_and_emits_prs_alias() {
        let mrs = br#"[
            {"iid":7,"title":"a","description":"","state":"merged","created_at":"2026-02-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"aaa"},
            {"iid":8,"title":"b","description":"","state":"merged","created_at":"2026-03-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"zzz"}
        ]"#;
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(200, mrs);
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_merge_requests: true,
            include_issues: false,
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
        assert!(w.successful);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let out: serde_json::Value = serde_json::from_str(&m["mrs"]).unwrap();
        assert_eq!(out.as_array().unwrap().len(), 1);
        assert_eq!(out[0]["iid"], 7);
        assert_eq!(out[0]["mergeCommitSha"], "aaa");
        assert_eq!(m["mrs"], m["prs"]); // alias identical
                                        // GitLab MR API path with URL-encoded project id.
        assert_eq!(
            host.recorded_requests()[0].path_with_query,
            "/api/v4/projects/o%2Fr/merge_requests?state=merged&per_page=100"
        );
        // includeIssues is false
        assert_eq!(m["issues"], "[]");
    }

    #[test]
    fn matches_squash_commit_sha() {
        let mrs = br#"[
            {"iid":9,"title":"c","description":null,"state":"merged","created_at":"2026-04-01T00:00:00Z","updated_at":"x","merged_at":"y","squash_commit_sha":"sqsq"}
        ]"#;
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(200, mrs);
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "sqsq".into(),
                date: None,
            }],
            include_merge_requests: true,
            include_issues: false,
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
        assert!(w.successful);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let out: serde_json::Value = serde_json::from_str(&m["mrs"]).unwrap();
        assert_eq!(out.as_array().unwrap().len(), 1);
        assert_eq!(out[0]["iid"], 9);
    }

    #[test]
    fn links_closed_issues_via_endpoint() {
        let mrs = br#"[
            {"iid":7,"title":"a","description":"","state":"merged","created_at":"2026-02-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"aaa"}
        ]"#;
        let closes = br#"[
            {"iid":42,"title":"bug","description":"b","state":"closed","created_at":"2026-01-01T00:00:00Z","updated_at":"x","closed_at":"z"}
        ]"#;
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(200, mrs) // merge_requests?state=merged
            .with_http_response(200, closes); // merge_requests/7/closes_issues
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_merge_requests: true,
            include_issues: true,
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
        assert!(w.successful);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let issues: serde_json::Value = serde_json::from_str(&m["issues"]).unwrap();
        assert_eq!(issues.as_array().unwrap().len(), 1);
        assert_eq!(issues[0]["iid"], 42);
        assert_eq!(issues[0]["mergeRequestIid"], 7);
        assert_eq!(
            host.recorded_requests()[1].path_with_query,
            "/api/v4/projects/o%2Fr/merge_requests/7/closes_issues?per_page=50"
        );
    }

    #[test]
    fn include_pull_requests_alias_is_accepted() {
        // The camelCase alias `includePullRequests` must deserialize into include_merge_requests.
        let cfg: RelatedItemsInput = serde_json::from_str(
            r#"{"commits":[],"includePullRequests":false,"includeIssues":false}"#,
        )
        .unwrap();
        assert!(!cfg.include_merge_requests);
        assert!(!cfg.include_issues);
    }

    #[test]
    fn sorts_mrs_by_created_at_desc() {
        // Two matching MRs, older listed first by the API; output must be newest-first.
        let mrs = br#"[
            {"iid":1,"title":"old","description":"","state":"merged","created_at":"2026-01-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"aaa"},
            {"iid":2,"title":"new","description":"","state":"merged","created_at":"2026-05-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"bbb"}
        ]"#;
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(200, mrs);
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: vec![
                CommitRef {
                    sha: "aaa".into(),
                    date: None,
                },
                CommitRef {
                    sha: "bbb".into(),
                    date: None,
                },
            ],
            include_merge_requests: true,
            include_issues: false,
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
        assert!(w.successful);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let out: serde_json::Value = serde_json::from_str(&m["mrs"]).unwrap();
        assert_eq!(out[0]["iid"], 2, "newest MR first");
        assert_eq!(out[1]["iid"], 1);
    }

    #[test]
    fn sorts_issues_by_created_at_desc() {
        // One merge request closes two issues, the older one listed first by the API.
        let mrs = br#"[
            {"iid":7,"title":"a","description":"","state":"merged","created_at":"2026-02-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"aaa"}
        ]"#;
        let closes = br#"[
            {"iid":41,"title":"old","description":"b","state":"closed","created_at":"2026-01-01T00:00:00Z","updated_at":"x","closed_at":"z"},
            {"iid":42,"title":"new","description":"b","state":"closed","created_at":"2026-01-02T00:00:00Z","updated_at":"x","closed_at":"z"}
        ]"#;
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(200, mrs)
            .with_http_response(200, closes);
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_merge_requests: true,
            include_issues: true,
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let issues: Value = serde_json::from_str(&m["issues"]).unwrap();
        assert_eq!(issues.as_array().unwrap().len(), 2);
        assert_eq!(issues[0]["iid"], 42, "newest issue first");
        assert_eq!(issues[1]["iid"], 41);
    }

    #[test]
    fn dedups_issue_closed_by_multiple_mrs() {
        // Two matched MRs whose closes_issues both return issue 42 → one issue out.
        let mrs = br#"[
            {"iid":7,"title":"a","description":"","state":"merged","created_at":"2026-02-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"aaa"},
            {"iid":8,"title":"b","description":"","state":"merged","created_at":"2026-03-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"bbb"}
        ]"#;
        let closes = br#"[
            {"iid":42,"title":"bug","description":"b","state":"closed","created_at":"2026-01-01T00:00:00Z","updated_at":"x","closed_at":"z"}
        ]"#;
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(200, mrs) // merge_requests
            .with_http_response(200, closes) // MR 8 closes_issues (newest-first) → 42
            .with_http_response(200, closes); // MR 7 closes_issues → 42 again (deduped)
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: vec![
                CommitRef {
                    sha: "aaa".into(),
                    date: None,
                },
                CommitRef {
                    sha: "bbb".into(),
                    date: None,
                },
            ],
            include_merge_requests: true,
            include_issues: true,
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
        assert!(w.successful);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let issues: serde_json::Value = serde_json::from_str(&m["issues"]).unwrap();
        assert_eq!(issues.as_array().unwrap().len(), 1, "issue 42 appears once");
        assert_eq!(issues[0]["iid"], 42);
    }

    fn merge_request(iid: i64, sha: &str) -> Value {
        serde_json::json!({
            "iid": iid, "title": "t", "description": "", "state": "merged",
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-02-01T00:00:00Z",
            "merged_at": "2026-02-01T00:00:00Z", "merge_commit_sha": sha,
        })
    }

    /// Runs the step on commits given as `(sha, date)`; each page but the last links to a next one.
    /// Returns the merge requests' iids and the request paths.
    fn listed(commits: &[(&str, Option<&str>)], pages: &[Vec<Value>]) -> (Vec<i64>, Vec<String>) {
        let mut host = MockHost::new().with_process_result(0, vec![origin()]);
        for (i, page) in pages.iter().enumerate() {
            let headers = if i + 1 < pages.len() {
                let next = format!(
                    "<https://gitlab.com/api/v4/projects/o%2Fr/merge_requests?page={}>; rel=\"next\"",
                    i + 2
                );
                vec![("link".to_string(), next)]
            } else {
                Vec::new()
            };
            host =
                host.with_http_response_headers(200, headers, &serde_json::to_vec(page).unwrap());
        }
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: commits
                .iter()
                .map(|(sha, date)| {
                    serde_json::from_value(serde_json::json!({ "sha": sha, "date": date })).unwrap()
                })
                .collect(),
            include_merge_requests: true,
            include_issues: false,
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let mrs: Vec<Value> = serde_json::from_str(&m["mrs"]).unwrap();
        let iids = mrs.iter().map(|mr| mr["iid"].as_i64().unwrap()).collect();
        let paths = host
            .recorded_requests()
            .into_iter()
            .map(|r| r.path_with_query)
            .collect();
        (iids, paths)
    }

    #[test]
    fn a_merge_request_that_closes_no_issue_gives_an_empty_issue_list() {
        let page = serde_json::to_vec(&[merge_request(7, "aaa")]).unwrap();
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(200, &page)
            .with_http_response(200, b"[]"); // merge_requests/7/closes_issues
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_merge_requests: true,
            include_issues: true,
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let mrs: Value = serde_json::from_str(&m["mrs"]).unwrap();
        assert_eq!(mrs[0]["iid"], 7);
        assert_eq!(m.get("issues").map(String::as_str), Some("[]"));
    }

    #[test]
    fn asks_only_for_merge_requests_updated_since_the_oldest_date() {
        // The oldest author date is 2026-01-31T23:00:00Z; the bound is a day earlier.
        let commits = [
            ("aaa", Some("2026-02-10T00:00:00Z")),
            ("bbb", Some("2026-02-01T01:00:00+02:00")),
        ];
        let (_, paths) = listed(&commits, &[vec![]]);
        assert_eq!(
            paths,
            ["/api/v4/projects/o%2Fr/merge_requests?state=merged&updated_after=2026-01-30T23:00:00Z&per_page=100"]
        );
    }

    #[test]
    fn a_commit_without_a_readable_date_lists_every_merge_request() {
        for date in [None, Some(""), Some("yesterday")] {
            let commits = [("aaa", Some("2026-02-01T00:00:00Z")), ("bbb", date)];
            let (iids, paths) = listed(&commits, &[vec![merge_request(1, "bbb")]]);
            assert_eq!(iids, [1], "{date:?}");
            assert_eq!(
                paths,
                ["/api/v4/projects/o%2Fr/merge_requests?state=merged&per_page=100"],
                "{date:?}"
            );
        }
    }

    #[test]
    fn merge_request_repeated_on_the_next_page_is_kept_once() {
        let page = || vec![merge_request(1, "aaa")];
        let (iids, _) = listed(&[("aaa", None)], &[page(), page()]);
        assert_eq!(iids, [1]);
    }

    #[test]
    fn a_failed_listing_fails_the_step() {
        let outside = "<https://other.example/api/v4/x>; rel=\"next\"";
        for (status, headers, expected) in [
            (
                200,
                vec![("link".to_string(), outside.to_string())],
                "GitLab API returned a next page link that is not a page of https://gitlab.com/api/v4/projects/o%2Fr/merge_requests: ",
            ),
            (500, Vec::new(), "GitLab API request failed (HTTP 500): "),
        ] {
            // The page holds a match, so a step that went on would ask for its issues.
            let page = serde_json::to_vec(&[merge_request(1, "aaa")]).unwrap();
            let host = MockHost::new()
                .with_process_result(0, vec![origin()])
                .with_http_response_headers(status, headers, &page);
            let sh = GitlabShared::default();
            let cfg = pc();
            let ctx = ctx_with(&host, &sh, &cfg);
            let config = RelatedItemsInput {
                commits: vec![CommitRef {
                    sha: "aaa".into(),
                    date: None,
                }],
                include_merge_requests: true,
                include_issues: true,
            };
            let w = run(&RelatedItems, &ctx, config).into_wit();
            assert!(!w.successful, "{expected}");
            assert!(w.output.is_empty(), "{expected}");
            let error = w.error_message.unwrap_or_default();
            assert!(error.starts_with(expected), "{error}");
            assert_eq!(host.recorded_requests().len(), 1, "{expected}");
        }
    }

    /// GitLab's reply to one request for the issues a merge request closes.
    struct Closing {
        status: u16,
        iids: Vec<i64>,
        next: Option<&'static str>,
    }

    fn closing(iids: impl IntoIterator<Item = i64>) -> Closing {
        Closing {
            status: 200,
            iids: iids.into_iter().collect(),
            next: None,
        }
    }

    struct Linked {
        error: Option<String>,
        warnings: Vec<String>,
        /// Each issue's iid, and the iid of the merge request it is credited to.
        issues: Vec<(i64, i64)>,
        paths: Vec<String>,
    }

    /// Runs the step, issues included, on one matching merge request per reply. The first
    /// reply is for the first merge request in the output, which has the highest iid; the
    /// last one is for merge request 1.
    fn linked(replies: &[Closing]) -> Linked {
        let mrs: Vec<Value> = (1..=replies.len())
            .map(|n| {
                let mut mr = merge_request(n as i64, "aaa");
                mr["created_at"] = format!("2026-01-01T00:{:02}:{:02}Z", n / 60, n % 60).into();
                mr
            })
            .collect();
        // The mock host can hold more merge requests on one page than GitLab sends.
        let mut host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(200, &serde_json::to_vec(&mrs).unwrap());
        for reply in replies {
            let issues: Vec<Value> = reply
                .iids
                .iter()
                .map(|iid| serde_json::json!({ "iid": iid }))
                .collect();
            let headers = reply
                .next
                .map(|url| ("link".to_string(), format!("<{url}>; rel=\"next\"")))
                .into_iter()
                .collect();
            host = host.with_http_response_headers(
                reply.status,
                headers,
                &serde_json::to_vec(&issues).unwrap(),
            );
        }
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_merge_requests: true,
            include_issues: true,
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let issues: Vec<Value> = m
            .get("issues")
            .map(|issues| serde_json::from_str(issues).unwrap())
            .unwrap_or_default();
        Linked {
            error: w.error_message,
            warnings: w.warnings,
            issues: issues
                .iter()
                .map(|issue| {
                    let iid = |key: &str| issue[key].as_i64().unwrap();
                    (iid("iid"), iid("mergeRequestIid"))
                })
                .collect(),
            paths: host
                .recorded_requests()
                .into_iter()
                .map(|r| r.path_with_query)
                .collect(),
        }
    }

    #[test]
    fn without_merge_requests_nothing_is_requested() {
        let host = MockHost::new().with_process_result(0, vec![origin()]);
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let config = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_merge_requests: false,
            include_issues: true,
        };
        let w = run(&RelatedItems, &ctx, config).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        let output: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        assert_eq!(output, empty_lists());
        assert!(host.recorded_requests().is_empty());
    }

    #[test]
    fn an_issue_two_merge_requests_close_is_credited_to_the_first_in_the_output() {
        let found = linked(&[closing([5, 7]), closing([5, 6])]);
        assert_eq!(found.error, None);
        assert_eq!(found.issues, [(5, 2), (7, 2), (6, 1)]);
        assert_eq!(found.paths.len(), 1 + 2);
        assert!(found.warnings.is_empty(), "{:?}", found.warnings);
    }

    #[test]
    fn too_many_merge_requests_fail_before_the_first_issue_lookup() {
        let replies: Vec<Closing> = (0..501).map(|_| closing([])).collect();
        let found = linked(&replies);
        assert_eq!(
            found.error.as_deref(),
            Some("The commits match 501 merge requests, and related-items looks up the issues of at most 500. Pass fewer commits, or set includeIssues to false.")
        );
        assert_eq!(found.paths.len(), 1);
    }

    #[test]
    fn the_issue_lookup_limit_itself_is_allowed() {
        let replies: Vec<Closing> = (0..500).map(|_| closing([])).collect();
        let found = linked(&replies);
        assert_eq!(found.error, None);
        assert_eq!(found.paths.len(), 1 + 500);
    }

    #[test]
    fn a_failed_issue_lookup_fails_the_step() {
        for status in [401, 403, 404, 429, 500] {
            let failed = Closing {
                status,
                ..closing([])
            };
            let found = linked(&[failed, closing([1])]);
            assert!(found.error.is_some(), "{status}");
            assert_eq!(found.paths.len(), 2, "{status}");
        }
    }

    #[test]
    fn issues_over_the_limit_of_one_merge_request_are_skipped_with_a_warning() {
        // The link is not followed, so its address does not matter.
        for next in [
            "https://gitlab.com/api/v4/next?page=2",
            "http://gitlab.internal/api/v4/next?page=2",
        ] {
            let long = Closing {
                next: Some(next),
                ..closing(1..=50)
            };
            let found = linked(&[long, closing([51])]);
            assert_eq!(found.error, None, "{next}");
            assert_eq!(found.issues.len(), 51, "{next}");
            assert_eq!(found.issues.last(), Some(&(51, 1)), "{next}");
            assert_eq!(
                found.paths[1..],
                [
                    "/api/v4/projects/o%2Fr/merge_requests/2/closes_issues?per_page=50",
                    "/api/v4/projects/o%2Fr/merge_requests/1/closes_issues?per_page=50",
                ],
                "{next}"
            );
            assert_eq!(
                found.warnings,
                ["Some issues closed by merge request !2 were skipped: the limit is 50 per merge request."],
                "{next}"
            );
        }
    }

    #[test]
    fn exactly_the_limit_of_one_merge_request_gives_no_warning() {
        let found = linked(&[closing(1..=50)]);
        assert_eq!(found.error, None);
        assert_eq!(found.issues.len(), 50);
        assert!(found.warnings.is_empty(), "{:?}", found.warnings);
    }

    #[test]
    fn oversized_page_without_a_next_link_keeps_the_first_50_issues_and_warns() {
        let found = linked(&[closing(1..=51)]);
        assert_eq!(found.error, None);
        let expected: Vec<_> = (1..=50).map(|iid| (iid, 1)).collect();
        assert_eq!(found.issues, expected);
        assert_eq!(found.paths.len(), 2);
        assert_eq!(
            found.warnings,
            ["Some issues closed by merge request !1 were skipped: the limit is 50 per merge request."]
        );
    }
}
