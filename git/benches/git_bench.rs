//! The git middlewares' own work: configuration JSON in, scripted host replies, outputs out.
//! Starting a process and waiting for the network are left out: they cost far more and vary.

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};
use git::bench::Tag;
use moonlit_pdk::bindings::MiddlewareResult as WitResult;
use moonlit_pdk::prelude::*;
use moonlit_pdk::process::{OutputChunk, ProcessCommand, StdioStream};
use moonlit_pdk::testing::{run, MockHost};

/// One `git` command the step runs, with its scripted reply.
struct Call {
    args: &'static [&'static str],
    exit_code: i32,
    lines: &'static [(StdioStream, &'static str)],
}

/// One run of `tag` and what the step must make of it.
struct Case {
    /// The benchmark's id, `operation/case`.
    name: &'static str,
    config: &'static str,
    calls: &'static [Call],
    /// The step's error message; `None` when it succeeds.
    error: Option<&'static str>,
}

const IN_REPOSITORY: Call = Call {
    args: &["rev-parse", "--git-dir"],
    exit_code: 0,
    lines: &[(StdioStream::Stdout, ".git")],
};

const NO_SUCH_TAG: Call = Call {
    args: &["tag", "-l", "--end-of-options", "v1.2.0"],
    exit_code: 0,
    lines: &[],
};

const SIGNING_SETTING: &[&str] = &[
    "config",
    "--type=bool",
    "--default",
    "false",
    "--get",
    "tag.gpgSign",
];

const SIGNING_OFF: Call = Call {
    args: SIGNING_SETTING,
    exit_code: 0,
    lines: &[(StdioStream::Stdout, "false")],
};

const SIGNING_ON: Call = Call {
    args: SIGNING_SETTING,
    exit_code: 0,
    lines: &[(StdioStream::Stdout, "true")],
};

const CASES: &[Case] = &[
    Case {
        name: "tag/lightweight",
        config: r#"{"tagName":"v1.2.0"}"#,
        calls: &[
            IN_REPOSITORY,
            NO_SUCH_TAG,
            SIGNING_OFF,
            Call {
                args: &["tag", "--end-of-options", "v1.2.0"],
                exit_code: 0,
                lines: &[],
            },
        ],
        error: None,
    },
    Case {
        name: "tag/signed",
        config: r#"{"tagName":"v1.2.0"}"#,
        calls: &[
            IN_REPOSITORY,
            NO_SUCH_TAG,
            SIGNING_ON,
            Call {
                args: &[
                    "tag",
                    "-s",
                    "--cleanup=whitespace",
                    "-m",
                    "v1.2.0",
                    "--end-of-options",
                    "v1.2.0",
                ],
                exit_code: 0,
                lines: &[],
            },
        ],
        error: None,
    },
    Case {
        name: "tag/failed",
        config: r#"{"tagName":"v1.2.0","message":"release 1.2.0"}"#,
        calls: &[
            IN_REPOSITORY,
            NO_SUCH_TAG,
            Call {
                args: &[
                    "tag",
                    "-a",
                    "--cleanup=whitespace",
                    "-m",
                    "release 1.2.0",
                    "--end-of-options",
                    "v1.2.0",
                ],
                exit_code: 128,
                lines: &[
                    (StdioStream::Stderr, "error: gpg failed to sign the data"),
                    (StdioStream::Stderr, "error: unable to sign the tag"),
                ],
            },
        ],
        error: Some(
            "Git command failed with exit code 128: error: gpg failed to sign the data\n\
             error: unable to sign the tag",
        ),
    },
];

/// Runs `tag` once. Returns the result and the host, which holds what the step ran.
fn tag_step(config: &str, calls: &[Call]) -> (MiddlewareResult<NoOutput>, MockHost) {
    let mut host = MockHost::new();
    for call in calls {
        let output = call
            .lines
            .iter()
            .map(|(stream, line)| OutputChunk {
                stream: *stream,
                text: line.to_string(),
            })
            .collect();
        host = host.with_process_result(call.exit_code, output);
    }
    let ctx = Context::new(&host, "/repo".into(), "tag".into());
    let input = from_json_value(config).expect("valid input");
    let result = run(&Tag, &ctx, input);
    (result, host)
}

/// Runs `case` once, untimed, and compares every field of the result and of each command.
fn check(case: &Case) {
    let name = case.name;
    let (result, host) = tag_step(case.config, case.calls);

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
    assert_eq!(commands.len(), case.calls.len(), "{name}");
    for (command, call) in commands.iter().zip(case.calls) {
        let ProcessCommand {
            program,
            args,
            cwd,
            env,
            stdin,
        } = command;
        assert_eq!(program, "git", "{name}");
        assert_eq!(args, call.args, "{name}");
        assert_eq!(cwd.as_deref(), Some("/repo"), "{name}");
        assert!(env.is_empty(), "{name}: {env:?}");
        assert_eq!(*stdin, None, "{name}");
    }
    assert!(host.logs().is_empty(), "{name}: {:?}", host.logs());
}

fn tag(c: &mut Criterion) {
    for case in CASES {
        check(case);

        c.bench_function(case.name, |b| {
            b.iter(|| tag_step(black_box(case.config), black_box(case.calls)))
        });
    }
}

criterion_group!(benches, tag);
criterion_main!(benches);
