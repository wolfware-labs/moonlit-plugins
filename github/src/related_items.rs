//! `github related-items` — merged PRs (and their linked issues) for a commit set.

use std::collections::HashSet;

use chrono::{DateTime, TimeDelta, Utc};
use moonlit_pdk::prelude::*;
use serde::Serialize;
use serde_json::Value;

use crate::api;
use crate::config::GithubPluginConfig;
use crate::context::{resolve_context, GithubContext};

/// Most issues one run looks up, each with its own request. The numbers come from
/// pull request bodies, which anyone who opens a pull request can write.
const MAX_ISSUE_LOOKUPS: usize = 500;

/// Most issues taken from one pull request, so that a long list in one body does not
/// use up the lookups of the others.
const MAX_ISSUES_PER_PULL_REQUEST: usize = 50;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CommitRef {
    /// Commit SHA to find related pull requests and issues for.
    sha: String,
    /// Author date in RFC 3339, as `git.commits` publishes it. When every commit has
    /// a valid RFC 3339 date, the lookup stops after the first page whose last pull
    /// request was updated more than a day before the oldest of these dates.
    date: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct RelatedItemsInput {
    /// Commits to inspect for merged PRs and their linked issues.
    commits: Vec<CommitRef>,
    /// Include merged pull requests in the result. Defaults to true.
    include_pull_requests: bool,
    /// Include issues linked to those pull requests. Defaults to true.
    include_issues: bool,
}

impl Default for RelatedItemsInput {
    fn default() -> Self {
        Self {
            commits: Vec::new(),
            include_pull_requests: true,
            include_issues: true,
        }
    }
}

#[derive(Serialize, Clone, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct PrOut {
    number: i64,
    title: String,
    body: Option<String>,
    state: String,
    created_at: String,
    updated_at: String,
    merged_at: Option<String>,
    merge_commit_sha: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct IssueOut {
    number: i64,
    title: String,
    body: Option<String>,
    state: String,
    created_at: String,
    updated_at: String,
    closed_at: Option<String>,
    pull_request_number: i64,
}

/// Output published by `related-items`. Every list is present, also when it is empty,
/// so that a later step can read it. `prs` and `pullRequests` carry the same PR list
/// (a compatibility alias).
#[derive(Serialize, Default, schemars::JsonSchema)]
pub struct RelatedItemsOutput {
    prs: Vec<PrOut>,
    #[serde(rename = "pullRequests")]
    pull_requests: Vec<PrOut>,
    issues: Vec<IssueOut>,
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}
fn opt(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(String::from)
}

fn map_pr(v: &Value) -> PrOut {
    PrOut {
        number: v["number"].as_i64().unwrap_or(0),
        title: s(v, "title"),
        body: opt(v, "body"),
        state: s(v, "state"),
        created_at: s(v, "created_at"),
        updated_at: s(v, "updated_at"),
        merged_at: opt(v, "merged_at"),
        merge_commit_sha: opt(v, "merge_commit_sha"),
    }
}

/// Issue numbers referenced by a PR body via `close/fix/resolve #N`. Case-insensitive.
///
/// Deliberate, verified divergence from 1.x: the C#/.NET plugin derives issues from
/// `Issue.GetAllForRepository` filtered by `issue.PullRequest.Number ∈ merged-PR set`.
/// That endpoint returns PRs-as-issues and does not populate `PullRequest.Number`, so
/// 1.x's issue linkage yields nothing in practice. Parsing the PR body for closing
/// keywords is the mechanism that actually produces linked issues, so we keep it.
fn referenced_issues(body: &str) -> Vec<i64> {
    let re =
        regex::Regex::new(r"(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s+#(\d+)").unwrap();
    re.captures_iter(body)
        .filter_map(|c| c[1].parse::<i64>().ok())
        .collect()
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|t| t.to_utc())
}

/// An estimate of the earliest last update a matching pull request can have: the
/// oldest author date, less a day. A commit is normally written before its pull
/// request merges, and the merge updates the pull request. The day covers a clock that
/// is up to a day fast, no more. An old date only lengthens the listing, up to the
/// page cap. `None` when a commit has no readable date.
fn oldest_update(commits: &[CommitRef]) -> Option<DateTime<Utc>> {
    let dates: Option<Vec<DateTime<Utc>>> = commits
        .iter()
        .map(|c| parse_time(c.date.as_deref()?))
        .collect();
    dates?.into_iter().min().map(|t| t - TimeDelta::days(1))
}

