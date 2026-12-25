//! The semantic-release middlewares' own work: configuration JSON in, outputs out.
//! The AI refinement of `generate-changelog` is left out: waiting for the provider costs far more.

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};
use moonlit_pdk::prelude::*;
use moonlit_pdk::testing::{run, MockHost};
use semantic_release::bench::{Analyze, CalculateVersion, GenerateChangelog, SrShared};
use serde_json::{json, Value};

const COMMITS: usize = 100;
const KINDS: [&str; 5] = ["feat", "fix", "refactor", "docs", "chore"];
const SCOPES: [&str; 2] = ["git", "github"];

/// Commit `i` (from 0), newest first, one an hour, none of them breaking. It has the fields of
/// both a raw and a parsed commit, and each step reads the ones it knows.
fn commit(i: usize) -> Value {
    let (kind, scope) = (KINDS[i % KINDS.len()], SCOPES[i % SCOPES.len()]);
    let summary = format!("change {i}");
    let message = format!(
        "{kind}({scope}): {summary}\n\n{}",
        "Some words. ".repeat(20)
    );
    json!({
        "sha": format!("{:02x}", i + 1).repeat(20),
        "author": "A Developer",
        "email": "dev@example.com",
        "date": format!("2026-01-{:02}T{:02}:00:00Z", 28 - i / 24, 23 - i % 24),
        "message": message,
        "type": kind,
        "scope": scope,
        "summary": summary,
        "body": message,
        "rawMessage": message,
        "isBreakingChange": false,
    })
}

fn commits() -> Value {
    (0..COMMITS).map(commit).collect()
}

/// Runs one step and returns what it published: each output's name and its JSON text.
fn step<M: Middleware>(middleware: &M, shared: &SrShared, config: &str) -> Vec<(String, String)> {
    let host = MockHost::new();
    let ctx = Context::new(&host, "/w".into(), "release".into()).with_state(shared);
    let input = from_json_value(config).expect("valid input");
    let result = run(middleware, &ctx, input).into_wit();
    assert!(result.successful, "{:?}", result.error_message);
    result.output
}

/// The output `name` of a step.
fn output(outputs: &[(String, String)], name: &str) -> Value {
    let (_, json) = outputs
        .iter()
        .find(|(key, _)| key == name)
        .unwrap_or_else(|| panic!("no output named {name}"));
    serde_json::from_str(json).expect("an output is JSON")
}

/// 100 commits parsed, and the half with the released scope kept.
fn analyze(c: &mut Criterion) {
    let config = json!({
        "commits": commits(),
        "includeScopes": ["git"],
        "includeUnscoped": false,
    })
    .to_string();

    let outputs = step(&Analyze, &SrShared::default(), &config);
    assert_eq!(output(&outputs, "commitCount"), COMMITS / 2);

    c.bench_function("analyze/hundred_commits", |b| {
        b.iter(|| step(&Analyze, &SrShared::default(), black_box(&config)))
    });
}

/// The state a pipeline run has once `analyze` has stored `parsed`, a list of commits.
fn stored(parsed: Value) -> SrShared {
    let shared = SrShared::default();
    let commits = from_json_value(&parsed.to_string()).expect("valid commits");
    shared.commits.set(commits);
    shared
}

/// The next version, from commits put in the state directly: `analyze` does not run here. The
/// stable case reads 100 commits. The next prerelease of a branch, and the first version of a
/// project on that branch, read one, so that copying commits does not hide the version work.
fn calculate_version(c: &mut Criterion) {
    let hundred = stored(commits());
    let one = stored(json!([commit(0)]));
    let mappings = json!({ "canary": "alpha", "develop": "beta", "next": "rc" });

    for (name, shared, config, version) in [
        (
            "calculate_version/stable",
            &hundred,
            json!({ "branch": "main", "baseVersion": "1.4.2" }),
            "1.5.0+sha-0101010",
        ),
        (
            "calculate_version/next_prerelease",
            &one,
            json!({
                "branch": "develop",
                "baseVersion": "1.4.0-beta.3",
                "prereleaseMappings": mappings,
            }),
            "1.4.0-beta.4+sha-0101010",
        ),
        (
            "calculate_version/first_prerelease",
            &one,
            json!({
                "branch": "develop",
                "initialVersion": "0.1.0",
                "prereleaseMappings": mappings,
            }),
            "0.1.0-beta.1+sha-0101010",
        ),
    ] {
        let config = config.to_string();
        let outputs = step(&CalculateVersion, shared, &config);
        assert_eq!(output(&outputs, "nextFullVersion"), version, "{name}");

        c.bench_function(name, |b| {
            b.iter(|| step(&CalculateVersion, shared, black_box(&config)))
        });
    }
}

/// 100 commits sorted into the default categories.
fn generate_changelog(c: &mut Criterion) {
    let shared = SrShared::default();
    let config = json!({ "commits": commits() }).to_string();

    let outputs = step(&GenerateChangelog, &shared, &config);
    let categories = output(&outputs, "categories");
    let entries: Vec<usize> = categories
        .as_array()
        .expect("a list of categories")
        .iter()
        .map(|category| category["entries"].as_array().map_or(0, Vec::len))
        .collect();
    assert_eq!(entries, [COMMITS / KINDS.len(); KINDS.len()]);

    c.bench_function("generate_changelog/hundred_commits", |b| {
        b.iter(|| step(&GenerateChangelog, &shared, black_box(&config)))
    });
}

criterion_group!(benches, analyze, calculate_version, generate_changelog);
criterion_main!(benches);
