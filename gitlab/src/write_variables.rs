//! `gitlab write-variables` — write/append dotenv `key=value` lines to a file in
//! the working directory (for GitLab CI `artifacts:reports:dotenv`). The file is
//! inside the engine's preopened working dir, so this writes via `std::fs`
//! directly — no process capability needed.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use moonlit_pdk::prelude::*;
use regex::Regex;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct WriteVariablesInput {
    /// Key/value pairs written as dotenv lines (GitLab CI `artifacts:reports:dotenv`).
    output: BTreeMap<String, String>,
    /// Additional key/value pairs written as dotenv lines alongside `output`.
    environment: BTreeMap<String, String>,
    /// Dotenv file to write within the working directory. Defaults to "moonlit.env".
    file: String,
}

impl Default for WriteVariablesInput {
    fn default() -> Self {
        Self {
            output: BTreeMap::new(),
            environment: BTreeMap::new(),
            file: "moonlit.env".to_string(),
        }
    }
}

/// `text` on one line: each CR and LF becomes a literal `\r` or `\n`. Nothing else
/// changes, so a Windows path keeps its backslashes.
fn escape_line_breaks(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

/// Render the merged map to dotenv lines. Rejects keys not matching
/// `[A-Za-z_][A-Za-z0-9_]*`; escapes newlines/CRs to literal `\n`/`\r` so a value
/// can never inject a spurious dotenv line (GitLab dotenv is single-line).
fn render(map: &BTreeMap<String, String>) -> Result<String, String> {
    let key_re = Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap();
    let mut s = String::new();
    for (k, v) in map {
        if !key_re.is_match(k) {
            // Escaped, so a line break in the key cannot start a new log line.
            return Err(format!(
                "Invalid variable name '{}' (must match [A-Za-z_][A-Za-z0-9_]*).",
                k.escape_debug()
            ));
        }
        let escaped = escape_line_breaks(v);
        s.push_str(&format!("{k}={escaped}\n"));
    }
    Ok(s)
}

/// Resolve the target file path. Under wasm the working dir IS the preopen (`.`),
/// so a relative path is correct; under native tests we join the (host) working dir.
#[cfg(target_arch = "wasm32")]
fn resolve_path(_working_dir: &str, file: &str) -> PathBuf {
    PathBuf::from(file)
}
#[cfg(not(target_arch = "wasm32"))]
fn resolve_path(working_dir: &str, file: &str) -> PathBuf {
    Path::new(working_dir).join(file)
}

#[derive(Default)]
pub struct WriteVariables;

impl Middleware for WriteVariables {
    const NAME: &'static str = "write-variables";
    const DESCRIPTION: &'static str =
        "write step outputs / env to a dotenv file for artifacts:reports:dotenv";
    type Input = WriteVariablesInput;
    type Output = NoOutput;

    fn execute(&self, ctx: &Context, cfg: Self::Input) -> MiddlewareResult<Self::Output> {
        // Merge: output first, then environment (environment wins on collision).
        let mut merged: BTreeMap<String, String> = cfg.output.clone();
        for (k, v) in &cfg.environment {
            if merged.contains_key(k) {
                ctx.log_warn(&format!(
                    "Variable '{}' defined in both output and environment; using the environment value.",
                    k.escape_debug()
                ));
            }
            merged.insert(k.clone(), v.clone());
        }
        if merged.is_empty() {
            return MiddlewareResult::ok(NoOutput {});
        }
        // Path hardening: relative, within the working directory.
        if Path::new(&cfg.file).is_absolute()
            || Path::new(&cfg.file)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return MiddlewareResult::failure(format!(
                "Invalid file path '{}' (must be a relative path within the working directory).",
                escape_line_breaks(&cfg.file)
            ));
        }
        let content = match render(&merged) {
            Ok(c) => c,
            Err(e) => return MiddlewareResult::failure(e),
        };
        let path = resolve_path(ctx.working_dir(), &cfg.file);
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| f.write_all(content.as_bytes()));
        if let Err(e) = written {
            return MiddlewareResult::failure(format!(
                "Failed to write '{}': {e}",
                escape_line_breaks(&cfg.file)
            ));
        }
        MiddlewareResult::ok(NoOutput {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlit_pdk::testing::{run, MockHost};

    fn cfg(
        output: &[(&str, &str)],
        environment: &[(&str, &str)],
        file: &str,
    ) -> WriteVariablesInput {
        WriteVariablesInput {
            output: output
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            environment: environment
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            file: file.to_string(),
        }
    }

    #[test]
    fn writes_sorted_dotenv_lines() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let w = run(
            &WriteVariables,
            &ctx,
            cfg(&[("VERSION", "1.2.3"), ("NAME", "app")], &[], "moonlit.env"),
        )
        .into_wit();
        assert!(w.successful);
        let written = std::fs::read_to_string(dir.path().join("moonlit.env")).unwrap();
        assert_eq!(written, "NAME=app\nVERSION=1.2.3\n"); // BTreeMap sorts keys
    }

    #[test]
    fn environment_wins_on_collision_and_warns() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let w = run(
            &WriteVariables,
            &ctx,
            cfg(&[("A", "1")], &[("A", "2"), ("B", "3")], "moonlit.env"),
        )
        .into_wit();
        assert!(w.successful);
        let written = std::fs::read_to_string(dir.path().join("moonlit.env")).unwrap();
        assert_eq!(written, "A=2\nB=3\n");
        assert!(host.logs().iter().any(|(_, m)| {
            m == "Variable 'A' defined in both output and environment; using the environment value."
        }));
    }

    #[test]
    fn escapes_newlines_to_literal_backslash_n() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let w = run(
            &WriteVariables,
            &ctx,
            cfg(&[("NOTES", "it's\n\"C:\\app\"\r")], &[], "moonlit.env"),
        )
        .into_wit();
        assert!(w.successful);
        let written = std::fs::read_to_string(dir.path().join("moonlit.env")).unwrap();
        // Quotes and backslashes are written as they are.
        assert_eq!(written, "NOTES=it's\\n\"C:\\app\"\\r\n");
    }

    #[test]
    fn rejects_invalid_key() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let w = run(
            &WriteVariables,
            &ctx,
            cfg(&[("bad key", "x")], &[], "moonlit.env"),
        )
        .into_wit();
        assert!(!w.successful);
        assert_eq!(
            w.error_message.as_deref(),
            Some("Invalid variable name 'bad key' (must match [A-Za-z_][A-Za-z0-9_]*).")
        );
        assert!(!dir.path().join("moonlit.env").exists());
    }

    #[test]
    fn line_breaks_quotes_and_backslashes_in_a_refused_key_are_escaped() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let w = run(
            &WriteVariables,
            &ctx,
            cfg(&[("it's\r\n\"a\\b\"", "x")], &[], "moonlit.env"),
        )
        .into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some(
                r#"Invalid variable name 'it\'s\r\n\"a\\b\"' (must match [A-Za-z_][A-Za-z0-9_]*)."#
            )
        );
    }

    #[test]
    fn line_breaks_quotes_and_backslashes_in_a_colliding_key_are_escaped() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let key = "it's\r\n\"a\\b\"";
        let w = run(
            &WriteVariables,
            &ctx,
            cfg(&[(key, "1")], &[(key, "2")], "moonlit.env"),
        )
        .into_wit();
        assert!(!w.successful);
        let messages: Vec<String> = host.logs().into_iter().map(|(_, m)| m).collect();
        assert_eq!(
            messages,
            [
                r#"Variable 'it\'s\r\n\"a\\b\"' defined in both output and environment; using the environment value."#
            ]
        );
    }

    #[test]
    fn line_break_in_a_refused_file_path_is_escaped() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let w = run(
            &WriteVariables,
            &ctx,
            cfg(&[("A", "1")], &[], "../a\\b\r\nc"),
        )
        .into_wit();
        // The backslash stays single, so a Windows path reads as it was given.
        assert_eq!(
            w.error_message.as_deref(),
            Some("Invalid file path '../a\\b\\r\\nc' (must be a relative path within the working directory).")
        );
    }

    #[test]
    fn line_break_in_an_unwritable_file_path_is_escaped() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        // The folder does not exist, so the file cannot be opened.
        let w = run(
            &WriteVariables,
            &ctx,
            cfg(&[("A", "1")], &[], "missing\r\ndir/a\\b.env"),
        )
        .into_wit();
        let message = w.error_message.expect("the step must fail");
        // The backslash stays single, so a Windows path reads as it was given.
        assert!(
            message.starts_with("Failed to write 'missing\\r\\ndir/a\\b.env': "),
            "{message}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_write_error_after_opening_the_file_fails_the_step() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/dev/full", dir.path().join("full")).unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let w = run(&WriteVariables, &ctx, cfg(&[("A", "1")], &[], "full")).into_wit();
        assert!(!w.successful);
        let message = w.error_message.expect("the step must fail");
        assert!(message.starts_with("Failed to write 'full': "), "{message}");
    }

    #[test]
    fn rejects_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let w = run(&WriteVariables, &ctx, cfg(&[("A", "1")], &[], "../evil")).into_wit();
        assert!(!w.successful);
        assert_eq!(w.error_message.as_deref(), Some("Invalid file path '../evil' (must be a relative path within the working directory)."));
    }

    #[test]
    fn custom_file_name_is_honored() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let w = run(&WriteVariables, &ctx, cfg(&[("A", "1")], &[], "custom.env")).into_wit();
        assert!(w.successful);
        assert!(dir.path().join("custom.env").exists());
    }

    #[test]
    fn empty_maps_succeed_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        let w = run(&WriteVariables, &ctx, cfg(&[], &[], "moonlit.env")).into_wit();
        assert!(w.successful);
        assert!(!dir.path().join("moonlit.env").exists());
    }

    #[test]
    fn default_file_is_moonlit_env() {
        assert_eq!(WriteVariablesInput::default().file, "moonlit.env");
    }

    #[test]
    fn second_write_appends_rather_than_truncates() {
        // Two invocations against the same file must accumulate — proves
        // OpenOptions uses append(true), not truncate.
        let dir = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let ctx = Context::new(&host, dir.path().to_str().unwrap().into(), "s".into());
        run(
            &WriteVariables,
            &ctx,
            cfg(&[("A", "1")], &[], "moonlit.env"),
        )
        .into_wit();
        let w = run(
            &WriteVariables,
            &ctx,
            cfg(&[("B", "2")], &[], "moonlit.env"),
        )
        .into_wit();
        assert!(w.successful);
        let written = std::fs::read_to_string(dir.path().join("moonlit.env")).unwrap();
        assert_eq!(written, "A=1\nB=2\n");
    }
}
