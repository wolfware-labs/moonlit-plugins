//! The github middlewares' own work: configuration JSON in, scripted host replies, outputs out.
//! Starting a process and waiting for the network are left out: they cost far more and vary.

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};
use github::bench::{
    CreateRelease, GithubPluginConfig, GithubShared, RelatedItems, WriteVariables,
};
use moonlit_pdk::prelude::*;
use moonlit_pdk::process::{OutputChunk, StdioStream};
use moonlit_pdk::testing::{run, MockHost};
use serde_json::{json, Map, Value};

/// Runs `write-variables` once and returns the host, which holds what the step wrote.
fn write_variables_step(config: &str) -> MockHost {
    let host = MockHost::new()
        .with_env("GITHUB_OUTPUT", "/tmp/output")
        .with_env("GITHUB_ENV", "/tmp/env")
        .with_process_result(0, vec![]) // append to $GITHUB_OUTPUT
        .with_process_result(0, vec![]); // append to $GITHUB_ENV
    let ctx = Context::new(&host, "/w".into(), "variables".into());
    let input = from_json_value(config).expect("valid input");
    let result = run(&WriteVariables, &ctx, input).into_wit();
    assert!(result.successful, "{:?}", result.error_message);
    host
}

/// Check that the step rejects an invalid key before it writes to the output file.
fn refused_key_step(config: &str) {
    let host = MockHost::new().with_env("GITHUB_OUTPUT", "/tmp/output");
    let ctx = Context::new(&host, "/w".into(), "variables".into());
    let input = from_json_value(config).expect("valid input");
    let result = run(&WriteVariables, &ctx, input).into_wit();
    assert!(!result.successful);
    let message = result.error_message.expect("missing refusal message");
    assert!(message.starts_with("Invalid variable name "), "{message}");
    assert!(host.recorded_commands().is_empty());
}

/// A release with 20 outputs, 5 environment variables and 200 lines of notes,
/// then a single output key with a line break.
fn write_variables(c: &mut Criterion) {
    let map = |prefix: &str, count: usize| -> Map<String, Value> {
        (0..count)
            .map(|i| (format!("{prefix}_{i}"), json!(format!("1.2.{i}"))))
            .collect()
    };
    let mut output = map("output", 20);
    output.insert("notes".into(), json!("- fix a thing (#1)\n".repeat(200)));
    let config = json!({ "output": output, "environment": map("ENV", 5) }).to_string();

    let written: Vec<usize> = write_variables_step(&config)
        .recorded_commands()
        .iter()
        .map(|command| command.stdin.as_deref().unwrap_or("").lines().count())
        .collect();
    // 20 outputs, then the heredoc: its two delimiter lines, 200 lines and a blank one.
    assert_eq!(written, [20 + 203, 5]);

    c.bench_function("write_variables/release", |b| {
        b.iter(|| write_variables_step(black_box(&config)))
    });

    let refused = json!({ "output": { "bad\nPATH": "v" } }).to_string();
    refused_key_step(&refused);
    c.bench_function("write_variables/refused_key", |b| {
        b.iter(|| refused_key_step(black_box(&refused)))
    });
}

const PAGES: usize = 3;
const PULLS_PER_PAGE: usize = 100;

/// When the pull request of this age (0 is the newest) was last updated, one an hour.
fn updated_at(age: usize) -> String {
    format!("2026-01-{:02}T{:02}:00:00Z", 28 - age / 24, 23 - age % 24)
}

/// Page `page` (from 0) of the pull request listing, newest first, one update an hour.
fn pull_request_page(page: usize) -> Vec<u8> {
    let pulls: Vec<Value> = (0..PULLS_PER_PAGE)
        .map(|i| {
            let age = page * PULLS_PER_PAGE + i;
            let updated = updated_at(age);
            json!({
                "number": 1000 - age,
                "title": format!("fix: change {age}"),
                "body": format!("{}\n\nFixes #{}", "Some words. ".repeat(80), 5000 + age),
                "state": "closed",
                "created_at": updated,
                "updated_at": updated,
                "merged_at": updated,
                "merge_commit_sha": format!("{age:040x}"),
            })
        })
        .collect();
    serde_json::to_vec(&pulls).expect("a JSON array")
}