/// The issues to look up for one pull request.
struct LinkedIssues {
    pull_request: i64,
    numbers: Vec<i64>,
    /// How many more it links, over `MAX_ISSUES_PER_PULL_REQUEST`.
    left_out: usize,
}

/// The issues each pull request links, without those an earlier one already has.
fn linked_issues(prs: &[PrOut]) -> Vec<LinkedIssues> {
    let mut seen: HashSet<i64> = HashSet::new();
    prs.iter()
        .map(|pr| {
            let mut named: HashSet<i64> = HashSet::new();
            let mut numbers: Vec<i64> = referenced_issues(pr.body.as_deref().unwrap_or_default())
                .into_iter()
                .filter(|n| !seen.contains(n) && named.insert(*n))
                .collect();
            let left_out = numbers.len().saturating_sub(MAX_ISSUES_PER_PULL_REQUEST);
            numbers.truncate(MAX_ISSUES_PER_PULL_REQUEST);
            seen.extend(&numbers);
            LinkedIssues {
                pull_request: pr.number,
                numbers,
                left_out,
            }
        })
        .collect()
}

/// The warning for issues skipped while processing this pull request, if any.
fn skipped_warning(pull_request: i64, absent: &[i64], left_out: usize) -> Option<String> {
    let mut reasons = Vec::new();
    if !absent.is_empty() {
        let numbers: Vec<String> = absent.iter().map(|n| format!("#{n}")).collect();
        reasons.push(format!("GitHub did not return {}", numbers.join(", ")));
    }
    if left_out > 0 {
        reasons.push(format!(
            "the limit of {MAX_ISSUES_PER_PULL_REQUEST} per pull request left out {left_out}"
        ));
    }
    if reasons.is_empty() {
        return None;
    }
    Some(format!(
        "Some issues linked by pull request #{pull_request} were skipped: {}.",
        reasons.join("; ")
    ))
}

/// Looks up the issues that `prs` link. Returns them newest first, with a warning for
/// each pull request for which the lookup skipped an issue.
fn look_up_issues(
    ctx: &Context,
    token: &str,
    context: &GithubContext,
    prs: &[PrOut],
) -> Result<(Vec<IssueOut>, Vec<String>), String> {
    let linked = linked_issues(prs);
    let total: usize = linked.iter().map(|l| l.numbers.len()).sum();
    if total > MAX_ISSUE_LOOKUPS {
        return Err(format!(
            "The pull requests link {total} issues, and related-items looks up at most {MAX_ISSUE_LOOKUPS}. \
             Pass fewer commits, or set includeIssues to false."
        ));
    }

    let mut issues = Vec::new();
    let mut warnings = Vec::new();
    for LinkedIssues {
        pull_request,
        numbers,
        left_out,
    } in linked
    {
        let mut absent = Vec::new();
        for num in numbers {
            let path = format!("/repos/{}/{}/issues/{num}", context.owner, context.repo);
            // A single issue GET returns a JSON *object*, so it uses `get_json`
            // (not `get_paginated`, which expects an array).
            let Some(v) = api::get_json(ctx, token, &path)? else {
                absent.push(num);
                continue;
            };
            issues.push(IssueOut {
                number: v["number"].as_i64().unwrap_or(num),
                title: s(&v, "title"),
                body: opt(&v, "body"),
                state: s(&v, "state"),
                created_at: s(&v, "created_at"),
                updated_at: s(&v, "updated_at"),
                closed_at: opt(&v, "closed_at"),
                pull_request_number: pull_request,
            });
        }
        warnings.extend(skipped_warning(pull_request, &absent, left_out));
    }
    issues.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok((issues, warnings))
}

#[derive(Default)]
pub struct RelatedItems;

impl Middleware for RelatedItems {
    const NAME: &'static str = "related-items";
    const DESCRIPTION: &'static str = "merged PRs and linked issues for a commit set";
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
        let token = ctx.plugin_config::<GithubPluginConfig>().token.clone();
        let oldest = oldest_update(&cfg.commits);
        let shas: HashSet<String> = cfg.commits.into_iter().map(|c| c.sha).collect();

