//! The dotnet middlewares' own work: configuration JSON in, scripted host replies, outputs out.
//! Starting a process and waiting for the network are left out: they cost far more and vary.

use std::hint::black_box;
use std::path::Path;

use criterion::{criterion_group, criterion_main, Criterion};
use dotnet::bench::{DotnetConfig, Push};
use moonlit_pdk::prelude::*;
use moonlit_pdk::process::{OutputChunk, StdioStream};
use moonlit_pdk::testing::{run, MockHost};
use serde_json::json;

const PACKAGE: &str = "App.1.0.0.nupkg";

/// Runs `push` once in `dir` and returns the host, which holds what the step ran and logged.
/// `dotnet` is scripted to print `lines` on stdout, where the real one writes its errors too.
fn push_step(dir: &Path, config: &str, exit_code: i32, lines: &[&str]) -> MockHost {
    let output = lines
        .iter()
        .map(|line| OutputChunk {
            stream: StdioStream::Stdout,
            text: line.to_string(),
        })
        .collect();
    let host = MockHost::new().with_process_result(exit_code, output);
    let plugin = DotnetConfig {
        api_key: "k".into(),
        ..Default::default()
    };
    let ctx =
        Context::new(&host, dir.display().to_string(), "push".into()).with_plugin_config(&plugin);
    let input = from_json_value(config).expect("valid input");
    let result = run(&Push, &ctx, input).into_wit();
    let message = result.error_message.unwrap_or_default();
    assert_eq!(result.successful, exit_code == 0, "{message}");
    // Only a push that ran and failed says this; a missing package or key does not.
    let refused = message.starts_with("Failed to push package: ");
    assert_eq!(refused, exit_code != 0, "{message}");
    // Only a failure the step does not recognize names the exit code.
    assert!(!message.contains("exit code"), "{message}");
    host
}

/// One package pushed, then one refused for its API key.
fn push(c: &mut Criterion) {
    let dir = tempfile::tempdir().expect("a temp folder");
    std::fs::write(dir.path().join(PACKAGE), b"pkg").expect("the package file");
    let config = json!({ "package": PACKAGE }).to_string();

    let pushed = [
        "Pushing App.1.0.0.nupkg to 'https://www.nuget.org/api/v2/package'...",
        "  PUT https://www.nuget.org/api/v2/package/",
        "  Created https://www.nuget.org/api/v2/package/ 1234ms",
        "Your package was pushed.",
    ];
    let refused = [
        "warn : No API Key was provided and no API Key could be found for 's'.",
        "error: Response status code does not indicate success: 401 (Unauthorized).",
    ];

    for (name, exit_code, lines) in [
        ("push/pushed", 0, &pushed[..]),
        ("push/refused", 1, &refused[..]),
    ] {
        let host = push_step(dir.path(), &config, exit_code, lines);
        assert_eq!(host.recorded_commands().len(), 1, "{name}");
        assert_eq!(host.logs().len(), lines.len(), "{name}");

        c.bench_function(name, |b| {
            b.iter(|| push_step(dir.path(), black_box(&config), exit_code, black_box(lines)))
        });
    }
}

criterion_group!(benches, push);
criterion_main!(benches);
