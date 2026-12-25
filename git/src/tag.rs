//! `git tag` — create a lightweight or annotated tag (idempotent on existing).

use crate::shared::{ensure_repo, git};
use moonlit_pdk::prelude::*;
use moonlit_pdk::process::Output;

#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct TagInput {
    /// Name of the tag to create (e.g. "v1.2.0"). Required.
    tag_name: String,
    /// Annotation message. When set, creates an annotated tag instead of a lightweight one.
    /// Defaults to the tag name when git signs every tag (`tag.gpgSign`).
    message: Option<String>,
}

#[derive(Default)]
pub struct Tag;

/// Whether git is set to sign every tag (`tag.gpgSign`). A signed tag needs a message.
fn signs_tags(ctx: &Context) -> Result<bool, String> {
    let setting = git(ctx)
        .args([
            "config",
            "--type=bool",
            "--default",
            "false",
            "--get",
            "tag.gpgSign",
        ])
        .run()?;
    if setting.success() {
        Ok(setting.stdout().trim() == "true")
    } else {
        Err(failure_text(&setting))
    }
}

/// The exit code, then the error git printed, such as why it could not sign.
fn failure_text(output: &Output) -> String {
    let phrase = format!("Git command failed with exit code {}", output.exit_code);
    match output.stderr().trim() {
        "" => phrase,
        error => format!("{phrase}: {error}"),
    }
}

impl Middleware for Tag {
    const NAME: &'static str = "tag";
    const DESCRIPTION: &'static str = "create a lightweight or annotated tag";
    type Input = TagInput;
    type Output = NoOutput;