        let mut prs: Vec<PrOut> = Vec::new();
        if cfg.include_pull_requests {
            // Newest update first, so the first page that ends before `oldest` is
            // the last useful one.
            let predates = |page: &[Value]| {
                let last = page
                    .last()
                    .and_then(|pr| parse_time(pr["updated_at"].as_str()?));
                matches!((last, oldest), (Some(last), Some(oldest)) if last < oldest)
            };
            let raw = match api::get_paginated(
                ctx,
                &token,
                &format!(
                    "/repos/{}/{}/pulls?state=closed&sort=updated&direction=desc",
                    context.owner, context.repo
                ),
                predates,
            ) {
                Ok(v) => v,
                Err(e) => return MiddlewareResult::failure(e),
            };
            let mut seen_prs: HashSet<i64> = HashSet::new();
            prs = raw
                .iter()
                .map(map_pr)
                // `merge_commit_sha` alone proves no merge: before one, it holds the SHA of
                // a test merge.
                .filter(|p| {
                    p.merged_at.is_some()
                        && p.merge_commit_sha
                            .as_deref()
                            .is_some_and(|s| shas.contains(s))
                })
                .filter(|p| seen_prs.insert(p.number))
                .collect();
            prs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        }

        let (issues, warnings) = if cfg.include_issues {
            match look_up_issues(ctx, &token, &context, &prs) {
                Ok(found) => found,
                Err(e) => return MiddlewareResult::failure(e),
            }
        } else {
            Default::default()
        };

        let result = MiddlewareResult::ok(RelatedItemsOutput {
            prs: prs.clone(),
            pull_requests: prs,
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
    use crate::context::GithubShared;
    use moonlit_pdk::process::{OutputChunk, StdioStream};
    use moonlit_pdk::testing::{run, MockHost};

    fn origin() -> OutputChunk {
        OutputChunk {
            stream: StdioStream::Stdout,
            text: "https://github.com/o/r.git".into(),
        }
    }

    fn ctx_with<'a>(
        host: &'a MockHost,
        shared: &'a GithubShared,
        cfgv: &'a GithubPluginConfig,
    ) -> Context<'a> {
        Context::new(host, "/repo".into(), "s".into())
            .with_state(shared)
            .with_plugin_config(cfgv)
    }

    /// The output of a run that finds nothing: every list, empty.
    fn empty_lists() -> std::collections::HashMap<String, String> {
        ["prs", "pullRequests", "issues"]
            .map(|list| (list.to_string(), "[]".to_string()))
            .into()
    }

    #[test]
    fn empty_commits_succeeds_without_http() {
        let host = MockHost::new();
        let shared = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = ctx_with(&host, &shared, &pc);
        let w = run(&RelatedItems, &ctx, RelatedItemsInput::default()).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        let output: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        assert_eq!(output, empty_lists());
        assert!(host.recorded_requests().is_empty());
    }

