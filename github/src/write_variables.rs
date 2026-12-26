//! `github write-variables` — append key=value (heredoc for multiline) to the
//! files at $GITHUB_OUTPUT / $GITHUB_ENV. Those files are outside the wasm fs
//! sandbox, so the append runs host-side through the process capability.

use std::collections::BTreeMap;

use moonlit_pdk::prelude::*;

#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct WriteVariablesInput {
    /// Key/value pairs appended to the file at `$GITHUB_OUTPUT`. A key starts with a
    /// letter or `_` and holds only letters, digits, `_` and `-`.
    output: BTreeMap<String, String>,
    /// Key/value pairs appended to the file at `$GITHUB_ENV`. A key starts with a
    /// letter or `_` and holds only letters, digits and `_`.
    environment: BTreeMap<String, String>,
}

struct KeyRule {
    pattern: &'static str,
    allow_hyphen: bool,
}

impl KeyRule {
    fn accepts(&self, key: &str) -> bool {
        let mut bytes = key.bytes();
        let Some(first) = bytes.next() else {
            return false;
        };
        (first.is_ascii_alphabetic() || first == b'_')
            && bytes
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || (self.allow_hyphen && b == b'-'))
    }
}

/// The names GitHub accepts for a step output.
const OUTPUT_KEY: KeyRule = KeyRule {
    pattern: "[A-Za-z_][A-Za-z0-9_-]*",
    allow_hyphen: true,
};
/// The names a shell can read as a variable.
const ENVIRONMENT_KEY: KeyRule = KeyRule {
    pattern: "[A-Za-z_][A-Za-z0-9_]*",
    allow_hyphen: false,
};

/// Render one map as runner file directives. Every key must match its rule in
/// full: a line break, `=` or `<<` in a key would add directives of its own.
fn render_lines(map: &BTreeMap<String, String>, rule: &KeyRule) -> Result<String, String> {
    let mut s = String::new();
    for (k, v) in map {
        if !rule.accepts(k) {
            // Escaped, so a line break in the key cannot start a new log line.
            return Err(format!(
                "Invalid variable name '{}' (must match {}).",
                k.escape_debug(),
                rule.pattern
            ));
        }
        if v.contains('\n') {
            // Refuse heredoc delimiter smuggling: a value line equal to the
            // delimiter would close the heredoc early, letting the remaining
            // lines inject arbitrary $GITHUB_OUTPUT/$GITHUB_ENV directives into
            // the runner. Reject rather than silently truncate.
            if v.lines().any(|l| l.trim() == "EOF") {
                return Err(format!(
                    "Refusing to write '{k}': value contains a line equal to the heredoc delimiter 'EOF'."
                ));
            }
            s.push_str(k);
            s.push_str("<<EOF\n");
            s.push_str(v);
            s.push_str("\nEOF\n");
        } else if v.contains('\r') {
            return Err(format!(
                "Refusing to write '{k}': single-line value contains a carriage return."
            ));
        } else {
            s.push_str(k);
            s.push('=');
            s.push_str(v);
            s.push('\n');
        }
    }
    Ok(s)
}

/// Render `output` and `environment`, so a refused entry in either stops the step
/// before it writes to a file.
fn render(cfg: &WriteVariablesInput) -> Result<(String, String), String> {
    Ok((
        render_lines(&cfg.output, &OUTPUT_KEY)?,
        render_lines(&cfg.environment, &ENVIRONMENT_KEY)?,
    ))
}

