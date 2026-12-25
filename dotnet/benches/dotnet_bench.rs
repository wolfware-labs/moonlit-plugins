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

/// One scripted run of `dotnet nuget push` and what the step must make of it.
struct Case {
    name: &'static str,
    exit_code: i32,
    /// What `dotnet` prints, on stdout as the real one does, and the level each line is logged at.
    lines: &'static [(LogLevel, &'static str)],
    /// The step's error message; `None` when it succeeds.
    error: Option<&'static str>,
}

/// Runs `push` once in `dir`. Returns the result and the host, which holds what the step ran and logged.
fn push_step(
    dir: &Path,
    config: &str,
    exit_code: i32,
    lines: &[(LogLevel, &str)],
) -> (MiddlewareResult<NoOutput>, MockHost) {
    let output = lines
        .iter()
        .map(|(_, line)| OutputChunk {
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
    let result = run(&Push, &ctx, input);
    (result, host)
}

/// Runs `case` once, untimed, and compares everything the step produced.
fn check(dir: &Path, config: &str, case: &Case) {
    let name = case.name;
    let (result, host) = push_step(dir, config, case.exit_code, case.lines);

    let result = result.into_wit();
    assert_eq!(result.successful, case.error.is_none(), "{name}");
    assert_eq!(result.error_message.as_deref(), case.error, "{name}");

    let commands = host.recorded_commands();
    let [command] = &commands[..] else {
        panic!("{name}: {} commands ran", commands.len());
    };
    assert_eq!(command.program, "dotnet", "{name}");
    assert_eq!(
        command.args,
        [
            "nuget",
            "push",
            PACKAGE,
            "--source",
            "https://api.nuget.org/v3/index.json",
            "--api-key",
            "k",
            "--timeout",
            "30",
        ],
        "{name}"
    );
    assert!(command.env.is_empty(), "{name}: {:?}", command.env);

    let logged: Vec<(LogLevel, String)> = case
        .lines
        .iter()
        .map(|(level, line)| (*level, line.to_string()))
        .collect();
    assert_eq!(host.logs(), logged, "{name}");
}

/// One package pushed, then one refused for its API key.
fn push(c: &mut Criterion) {
    let dir = tempfile::tempdir().expect("a temp folder");
    std::fs::write(dir.path().join(PACKAGE), b"pkg").expect("the package file");
    let config = json!({ "package": PACKAGE }).to_string();

    let cases = [
        Case {
            name: "push/pushed",
            exit_code: 0,
            lines: &[
                (
                    LogLevel::Info,
                    "Pushing App.1.0.0.nupkg to 'https://www.nuget.org/api/v2/package'...",
                ),
                (LogLevel::Info, "  PUT https://www.nuget.org/api/v2/package/"),
                (
                    LogLevel::Info,
                    "  Created https://www.nuget.org/api/v2/package/ 1234ms",
                ),
                (LogLevel::Info, "Your package was pushed."),
            ],
            error: None,
        },
        Case {
            name: "push/refused",
            exit_code: 1,
            lines: &[
                (LogLevel::Info, "warn : The API key is invalid or has expired."),
                (
                    LogLevel::Error,
                    "error: Response status code does not indicate success: 401 (Unauthorized).",
                ),
            ],
            error: Some(
                "Failed to push package: Authentication error. Please check your API key and permissions.",
            ),
        },
    ];

    for case in &cases {
        check(dir.path(), &config, case);

        c.bench_function(case.name, |b| {
            b.iter(|| {
                push_step(
                    dir.path(),
                    black_box(&config),
                    case.exit_code,
                    black_box(case.lines),
                )
            })
        });
    }
}

criterion_group!(benches, push);
criterion_main!(benches);