    #[test]
    fn without_pull_requests_nothing_is_requested() {
        let host = MockHost::new().with_process_result(0, vec![origin()]);
        let shared = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = ctx_with(&host, &shared, &pc);
        let cfg = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_pull_requests: false,
            include_issues: true,
        };
        let w = run(&RelatedItems, &ctx, cfg).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        let output: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        assert_eq!(output, empty_lists());
        assert!(host.recorded_requests().is_empty());
    }

    #[test]
    fn keeps_prs_matching_merge_commit_sha_and_emits_alias() {
        let pulls = br#"[
            {"number":7,"title":"a","body":"Fixes #42","state":"closed","created_at":"2026-02-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"aaa"},
            {"number":8,"title":"b","body":"","state":"closed","created_at":"2026-03-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"zzz"}
        ]"#;
        let host = MockHost::new()
            .with_process_result(0, vec![origin()]) // resolve_context git remote
            .with_http_response(200, pulls) // pulls (single page)
            .with_http_response(200, b"{}"); // issue 42, which the step must not request
        let shared = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = ctx_with(&host, &shared, &pc);
        let cfg = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_pull_requests: true,
            include_issues: false,
        };
        let w = run(&RelatedItems, &ctx, cfg).into_wit();
        assert!(w.successful);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let prs: serde_json::Value = serde_json::from_str(&m["prs"]).unwrap();
        assert_eq!(prs.as_array().unwrap().len(), 1);
        assert_eq!(prs[0]["number"], 7);
        assert_eq!(prs[0]["mergeCommitSha"], "aaa");
        // alias identical
        assert_eq!(m["prs"], m["pullRequests"]);
        // includeIssues is false
        assert_eq!(m["issues"], "[]");
        assert_eq!(host.recorded_requests().len(), 1);
    }

    #[test]
    fn links_issue_referenced_by_pr_body() {
        let pulls = br#"[
            {"number":7,"title":"a","body":"Fixes #42","state":"closed","created_at":"2026-02-01T00:00:00Z","updated_at":"x","merged_at":"y","merge_commit_sha":"aaa"}
        ]"#;
        let issue = br#"{"number":42,"title":"bug","body":"b","state":"closed","created_at":"2026-01-01T00:00:00Z","updated_at":"x","closed_at":"z"}"#;
        let host = MockHost::new()
            .with_process_result(0, vec![origin()]) // resolve_context
            .with_http_response(200, pulls) // pulls
            .with_http_response(200, issue); // GET /issues/42
        let shared = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = ctx_with(&host, &shared, &pc);
        let cfg = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_pull_requests: true,
            include_issues: true,
        };
        let w = run(&RelatedItems, &ctx, cfg).into_wit();
        assert!(w.successful);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let issues: serde_json::Value = serde_json::from_str(&m["issues"]).unwrap();
        assert_eq!(issues.as_array().unwrap().len(), 1);
        assert_eq!(issues[0]["number"], 42);
        assert_eq!(issues[0]["pullRequestNumber"], 7);
    }

    fn pull(number: i64, sha: &str, updated_at: &str) -> Value {
        serde_json::json!({
            "number": number, "title": "t", "body": "", "state": "closed",
            "created_at": "2025-01-01T00:00:00Z", "updated_at": updated_at,
            "merged_at": updated_at, "merge_commit_sha": sha,
        })
    }

    /// Runs the step on commits given as `(sha, date)`; each page but the last links to a next one.
    /// Returns the PR numbers and the request paths.
    fn listed(commits: &[(&str, Option<&str>)], pages: &[Vec<Value>]) -> (Vec<i64>, Vec<String>) {
        let mut host = MockHost::new().with_process_result(0, vec![origin()]);
        for (i, page) in pages.iter().enumerate() {
            let headers = if i + 1 < pages.len() {
                let next = format!("<https://api.github.com/next?page={}>; rel=\"next\"", i + 2);
                vec![("link".to_string(), next)]
            } else {
                Vec::new()
            };
            host =
                host.with_http_response_headers(200, headers, &serde_json::to_vec(page).unwrap());
        }
        let shared = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = ctx_with(&host, &shared, &pc);
        let cfg = RelatedItemsInput {
            commits: commits
                .iter()
                .map(|(sha, date)| {
                    serde_json::from_value(serde_json::json!({ "sha": sha, "date": date })).unwrap()
                })
                .collect(),
            include_pull_requests: true,
            include_issues: false,
        };
        let w = run(&RelatedItems, &ctx, cfg).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let prs: Vec<Value> = serde_json::from_str(&m["prs"]).unwrap();
        let numbers = prs
            .iter()
            .map(|pr| pr["number"].as_i64().unwrap())
            .collect();
        let paths = host
            .recorded_requests()
            .into_iter()
            .map(|r| r.path_with_query)
            .collect();
        (numbers, paths)
    }

    #[test]
    fn a_pull_request_that_closes_no_issue_gives_an_empty_issue_list() {
        let page = serde_json::to_vec(&[pull(7, "aaa", "2026-02-01T00:00:00Z")]).unwrap();
        let host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(200, &page);
        let shared = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = ctx_with(&host, &shared, &pc);
        let cfg = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_pull_requests: true,
            include_issues: true,
        };
        let w = run(&RelatedItems, &ctx, cfg).into_wit();
        assert!(w.successful, "{:?}", w.error_message);
        let m: std::collections::HashMap<_, _> = w.output.into_iter().collect();
        let prs: Value = serde_json::from_str(&m["prs"]).unwrap();
        assert_eq!(prs[0]["number"], 7);
        assert_eq!(m.get("issues").map(String::as_str), Some("[]"));
    }

    #[test]
    fn lists_closed_pull_requests_by_newest_update() {
        let (_, paths) = listed(&[("aaa", None)], &[vec![]]);
        assert_eq!(
            paths,
            ["/repos/o/r/pulls?state=closed&sort=updated&direction=desc&per_page=100"]
        );
    }

    #[test]
    fn stops_after_the_page_that_predates_the_oldest_commit() {
        // The oldest author date is 2026-01-31T23:00:00Z, so the bound is 2026-01-30T23:00:00Z.
        let commits = [
            ("aaa", Some("2026-02-10T00:00:00Z")),
            ("bbb", Some("2026-02-01T01:00:00+02:00")),
        ];
        let (numbers, paths) = listed(
            &commits,
            &[
                vec![pull(1, "aaa", "2026-01-30T23:00:00Z")], // on the bound: go on
                vec![
                    pull(2, "bbb", "2026-01-30T23:00:00Z"),
                    pull(3, "zzz", "2026-01-30T22:59:59Z"), // before it: last page
                ],
                vec![pull(4, "aaa", "2026-01-01T00:00:00Z")],
            ],
        );
        assert_eq!(paths.len(), 2);
        assert_eq!(numbers, [1, 2]);
    }

    #[test]
    fn a_commit_without_a_readable_date_lists_every_page() {
        for date in [None, Some(""), Some("yesterday")] {
            let commits = [("aaa", Some("2026-02-01T00:00:00Z")), ("bbb", date)];
            let old = "2020-01-01T00:00:00Z";
            let (numbers, paths) = listed(
                &commits,
                &[vec![pull(1, "zzz", old)], vec![pull(2, "bbb", old)]],
            );
            assert_eq!(paths.len(), 2, "{date:?}");
            assert_eq!(numbers, [2], "{date:?}");
        }
    }

    #[test]
    fn a_page_without_a_last_update_does_not_stop_the_listing() {
        let mut undated = pull(1, "zzz", "");
        undated["updated_at"] = Value::Null;
        for first_page in [vec![], vec![undated]] {
            let (numbers, paths) = listed(
                &[("aaa", Some("2026-02-01T00:00:00Z"))],
                &[first_page, vec![pull(2, "aaa", "2026-02-01T00:00:00Z")]],
            );
            assert_eq!(paths.len(), 2);
            assert_eq!(numbers, [2]);
        }
    }

    #[test]
    fn pull_request_repeated_on_the_next_page_is_kept_once() {
        let page = || vec![pull(1, "aaa", "2026-02-01T00:00:00Z")];
        let (numbers, _) = listed(&[("aaa", None)], &[page(), page()]);
        assert_eq!(numbers, [1]);
    }

    #[test]
    fn a_pull_request_closed_without_a_merge_is_left_out() {
        let mut unmerged = pull(1, "aaa", "2026-02-01T00:00:00Z");
        unmerged["merged_at"] = Value::Null;
        let merged = pull(2, "aaa", "2026-02-01T00:00:00Z");
        let (numbers, _) = listed(&[("aaa", None)], &[vec![unmerged, merged]]);
        assert_eq!(numbers, [2]);
    }

    struct Linked {
        error: Option<String>,
        warnings: Vec<String>,
        /// Each issue's number, and the number of the pull request it is credited to.
        issues: Vec<(i64, i64)>,
        requests: usize,
    }

    /// Runs the step, issues included, on one matching pull request per body. They are
    /// numbered from 1 and each is created a day after the one before, so the last body
    /// comes first in the output. The issue lookups get `statuses`, in order.
    fn linked(bodies: &[String], statuses: &[u16]) -> Linked {
        let prs: Vec<Value> = bodies
            .iter()
            .zip(1..)
            .map(|(body, number)| {
                let mut pr = pull(number, "aaa", "2026-02-01T00:00:00Z");
                pr["body"] = body.as_str().into();
                pr["created_at"] = format!("2026-01-{number:02}T00:00:00Z").into();
                pr
            })
            .collect();
        let mut host = MockHost::new()
            .with_process_result(0, vec![origin()])
            .with_http_response(200, &serde_json::to_vec(&prs).unwrap());
        for status in statuses {
            host = host.with_http_response(*status, b"{}");
        }
        let shared = GithubShared::default();
        let pc = GithubPluginConfig { token: "t".into() };
        let ctx = ctx_with(&host, &shared, &pc);
        let cfg = RelatedItemsInput {
            commits: vec![CommitRef {
                sha: "aaa".into(),
                date: None,
            }],
            include_pull_requests: true,
            include_issues: true,
        };
        let w = run(&RelatedItems, &ctx, cfg).into_wit();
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
                    let number = |key: &str| issue[key].as_i64().unwrap();
                    (number("number"), number("pullRequestNumber"))
                })
                .collect(),
            requests: host.recorded_requests().len(),
        }
    }

    fn fixes(numbers: std::ops::RangeInclusive<usize>) -> String {
        numbers.map(|n| format!("Fixes #{n}\n")).collect()
    }

    /// Ten pull requests that link 50 issues each: 1 to 50, 51 to 100, and so on.
    fn five_hundred_issues() -> Vec<String> {
        (0..10).map(|i| fixes(i * 50 + 1..=i * 50 + 50)).collect()
    }

    #[test]
    fn an_issue_two_pull_requests_link_is_credited_to_the_first_in_the_output() {
        let bodies = ["Fixes #5, fixes #6", "Fixes #5, fixes #7"].map(String::from);
        let found = linked(&bodies, &[200; 3]);
        assert_eq!(found.error, None);
        assert_eq!(found.issues, [(5, 2), (7, 2), (6, 1)]);
        assert_eq!(found.requests, 1 + 3);
    }

    #[test]
    fn too_many_linked_issues_fail_before_the_first_lookup() {
        let mut bodies = five_hundred_issues();
        bodies.push("Fixes #501".into());
        let found = linked(&bodies, &[200; 501]);
        assert_eq!(
            found.error.as_deref(),
            Some("The pull requests link 501 issues, and related-items looks up at most 500. Pass fewer commits, or set includeIssues to false.")
        );
        assert_eq!(found.requests, 1);
    }

    #[test]
    fn repeated_issues_do_not_count_toward_the_limits() {
        let mut bodies = five_hundred_issues();
        // #51 repeats an issue of the second pull request; the last #1 repeats its own.
        bodies[0] = format!("Fixes #51\n{}Fixes #1\n", bodies[0]);
        let found = linked(&bodies, &[200; 500]);
        assert_eq!(found.error, None);
        assert_eq!(found.requests, 1 + 500);
        assert!(found.warnings.is_empty(), "{:?}", found.warnings);
    }

    #[test]
    fn an_issue_github_does_not_return_is_skipped_with_a_warning() {
        for status in [301, 404, 410] {
            let found = linked(&[fixes(1..=2)], &[status, 200]);
            assert_eq!(found.error, None, "{status}");
            assert_eq!(found.issues, [(2, 1)], "{status}");
            assert_eq!(
                found.warnings,
                ["Some issues linked by pull request #1 were skipped: GitHub did not return #1."],
                "{status}"
            );
        }
    }

    #[test]
    fn any_other_failed_issue_lookup_fails_the_step() {
        for status in [401, 403, 429, 500] {
            let found = linked(&[fixes(1..=2)], &[status, 200]);
            assert!(found.error.is_some(), "{status}");
            assert_eq!(found.requests, 2, "{status}");
        }
    }

    #[test]
    fn an_issue_over_the_limit_of_one_pull_request_is_left_for_another() {
        // The second pull request comes first in the output.
        let bodies = [
            "Fixes #51".to_string(),
            format!("{}Fixes #51\n", fixes(1..=51)),
        ];
        let found = linked(&bodies, &[200; 51]);
        assert_eq!(found.error, None);
        assert_eq!(found.issues.last(), Some(&(51, 1)));
        assert_eq!(found.requests, 1 + 51);
        assert_eq!(
            found.warnings,
            ["Some issues linked by pull request #2 were skipped: the limit of 50 per pull request left out 1."]
        );
    }

    #[test]
    fn one_warning_covers_every_skipped_issue_of_a_pull_request() {
        let mut statuses = [200; 50];
        statuses[0] = 404;
        let found = linked(&[fixes(1..=501)], &statuses);
        assert_eq!(found.error, None);
        assert_eq!(found.issues.len(), 49);
        assert_eq!(found.requests, 1 + 50);
        assert_eq!(
            found.warnings,
            ["Some issues linked by pull request #1 were skipped: GitHub did not return #1; the limit of 50 per pull request left out 451."]
        );
    }
}
