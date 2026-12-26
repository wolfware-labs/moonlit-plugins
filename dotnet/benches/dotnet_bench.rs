//! The dotnet middlewares' own work: configuration JSON in, scripted host replies, outputs out.
//! Starting a process and waiting for the network are left out: they cost far more and vary.

use std::hint::black_box;
use std::path::Path;

use criterion::{criterion_group, criterion_main, Criterion};
use dotnet::bench::{Build, DotnetConfig, Push};
use moonlit_pdk::bindings::MiddlewareResult as WitResult;
use moonlit_pdk::prelude::*;
use moonlit_pdk::process::{OutputChunk, ProcessCommand, StdioStream};
use moonlit_pdk::testing::{run, MockHost};
use serde_json::json;

const PACKAGE: &str = "App.1.0.0.nupkg";

/// One scripted run of `dotnet` and what the step must make of it.
struct Case {
    /// The benchmark's id, `operation/case`.
    name: &'static str,
    /// The arguments the step must pass to `dotnet`.
    args: &'static [&'static str],
    /// The variables the step must set on `dotnet`.
    env: &'static [(&'static str, &'static str)],
    /// The exit code the scripted `dotnet` returns.
    exit_code: i32,
    /// What `dotnet` prints, on stdout as the real one does, and the level each line is logged at.
    lines: &'static [(LogLevel, &'static str)],
    /// The step's error message; `None` when it succeeds.
    error: Option<&'static str>,
}

/// Runs one step in `dir` and returns the result and the host that recorded the command and logs.
fn step<M: Middleware>(
    middleware: &M,
    dir: &Path,
    config: &str,
    exit_code: i32,
    lines: &[(LogLevel, &str)],
) -> (MiddlewareResult<M::Output>, MockHost) {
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
        Context::new(&host, dir.display().to_string(), M::NAME.into()).with_plugin_config(&plugin);
    let input = from_json_value(config).expect("valid input");
    let result = run(middleware, &ctx, input);
    (result, host)
}

/// Runs `case` once, untimed, and compares every field of the result and of the one command, and
/// the log entries.
fn check<M: Middleware>(middleware: &M, dir: &Path, config: &str, case: &Case) {
    let name = case.name;
    let (result, host) = step(middleware, dir, config, case.exit_code, case.lines);

    // No `..` below: a field added to either type does not compile until it is checked here.
    let WitResult {
        successful,
        error_message,
        warnings,
        output,
    } = result.into_wit();
    assert_eq!(successful, case.error.is_none(), "{name}");
    assert_eq!(error_message.as_deref(), case.error, "{name}");
    assert!(warnings.is_empty(), "{name}: {warnings:?}");
    assert!(output.is_empty(), "{name}: {output:?}");

    let commands = host.recorded_commands();
    let [command] = &commands[..] else {
        panic!("{name}: {} commands ran", commands.len());
    };
    let ProcessCommand {
        program,
        args,
        cwd,
        env,
        stdin,
    } = command;
    assert_eq!(program, "dotnet", "{name}");
    assert_eq!(args.as_slice(), case.args, "{name}");
    assert_eq!(cwd.as_deref(), dir.to_str(), "{name}");
    let env: Vec<_> = env
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    assert_eq!(env, case.env, "{name}");
    assert_eq!(*stdin, None, "{name}");

    let logged: Vec<(LogLevel, String)> = case
        .lines
        .iter()
        .map(|(level, line)| (*level, line.to_string()))
        .collect();
    assert_eq!(host.logs(), logged, "{name}");
}

fn bench_cases<M: Middleware>(
    c: &mut Criterion,
    middleware: &M,
    dir: &Path,
    config: &str,
    cases: &[Case],
) {
    for case in cases {
        check(middleware, dir, config, case);

        c.bench_function(case.name, |b| {
            b.iter(|| {
                step(
                    middleware,
                    dir,
                    black_box(config),
                    case.exit_code,
                    black_box(case.lines),
                )
            })
        });
    }
}

/// One package pushed, then one refused for its API key.
fn push(c: &mut Criterion) {
    let dir = tempfile::tempdir().expect("a temp folder");
    std::fs::write(dir.path().join(PACKAGE), b"pkg").expect("the package file");
    let config = json!({ "package": PACKAGE }).to_string();

    let args = &[
        "nuget",
        "push",
        PACKAGE,
        "--source",
        "https://api.nuget.org/v3/index.json",
        "--timeout",
        "30",
        "--force-english-output",
    ];
    let env = &[("NUGET_API_KEY", "k")];
    let cases = [
        Case {
            name: "push/pushed",
            args,
            env,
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
            args,
            env,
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

    bench_cases(c, &Push, dir.path(), &config, &cases);
}

fn build(c: &mut Criterion) {
    let dir = tempfile::tempdir().expect("a temp folder");
    std::fs::write(dir.path().join("App.csproj"), b"<Project/>").expect("the project file");
    let config = json!({
        "project": "App.csproj",
        "version": "1.0.0-rc.1+sha-abc1234",
    })
    .to_string();
    let cases = [Case {
        name: "build/full_version",
        args: &[
            "build",
            "App.csproj",
            "-p:AssemblyVersion=1.0.0",
            "-p:FileVersion=1.0.0",
            "-p:InformationalVersion=1.0.0-rc.1+sha-abc1234",
            "--configuration",
            "Release",
        ],
        env: &[],
        exit_code: 0,
        lines: &[(LogLevel::Info, "Build succeeded.")],
        error: None,
    }];

    bench_cases(c, &Build, dir.path(), &config, &cases);
}

criterion_group!(benches, push, build);
criterion_main!(benches);
