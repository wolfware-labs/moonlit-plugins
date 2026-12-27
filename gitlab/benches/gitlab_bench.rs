//! The gitlab middlewares' own work: configuration JSON in, scripted host replies, outputs out.
//! Starting a process and waiting for the network are left out: they cost far more and vary.

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};
use gitlab::bench::{
    CreateRelease, GitlabPluginConfig, GitlabShared, RelatedItems, WriteVariables,
};
use moonlit_pdk::prelude::*;
use moonlit_pdk::process::{OutputChunk, StdioStream};
use moonlit_pdk::testing::{run, MockHost};
use serde_json::{json, Map, Value};

/// Runs `write-variables` once on a key it refuses and returns the host, which holds what the
/// step logged. The step fails before it opens the file, so no disk is timed.
fn refused_key_step(config: &str) -> MockHost {
    let host = MockHost::new();
    let ctx = Context::new(&host, "/w".into(), "variables".into());
    let input = from_json_value(config).expect("valid input");
    let result = run(&WriteVariables, &ctx, input).into_wit();
    let message = result.error_message.expect("the step must fail");
    assert!(message.starts_with("Invalid variable name "), "{message}");
    host
}

/// One key with a line break, set in both maps, so the warning about the collision runs too.
fn refused_key(c: &mut Criterion) {
    let variables = json!({ "bad\nkey": "1.2.3" });
    let config = json!({ "output": variables, "environment": variables }).to_string();

    assert_eq!(refused_key_step(&config).logs().len(), 1);

    c.bench_function("write_variables/refused_key", |b| {
        b.iter(|| refused_key_step(black_box(&config)))
    });
}

/// Refuse a path before rendering, then render 20 variables and fail to open the file.
fn file_errors(c: &mut Criterion) {
    let dir = tempfile::tempdir().expect("temporary working directory");
    let working_dir = dir.path().to_str().expect("UTF-8 path");
    let step = |config: &str| {
        let host = MockHost::new();
        let ctx = Context::new(&host, working_dir.into(), "variables".into());
        let input = from_json_value(config).expect("valid input");
        run(&WriteVariables, &ctx, input).into_wit()
    };

    let refused = json!({ "output": { "A": "1" }, "file": "../bad\r\nfile" }).to_string();
    let result = step(&refused);
    assert!(!result.successful);
    assert_eq!(
        result.error_message.as_deref(),
        Some("Invalid file path '../bad\\r\\nfile' (must be a relative path within the working directory).")
    );
    c.bench_function("write_variables/refused_file", |b| {
        b.iter(|| step(black_box(&refused)))
    });

    let mut output: Map<String, Value> = (0..19)
        .map(|i| (format!("VAR_{i}"), json!(format!("1.2.{i}"))))
        .collect();
    output.insert("NOTES".into(), json!("- Fix a bug\r\n".repeat(200)));
    let missing = json!({ "output": output, "file": "missing\r\ndir/out.env" }).to_string();
    let result = step(&missing);
    assert!(!result.successful);
    let message = result.error_message.expect("the step must fail");
    assert!(
        message.starts_with("Failed to write 'missing\\r\\ndir/out.env': "),
        "{message}"
    );
    c.bench_function("write_variables/failed_write", |b| {
        b.iter(|| step(black_box(&missing)))
    });
}

const PAGES: usize = 3;
const MERGE_REQUESTS_PER_PAGE: usize = 100;

/// When the merge request of this age (0 is the newest) was last updated, one an hour.
fn updated_at(age: usize) -> String {
    format!("2026-01-{:02}T{:02}:00:00Z", 28 - age / 24, 23 - age % 24)
}

