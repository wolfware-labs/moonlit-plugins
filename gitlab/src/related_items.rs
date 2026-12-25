//! `gitlab related-items` — merged MRs (and their closed issues) for a commit set.

use std::collections::HashSet;

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use moonlit_pdk::prelude::*;
use serde::Serialize;
use serde_json::Value;

use crate::api;
use crate::config::GitlabPluginConfig;
use crate::context::resolve_context;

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

/// Output published by `related-items`. Each collection is omitted when empty.
/// `mrs` and `prs` carry the same merge-request list (a compatibility alias).
#[derive(Serialize, Default, schemars::JsonSchema)]
pub struct RelatedItemsOutput {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mrs: Vec<MrOut>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    prs: Vec<MrOut>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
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

        let mut issues: Vec<IssueOut> = Vec::new();
        if cfg.include_issues {
            // GitLab's native linked-issues endpoint: GET .../merge_requests/:iid/closes_issues.
            let mut seen: HashSet<i64> = HashSet::new();
            for mr in &mrs {
                let closed = match api::get_paginated(
                    ctx,
                    &api_base,
                    &token,
                    &format!(
                        "/projects/{}/merge_requests/{}/closes_issues",
                        context.project_id, mr.iid
                    ),
                ) {
                    Ok(v) => v,
                    Err(e) => return MiddlewareResult::failure(e),
                };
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
        }

        MiddlewareResult::ok(RelatedItemsOutput {
            mrs: mrs.clone(),
            prs: mrs,
            issues,
        })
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

    #[test]
    fn empty_commits_succeeds_without_http() {
        let host = MockHost::new();
        let sh = GitlabShared::default();
        let cfg = pc();
        let ctx = ctx_with(&host, &sh, &cfg);
        let r = run(&RelatedItems, &ctx, RelatedItemsInput::default());
        assert!(r.is_success());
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
            "/api/v4/projects/o%2Fr/merge_requests/7/closes_issues?per_page=100"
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
                    "<https://gitlab.com/api/v4/next?page={}>; rel=\"next\"",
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
        let mrs: Vec<Value> = m
            .get("mrs")
            .map(|mrs| serde_json::from_str(mrs).unwrap())
            .unwrap_or_default();
        let iids = mrs.iter().map(|mr| mr["iid"].as_i64().unwrap()).collect();
        let paths = host
            .recorded_requests()
            .into_iter()
            .map(|r| r.path_with_query)
            .collect();
        (iids, paths)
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
}