/// Runs `related-items` once and returns the host, which holds the requests the step sent.
fn related_items_step(config: &str, pages: &[Vec<u8>], issues: usize) -> MockHost {
    let mut host = MockHost::new().with_process_result(
        0,
        vec![OutputChunk {
            stream: StdioStream::Stdout,
            text: "https://github.com/o/r.git".into(),
        }],
    );
    for (i, page) in pages.iter().enumerate() {
        // Page 1 still links to page 2 when the dated lookup needs only the first reply.
        let link = (i + 1 < PAGES).then(|| {
            let next = format!("<https://api.github.com/next?page={}>; rel=\"next\"", i + 2);
            ("link".to_string(), next)
        });
        host = host.with_http_response_headers(200, link.into_iter().collect(), page);
    }
    for _ in 0..issues {
        host = host.with_http_response(200, br#"{"number":1,"title":"t","state":"closed"}"#);
    }
    let shared = GithubShared::default();
    let plugin = GithubPluginConfig { token: "t".into() };
    let ctx = Context::new(&host, "/w".into(), "related".into())
        .with_state(&shared)
        .with_plugin_config(&plugin);
    let input = from_json_value(config).expect("valid input");
    let result = run(&RelatedItems, &ctx, input).into_wit();
    assert!(result.successful, "{:?}", result.error_message);
    host
}

/// Look up 10 commits in 300 pull requests on 3 pages, then run with no commits.
fn related_items(c: &mut Criterion) {
    let pages: Vec<Vec<u8>> = (0..PAGES).map(pull_request_page).collect();
    let commits: Vec<Value> = (0..10)
        .map(|i| json!({ "sha": format!("{:040x}", i * 30) }))
        .collect();
    let config = json!({ "commits": commits }).to_string();

    // One request a page, and one for the issue of each pull request that matched.
    let sent = related_items_step(&config, &pages, commits.len()).recorded_requests();
    assert_eq!(sent.len(), PAGES + commits.len());

    c.bench_function("related_items/three_pages", |b| {
        b.iter(|| related_items_step(black_box(&config), black_box(&pages), commits.len()))
    });

    let empty = json!({ "commits": [] }).to_string();
    let step = |config: &str| {
        let host = MockHost::new();
        let shared = GithubShared::default();
        let plugin = GithubPluginConfig { token: "t".into() };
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
        ["issues", "prs", "pullRequests"].map(|key| (key.to_string(), "[]".to_string()))
    );

    c.bench_function("related_items/empty_commits", |b| {
        b.iter(|| step(black_box(&empty)))
    });
}

/// The 10 newest commits with their dates, on the same listing that spans three pages.
fn dated_related_items(c: &mut Criterion) {
    let pages = [pull_request_page(0)];
    let commits: Vec<Value> = (0..10)
        .map(|age| json!({ "sha": format!("{age:040x}"), "date": updated_at(age) }))
        .collect();
    let config = json!({ "commits": commits }).to_string();

    let sent = related_items_step(&config, &pages, commits.len()).recorded_requests();
    assert_eq!(sent.len(), 1 + commits.len());
    for request in &sent {
        assert_eq!(request.scheme, "https");
        assert_eq!(request.authority, "api.github.com");
    }
    assert_eq!(
        sent[0].path_with_query,
        "/repos/o/r/pulls?state=closed&sort=updated&direction=desc&per_page=100"
    );
    for (age, request) in sent[1..].iter().enumerate() {
        assert_eq!(
            request.path_with_query,
            format!("/repos/o/r/issues/{}", 5000 + age)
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
                text: "https://github.com/o/r.git".into(),
            }],
        )
        .with_http_response(
            201,
            br#"{"name":"1.0.0","html_url":"https://github.com/o/r/releases/1"}"#,
        );
    for _ in 0..replies {
        host = host.with_http_response(201, b"{}");
    }
    let shared = GithubShared::default();
    let plugin = GithubPluginConfig { token: "t".into() };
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
            .map(|number| json!({ "number": number }))
            .collect()
    };
    let config = json!({
        "name": "1.0.0",
        "tag": "v1.0.0",
        "body": "notes",
        "label": "released",
        "pullRequests": items(1, 50),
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
        "/repos/o/r/issues/1050/labels"
    );

    c.bench_function("create_release/hundred_items", |b| {
        b.iter(|| create_release_step(black_box(&config), 200))
    });

    let config = json!({
        "name": "1.0.0",
        "tag": "v1.0.0",
        "body": "notes",
        "pullRequests": items(1, 60),
        "issues": items(1001, 60),
    })
    .to_string();

    let (result, host) = create_release_step(&config, 100);
    assert!(result.is_success(), "{:?}", result.error_message());
    assert_eq!(host.recorded_requests().len(), 101);
    assert!(host.logs().is_empty());
    assert_eq!(
        result.warnings(),
        ["Skipped 20 of 120 related pull requests and issues: \
          create-release comments on and labels at most 100."]
    );

    c.bench_function("create_release/over_limit", |b| {
        b.iter(|| create_release_step(black_box(&config), 100))
    });
}

criterion_group!(
    benches,
    write_variables,
    related_items,
    dated_related_items,
    create_release
);
criterion_main!(benches);