/// Page `page` (from 0) of the merge request listing, newest first, one update an hour.
fn merge_request_page(page: usize) -> Vec<u8> {
    let merge_requests: Vec<Value> = (0..MERGE_REQUESTS_PER_PAGE)
        .map(|i| {
            let age = page * MERGE_REQUESTS_PER_PAGE + i;
            let updated = updated_at(age);
            json!({
                "iid": 1000 - age,
                "title": format!("fix: change {age}"),
                "description": "Some words. ".repeat(80),
                "state": "merged",
                "created_at": updated,
                "updated_at": updated,
                "merged_at": updated,
                "merge_commit_sha": format!("{age:040x}"),
                "squash_commit_sha": null,
            })
        })
        .collect();
    serde_json::to_vec(&merge_requests).expect("a JSON array")
}

/// Runs `related-items` once and returns the host, which holds the requests the step sent.
/// `lookups` is the number of merge requests that match, each closing an issue of its own.
fn related_items_step(config: &str, pages: &[Vec<u8>], lookups: usize) -> MockHost {
    let mut host = MockHost::new().with_process_result(
        0,
        vec![OutputChunk {
            stream: StdioStream::Stdout,
            text: "https://gitlab.com/o/r.git".into(),
        }],
    );
    for (i, page) in pages.iter().enumerate() {
        let link = (i + 1 < pages.len()).then(|| {
            let next = format!(
                "<https://gitlab.com/api/v4/projects/o%2Fr/merge_requests?page={}>; rel=\"next\"",
                i + 2
            );
            ("link".to_string(), next)
        });
        host = host.with_http_response_headers(200, link.into_iter().collect(), page);
    }
    for iid in 0..lookups {
        let closed = format!(r#"[{{"iid":{iid},"title":"t","state":"closed"}}]"#);
        host = host.with_http_response(200, closed.as_bytes());
    }
    let shared = GitlabShared::default();
    let plugin = GitlabPluginConfig {
        token: "t".into(),
        ..Default::default()
    };
    let ctx = Context::new(&host, "/w".into(), "related".into())
        .with_state(&shared)
        .with_plugin_config(&plugin);
    let input = from_json_value(config).expect("valid input");
    let result = run(&RelatedItems, &ctx, input).into_wit();
    assert!(result.successful, "{:?}", result.error_message);
    host
}

/// 10 commits looked up in 300 merge requests on 3 full pages of the GitLab API.
/// With no commits, the step publishes three empty lists without a lookup.
fn related_items(c: &mut Criterion) {
    let pages: Vec<Vec<u8>> = (0..PAGES).map(merge_request_page).collect();
    let commits: Vec<Value> = (0..10)
        .map(|i| json!({ "sha": format!("{:040x}", i * 30) }))
        .collect();
    let config = json!({ "commits": commits }).to_string();

    // One request a page, and one for the closed issues of each merge request that matched.
    let sent = related_items_step(&config, &pages, commits.len()).recorded_requests();
    assert_eq!(sent.len(), PAGES + commits.len());

    c.bench_function("related_items/three_pages", |b| {
        b.iter(|| related_items_step(black_box(&config), black_box(&pages), commits.len()))
    });

    let empty = json!({ "commits": [] }).to_string();
    let step = |config: &str| {
        let host = MockHost::new();
        let shared = GitlabShared::default();
        let plugin = GitlabPluginConfig {
            token: "t".into(),
            ..Default::default()
        };
        let ctx = Context::new(&host, "/w".into(), "related".into())
            .with_state(&shared)
            .with_plugin_config(&plugin);
        let input = from_json_value(config).expect("valid input");
        run(&RelatedItems, &ctx, input).into_wit()
    };

    let mut result = step(&empty);
    assert!(result.successful, "{:?}", result.error_message);
    result.output.sort_unstable();
    assert_eq!(
        result.output,
        ["issues", "mrs", "prs"].map(|key| (key.to_string(), "[]".to_string()))
    );
    c.bench_function("related_items/empty_commits", |b| {
        b.iter(|| step(black_box(&empty)))
    });
}

/// The 10 newest commits with their dates. GitLab filters the listing, so one page comes back.
fn dated_related_items(c: &mut Criterion) {
    let pages = [merge_request_page(0)];
    let commits: Vec<Value> = (0..10)
        .map(|age| json!({ "sha": format!("{age:040x}"), "date": updated_at(age) }))
        .collect();
    let config = json!({ "commits": commits }).to_string();

    let sent = related_items_step(&config, &pages, commits.len()).recorded_requests();
    assert_eq!(sent.len(), 1 + commits.len());
    // A day before the oldest of the ten, 2026-01-28T14:00:00Z.
    assert_eq!(
        sent[0].path_with_query,
        "/api/v4/projects/o%2Fr/merge_requests?state=merged&updated_after=2026-01-27T14:00:00Z&per_page=100"
    );
    for (age, request) in sent[1..].iter().enumerate() {
        let iid = 1000 - age;
        assert_eq!(
            request.path_with_query,
            format!("/api/v4/projects/o%2Fr/merge_requests/{iid}/closes_issues?per_page=50")
        );
    }

    c.bench_function("related_items/dated_commits", |b| {
        b.iter(|| related_items_step(black_box(&config), black_box(&pages), commits.len()))
    });
}

/// Runs the release step with a reply for the release and one per comment or label.
fn create_release_step(
    config: &str,
    replies: usize,
) -> (
    MiddlewareResult<<CreateRelease as Middleware>::Output>,
    MockHost,
) {
    let mut host = MockHost::new()
        .with_process_result(
            0,
            vec![OutputChunk {
                stream: StdioStream::Stdout,
                text: "https://gitlab.com/o/r.git".into(),
            }],
        )
        .with_http_response(
            201,
            br#"{"name":"1.0.0","_links":{"self":"https://gitlab.com/o/r/-/releases/v1.0.0"}}"#,
        );
    for _ in 0..replies {
        host = host.with_http_response(201, b"{}");
    }
    let shared = GitlabShared::default();
    let plugin = GitlabPluginConfig {
        token: "t".into(),
        ..Default::default()
    };
    let ctx = Context::new(&host, "/w".into(), "release".into())
        .with_state(&shared)
        .with_plugin_config(&plugin);
    let input = from_json_value(config).expect("valid input");
    let result = run(&CreateRelease, &ctx, input);
    (result, host)
}

fn create_release(c: &mut Criterion) {
    let items = |first: usize, count: usize| -> Vec<Value> {
        (first..first + count)
            .map(|iid| json!({ "iid": iid }))
            .collect()
    };
    let config = json!({
        "name": "1.0.0",
        "tag": "v1.0.0",
        "body": "notes",
        "label": "released",
        "mergeRequests": items(1, 50),
        "issues": items(1001, 50),
    })
    .to_string();

    let (result, host) = create_release_step(&config, 200);
    assert!(result.is_success(), "{:?}", result.error_message());
    assert!(result.warnings().is_empty());
    assert!(host.logs().is_empty());
    let requests = host.recorded_requests();
    assert_eq!(requests.len(), 201);
    assert_eq!(
        requests[200].path_with_query,
        "/api/v4/projects/o%2Fr/issues/1050?add_labels=released"
    );

    c.bench_function("create_release/hundred_items", |b| {
        b.iter(|| create_release_step(black_box(&config), 200))
    });

    let config = json!({
        "name": "1.0.0",
        "tag": "v1.0.0",
        "body": "notes",
        "mergeRequests": items(1, 60),
        "issues": items(1001, 60),
    })
    .to_string();

    let (result, host) = create_release_step(&config, 100);
    assert!(result.is_success(), "{:?}", result.error_message());
    assert_eq!(host.recorded_requests().len(), 101);
    assert!(host.logs().is_empty());
    assert_eq!(
        result.warnings(),
        ["Skipped 20 of 120 related merge requests and issues: \
          create-release comments on and labels at most 100."]
    );

    c.bench_function("create_release/over_limit", |b| {
        b.iter(|| create_release_step(black_box(&config), 100))
    });
}

criterion_group!(
    benches,
    refused_key,
    file_errors,
    related_items,
    dated_related_items,
    create_release
);
criterion_main!(benches);