    fn execute(&self, ctx: &Context, cfg: Self::Input) -> MiddlewareResult<Self::Output> {
        if cfg.tag_name.trim().is_empty() {
            return MiddlewareResult::failure("Tag name cannot be empty.");
        }
        if let Err(f) = ensure_repo(ctx) {
            return f;
        }
        // `--end-of-options` before the tag name keeps a `-`-leading name (e.g. `-d`)
        // from being parsed as a git flag; git then rejects it as an invalid tag name.
        match git(ctx)
            .arg("tag")
            .arg("-l")
            .arg("--end-of-options")
            .arg(&cfg.tag_name)
            .run()
        {
            Ok(o) if o.success() && !o.stdout().trim().is_empty() => {
                return MiddlewareResult::ok(NoOutput {})
                    .with_warning(format!("Tag '{}' already exists.", cfg.tag_name));
            }
            Ok(_) => {}
            Err(e) => return MiddlewareResult::failure(e),
        }
        let tag = git(ctx).arg("tag");
        // By default git drops each line of a message that starts with `#`.
        let tag = match cfg.message.as_deref().filter(|m| !m.is_empty()) {
            Some(m) => tag.args(["-a", "--cleanup=whitespace", "-m", m]),
            None => match signs_tags(ctx) {
                Ok(true) => tag.args(["-s", "--cleanup=whitespace", "-m", &cfg.tag_name]),
                Ok(false) => tag,
                Err(e) => return MiddlewareResult::failure(e),
            },
        };
        // The options above precede `--end-of-options`; the tag name follows it.
        match tag.arg("--end-of-options").arg(&cfg.tag_name).run() {
            Ok(o) if o.success() => MiddlewareResult::ok(NoOutput {}),
            Ok(o) => MiddlewareResult::failure(failure_text(&o)),
            Err(e) => MiddlewareResult::failure(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlit_pdk::process::{OutputChunk, StdioStream};
    use moonlit_pdk::testing::{run, MockHost};

    fn out(text: &str) -> OutputChunk {
        OutputChunk {
            stream: StdioStream::Stdout,
            text: text.to_string(),
        }
    }

    fn err(text: &str) -> OutputChunk {
        OutputChunk {
            stream: StdioStream::Stderr,
            text: text.to_string(),
        }
    }

    /// A repository without the tag, where `tag.gpgSign` reads as `signs_tags`.
    fn untagged(signs_tags: &str) -> MockHost {
        MockHost::new()
            .with_process_result(0, vec![out(".git")]) // ensure_repo
            .with_process_result(0, vec![]) // tag -l: not found
            .with_process_result(0, vec![out(signs_tags)]) // config tag.gpgSign
    }

    #[test]
    fn blank_name_fails_before_touching_git() {
        let host = MockHost::new();
        let ctx = Context::new(&host, "/repo".into(), "s".into());
        let cfg = TagInput {
            tag_name: "   ".to_string(),
            ..Default::default()
        };
        let w = run(&Tag, &ctx, cfg).into_wit();
        assert!(!w.successful);
        assert_eq!(
            w.error_message.as_deref(),
            Some("Tag name cannot be empty.")
        );
        assert!(host.recorded_commands().is_empty());
    }

    #[test]
    fn existing_tag_warns_and_succeeds() {
        let host = MockHost::new()
            .with_process_result(0, vec![out(".git")]) // ensure_repo
            .with_process_result(0, vec![out("v1.0.0")]); // tag -l finds it
        let ctx = Context::new(&host, "/repo".into(), "s".into());
        let cfg = TagInput {
            tag_name: "v1.0.0".to_string(),
            ..Default::default()
        };
        let result = run(&Tag, &ctx, cfg);
        assert!(result.is_success());
        assert_eq!(
            result.warnings(),
            &["Tag 'v1.0.0' already exists.".to_string()]
        );
    }

    #[test]
    fn lightweight_tag_when_no_message() {
        let host = untagged("false").with_process_result(0, vec![]); // tag <name>
        let ctx = Context::new(&host, "/repo".into(), "s".into());
        let cfg = TagInput {
            tag_name: "v2.0.0".to_string(),
            ..Default::default()
        };
        assert!(run(&Tag, &ctx, cfg).is_success());
        let cmds = host.recorded_commands();
        assert_eq!(
            cmds[2].args,
            vec![
                "config",
                "--type=bool",
                "--default",
                "false",
                "--get",
                "tag.gpgSign"
            ]
        );
        assert_eq!(cmds[3].args, vec!["tag", "--end-of-options", "v2.0.0"]);
    }

    #[test]
    fn signed_tag_named_in_its_message_when_git_signs_tags() {
        // An empty message counts as none.
        for message in [None, Some(String::new())] {
            let host = untagged("true").with_process_result(0, vec![]); // tag -s ...
            let ctx = Context::new(&host, "/repo".into(), "s".into());
            let cfg = TagInput {
                tag_name: "v2.0.0".to_string(),
                message,
            };
            assert!(run(&Tag, &ctx, cfg).is_success());
            let cmds = host.recorded_commands();
            assert_eq!(
                cmds[3].args,
                vec![
                    "tag",
                    "-s",
                    "--cleanup=whitespace",
                    "-m",
                    "v2.0.0",
                    "--end-of-options",
                    "v2.0.0"
                ]
            );
        }
    }

    #[test]
    fn a_failure_shows_the_error_of_git() {
        let in_repo = || {
            MockHost::new()
                .with_process_result(0, vec![out(".git")]) // ensure_repo
                .with_process_result(0, vec![]) // tag -l: not found
        };
        let bad_setting = "fatal: bad boolean config value 'maybe' for 'tag.gpgsign'";
        let cases = [
            (
                in_repo().with_process_result(128, vec![err(bad_setting)]),
                format!("Git command failed with exit code 128: {bad_setting}"),
            ),
            (
                in_repo().with_process_error("spawn failed"),
                "spawn failed".to_string(),
            ),
            (
                untagged("true").with_process_result(
                    128,
                    vec![
                        err("error: gpg failed to sign the data"),
                        err("error: unable to sign the tag"),
                        err(""),
                    ],
                ),
                "Git command failed with exit code 128: error: gpg failed to sign the data\n\
                 error: unable to sign the tag"
                    .to_string(),
            ),
            (
                untagged("false").with_process_result(1, vec![]),
                "Git command failed with exit code 1".to_string(),
            ),
        ];
        for (host, message) in cases {
            let ctx = Context::new(&host, "/repo".into(), "s".into());
            let cfg = TagInput {
                tag_name: "v2.0.0".to_string(),
                ..Default::default()
            };
            let w = run(&Tag, &ctx, cfg).into_wit();
            assert!(!w.successful, "{message}");
            assert_eq!(w.error_message, Some(message));
        }
    }

    #[test]
    fn annotated_tag_when_message_present() {
        let host = MockHost::new()
            .with_process_result(0, vec![out(".git")])
            .with_process_result(0, vec![]) // tag -l: not found
            .with_process_result(0, vec![]); // tag -a ...
        let ctx = Context::new(&host, "/repo".into(), "s".into());
        let cfg = TagInput {
            tag_name: "v2.0.0".to_string(),
            message: Some("release 2.0.0".to_string()),
        };
        assert!(run(&Tag, &ctx, cfg).is_success());
        let cmds = host.recorded_commands();
        assert_eq!(
            cmds[2].args,
            vec![
                "tag",
                "-a",
                "--cleanup=whitespace",
                "-m",
                "release 2.0.0",
                "--end-of-options",
                "v2.0.0"
            ]
        );
    }

    #[test]
    fn dash_leading_tag_name_is_guarded_by_end_of_options() {
        // A config value like "-d" must reach git as a positional (after the
        // end-of-options marker), never as the `-d`/`--delete` flag.
        let host = untagged("false").with_process_result(0, vec![]); // tag <name>
        let ctx = Context::new(&host, "/repo".into(), "s".into());
        let cfg = TagInput {
            tag_name: "-d".to_string(),
            ..Default::default()
        };
        assert!(run(&Tag, &ctx, cfg).is_success());
        let cmds = host.recorded_commands();
        assert_eq!(cmds[1].args, vec!["tag", "-l", "--end-of-options", "-d"]);
        assert_eq!(cmds[3].args, vec!["tag", "--end-of-options", "-d"]);
    }
}
