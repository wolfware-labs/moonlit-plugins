//! The git middlewares' own work: configuration JSON in, scripted host replies, outputs out.
//! Starting a process and waiting for the network are left out: they cost far more and vary.

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};
use git::bench::{GitShared, LatestTag, Tag};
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

/// One run of a step and what it must make of it.
struct Case {
    /// The benchmark's id, `operation/case`.
    name: &'static str,
    /// The step's configuration, as JSON.
    config: &'static str,
    /// The `git` commands the step must run, in order, with their scripted replies.
    calls: &'static [Call],
    /// The step's error message; `None` when it succeeds.
    error: Option<&'static str>,
    /// The warnings the step must return, in order.
    warnings: &'static [&'static str],
    /// The published keys in alphabetical order, each with its JSON text.
    output: &'static [(&'static str, &'static str)],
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

const TAG_CASES: &[Case] = &[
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
        warnings: &[],
        output: &[],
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
        warnings: &[],
        output: &[],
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
        warnings: &[],
        output: &[],
    },
];

const LIST_TAGS: &[&str] = &[
    "for-each-ref",
    "--sort=-creatordate",
    "--format=%(refname:short) %(objectname) %(*objectname)",
    "refs/tags",
];

const LATEST_TAG_CASES: &[Case] = &[
    Case {
        name: "latest_tag/found",
        config: r#"{"prefix":"v"}"#,
        calls: &[
            IN_REPOSITORY,
            Call {
                args: LIST_TAGS,
                exit_code: 0,
                lines: &[
                    (
                        StdioStream::Stdout,
                        "nightly 1111111111111111111111111111111111111111 ",
                    ),
                    (
                        StdioStream::Stdout,
                        "v1.2.0 2222222222222222222222222222222222222222 3333333333333333333333333333333333333333",
                    ),
                ],
            },
        ],
        error: None,
        warnings: &[],
        output: &[
            ("commitSha", r#""3333333333333333333333333333333333333333""#),
            ("fullName", r#""v1.2.0""#),
            ("name", r#""1.2.0""#),
        ],
    },
    Case {
        name: "latest_tag/none",
        config: r#"{"prefix":"v"}"#,
        calls: &[
            IN_REPOSITORY,
            Call {
                args: LIST_TAGS,
                exit_code: 0,
                lines: &[(
                    StdioStream::Stdout,
                    "nightly 1111111111111111111111111111111111111111 ",
                )],
            },
        ],
        error: None,
        warnings: &["No matching tags found."],
        output: &[("commitSha", r#""""#), ("fullName", r#""""#), ("name", r#""""#)],
    },
];

/// Runs one step. Returns the result as the host gets it, and the host, which holds what the
/// step ran.
fn step<M: Middleware>(middleware: &M, config: &str, calls: &[Call]) -> (WitResult, MockHost) {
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
    let shared = GitShared::default();
    let ctx = Context::new(&host, "/repo".into(), M::NAME.into()).with_state(&shared);
    let input = from_json_value(config).expect("valid input");
    let result = run(middleware, &ctx, input).into_wit();
    (result, host)
}

/// Runs `case` once, untimed, and compares every field of the result and of each command.
fn check<M: Middleware>(middleware: &M, case: &Case) {
    let name = case.name;
    let (result, host) = step(middleware, case.config, case.calls);

    // No `..` below: a field added to either type does not compile until it is checked here.
    let WitResult {
        successful,
        error_message,
        warnings,
        output,
    } = result;
    assert_eq!(successful, case.error.is_none(), "{name}");
    assert_eq!(error_message.as_deref(), case.error, "{name}");
    assert_eq!(warnings, case.warnings, "{name}");
    let mut output: Vec<_> = output
        .iter()
        .map(|(key, json)| (key.as_str(), json.as_str()))
        .collect();
    output.sort_unstable();
    assert_eq!(output, case.output, "{name}");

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

fn bench_cases<M: Middleware>(c: &mut Criterion, middleware: &M, cases: &[Case]) {
    for case in cases {
        check(middleware, case);

        c.bench_function(case.name, |b| {
            b.iter(|| step(middleware, black_box(case.config), black_box(case.calls)))
        });
    }
}

fn tag(c: &mut Criterion) {
    bench_cases(c, &Tag, TAG_CASES);
}

fn latest_tag(c: &mut Criterion) {
    bench_cases(c, &LatestTag, LATEST_TAG_CASES);
}

criterion_group!(benches, tag, latest_tag);
criterion_main!(benches);
