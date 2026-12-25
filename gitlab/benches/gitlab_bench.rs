//! The gitlab middlewares' own work: configuration JSON in, scripted host replies, outputs out.
//! Starting a process and waiting for the network are left out: they cost far more and vary.

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};
use gitlab::bench::{GitlabPluginConfig, GitlabShared, RelatedItems, WriteVariables};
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

/// Page `page` (from 0) of the merge request listing, newest first, one update an hour.
fn merge_request_page(page: usize) -> Vec<u8> {
    let merge_requests: Vec<Value> = (0..MERGE_REQUESTS_PER_PAGE)
        .map(|i| {
            let age = page * MERGE_REQUESTS_PER_PAGE + i;
            let updated = format!("2026-01-{:02}T{:02}:00:00Z", 28 - age / 24, 23 - age % 24);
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
                "<https://gitlab.com/api/v4/next?page={}>; rel=\"next\"",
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
}

criterion_group!(benches, refused_key, file_errors, related_items);
criterion_main!(benches);