fn append<T>(ctx: &Context, var: &str, content: String) -> Result<(), MiddlewareResult<T>> {
    let path = match ctx.env().var(var) {
        Some(p) if !p.is_empty() => p,
        _ => return Err(MiddlewareResult::failure(format!("{var} is not set."))),
    };
    match ctx
        .command("sh")
        .arg("-c")
        .arg(r#"cat >> "$1""#)
        .arg("sh") // $0
        .arg(&path) // $1
        .stdin(content)
        .run()
    {
        Ok(o) if o.success() => Ok(()),
        Ok(o) => Err(MiddlewareResult::failure(format!(
            "Failed to write {var} (exit code {}).",
            o.exit_code
        ))),
        Err(e) => Err(MiddlewareResult::failure(e)),
    }
}

#[derive(Default)]
pub struct WriteVariables;

impl Middleware for WriteVariables {
    const NAME: &'static str = "write-variables";
    const DESCRIPTION: &'static str = "append step outputs / env to the GitHub Actions files";
    type Input = WriteVariablesInput;
    type Output = NoOutput;

    fn execute(&self, ctx: &Context, cfg: Self::Input) -> MiddlewareResult<Self::Output> {
        let (output, environment) = match render(&cfg) {
            Ok(rendered) => rendered,
            Err(e) => return MiddlewareResult::failure(e),
        };
        if !output.is_empty() {
            if let Err(f) = append(ctx, "GITHUB_OUTPUT", output) {
                return f;
            }
        }
        if !environment.is_empty() {
            if let Err(f) = append(ctx, "GITHUB_ENV", environment) {
                return f;
            }
        }
        MiddlewareResult::ok(NoOutput {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlit_pdk::process::{OutputChunk, StdioStream};
    use moonlit_pdk::testing::{run, MockHost};

    fn cfg_out(pairs: &[(&str, &str)]) -> WriteVariablesInput {
        WriteVariablesInput {
            output: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            environment: BTreeMap::new(),
        }
    }

    fn cfg_env(pairs: &[(&str, &str)]) -> WriteVariablesInput {
        WriteVariablesInput {
            output: BTreeMap::new(),
            environment: cfg_out(pairs).output,
        }
    }

    /// The failure message of a step that must stop before any host command.
    fn refusal(cfg: WriteVariablesInput) -> String {
        let host = MockHost::new()
            .with_env("GITHUB_OUTPUT", "/tmp/out")
            .with_env("GITHUB_ENV", "/tmp/env");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let w = run(&WriteVariables, &ctx, cfg).into_wit();
        let message = w.error_message.expect("the step must fail");
        assert!(host.recorded_commands().is_empty(), "wrote: {message}");
        message
    }

    /// What the step sends to the file when it writes `output` only.
    fn written(pairs: &[(&str, &str)]) -> Option<String> {
        let host = MockHost::new()
            .with_env("GITHUB_OUTPUT", "/tmp/out")
            .with_process_result(0, vec![]);
        let ctx = Context::new(&host, "/w".into(), "s".into());
        assert!(
            run(&WriteVariables, &ctx, cfg_out(pairs))
                .into_wit()
                .successful
        );
        host.recorded_commands()[0].stdin.clone()
    }

    #[test]
    fn unset_output_var_fails_with_exact_message() {
        let host = MockHost::new(); // no GITHUB_OUTPUT env
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let w = run(&WriteVariables, &ctx, cfg_out(&[("k", "v")])).into_wit();
        assert!(!w.successful);
        assert_eq!(
            w.error_message.as_deref(),
            Some("GITHUB_OUTPUT is not set.")
        );
    }

    #[test]
    fn appends_single_line_via_sh_stdin() {
        let host = MockHost::new()
            .with_env("GITHUB_OUTPUT", "/tmp/out")
            .with_process_result(
                0,
                vec![OutputChunk {
                    stream: StdioStream::Stdout,
                    text: "".into(),
                }],
            );
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let w = run(&WriteVariables, &ctx, cfg_out(&[("version", "1.2.3")])).into_wit();
        assert!(w.successful);
        let cmds = host.recorded_commands();
        assert_eq!(cmds[0].program, "sh");
        assert_eq!(cmds[0].args, vec!["-c", "cat >> \"$1\"", "sh", "/tmp/out"]);
        assert_eq!(cmds[0].stdin.as_deref(), Some("version=1.2.3\n"));
    }

    #[test]
    fn multiline_value_uses_heredoc() {
        let host = MockHost::new()
            .with_env("GITHUB_OUTPUT", "/tmp/out")
            .with_process_result(0, vec![]);
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let w = run(&WriteVariables, &ctx, cfg_out(&[("notes", "line1\nline2")])).into_wit();
        assert!(w.successful);
        let cmds = host.recorded_commands();
        assert_eq!(
            cmds[0].stdin.as_deref(),
            Some("notes<<EOF\nline1\nline2\nEOF\n")
        );
    }

    #[test]
    fn value_with_eof_delimiter_line_is_refused() {
        // A multiline value whose content contains a bare `EOF` line would close
        // the heredoc early and smuggle `PATH=/evil` in as a new directive.
        let host = MockHost::new().with_env("GITHUB_OUTPUT", "/tmp/out");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let w = run(
            &WriteVariables,
            &ctx,
            cfg_out(&[("notes", "safe\nEOF\nPATH=/evil")]),
        )
        .into_wit();
        assert!(!w.successful);
        assert_eq!(
            w.error_message.as_deref(),
            Some("Refusing to write 'notes': value contains a line equal to the heredoc delimiter 'EOF'.")
        );
        // Refused before any host command ran.
        assert!(host.recorded_commands().is_empty());
    }

    #[test]
    fn key_that_is_not_a_plain_name_is_refused() {
        for (key, shown) in [
            ("", ""),
            ("it's", "it\\'s"),
            ("a\"b", "a\\\"b"),
            ("a\\b", "a\\\\b"),
            ("bad\nPATH", "bad\\nPATH"),
            ("trailing\n", "trailing\\n"),
            ("bad\rPATH", "bad\\rPATH"),
            ("a=b", "a=b"),
            ("a<<EOF", "a<<EOF"),
            ("a b", "a b"),
            ("a.b", "a.b"),
            ("1a", "1a"),
            ("-a", "-a"),
            ("é", "é"),
            ("aé", "aé"),
            ("٢", "٢"),
            ("a٢", "a٢"),
        ] {
            assert_eq!(
                refusal(cfg_out(&[(key, "v")])),
                format!("Invalid variable name '{shown}' (must match [A-Za-z_][A-Za-z0-9_-]*).")
            );
            assert_eq!(
                refusal(cfg_env(&[(key, "v")])),
                format!("Invalid variable name '{shown}' (must match [A-Za-z_][A-Za-z0-9_]*).")
            );
        }
    }

    #[test]
    fn a_single_underscore_is_valid_in_both_maps() {
        let cfg = WriteVariablesInput {
            environment: cfg_env(&[("_", "env")]).environment,
            ..cfg_out(&[("_", "out")])
        };
        assert_eq!(render(&cfg).unwrap(), ("_=out\n".into(), "_=env\n".into()));
    }

    #[test]
    fn output_key_may_hold_a_hyphen() {
        assert_eq!(
            written(&[("image-tag", "v"), ("_a1", "v")]).as_deref(),
            Some("_a1=v\nimage-tag=v\n")
        );
    }

    #[test]
    fn environment_key_with_a_hyphen_is_refused() {
        assert_eq!(
            refusal(cfg_env(&[("image-tag", "v")])),
            "Invalid variable name 'image-tag' (must match [A-Za-z_][A-Za-z0-9_]*)."
        );
    }

    #[test]
    fn single_line_value_with_a_carriage_return_is_refused() {
        for value in ["\r", "1.2.3\r", "a\rPATH=/evil"] {
            assert_eq!(
                refusal(cfg_out(&[("version", value)])),
                "Refusing to write 'version': single-line value contains a carriage return.",
                "{value:?}"
            );
        }
    }

    #[test]
    fn multiline_value_keeps_its_crlf_line_ends() {
        assert_eq!(
            written(&[("notes", "a\r\nb")]).as_deref(),
            Some("notes<<EOF\na\r\nb\nEOF\n")
        );
    }

    #[test]
    fn refused_environment_entry_leaves_the_output_file_alone() {
        let cfg = WriteVariablesInput {
            environment: cfg_env(&[("a b", "v")]).environment,
            ..cfg_out(&[("version", "1.2.3")])
        };
        assert_eq!(
            refusal(cfg),
            "Invalid variable name 'a b' (must match [A-Za-z_][A-Za-z0-9_]*)."
        );
    }

    #[test]
    fn each_map_is_written_to_its_own_file() {
        let host = MockHost::new()
            .with_env("GITHUB_OUTPUT", "/tmp/out")
            .with_env("GITHUB_ENV", "/tmp/env")
            .with_process_result(0, vec![]) // output
            .with_process_result(0, vec![]); // environment
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let cfg = WriteVariablesInput {
            environment: cfg_env(&[("APP_VERSION2", "x=y<<z")]).environment,
            ..cfg_out(&[("version", "1.2.3")])
        };
        assert!(run(&WriteVariables, &ctx, cfg).into_wit().successful);
        let cmds = host.recorded_commands();
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].args[3], "/tmp/out");
        assert_eq!(cmds[0].stdin.as_deref(), Some("version=1.2.3\n"));
        assert_eq!(cmds[1].args[3], "/tmp/env");
        assert_eq!(cmds[1].stdin.as_deref(), Some("APP_VERSION2=x=y<<z\n"));
    }
}
