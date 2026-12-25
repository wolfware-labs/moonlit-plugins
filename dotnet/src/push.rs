//! `dotnet nuget push` — publish a `.nupkg` to a NuGet source.

use crate::config::DotnetConfig;
use crate::dotnet::{dotnet, exit_phrase, resolve};
use moonlit_pdk::prelude::*;
use moonlit_pdk::process::LineHandler;

#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct PushInput {
    /// Path or glob to the `.nupkg` package(s) to push. Required.
    pub package: String,
    /// NuGet source to push to. Defaults to nuget.org.
    pub source: Option<String>,
    /// API key for the NuGet source. Defaults to the key in the plugin config.
    pub api_key: Option<String>,
}

/// NuGet reads the key from this variable when `--api-key` is absent
/// (NuGet 7.6, .NET SDK 10.0.300).
const API_KEY_VARIABLE: &str = "NUGET_API_KEY";

fn non_blank(s: &str) -> bool {
    !s.trim().is_empty()
}

#[derive(Default)]
pub struct Push;

impl Middleware for Push {
    const NAME: &'static str = "push";
    const DESCRIPTION: &'static str = "push a .nupkg package to a NuGet source";
    type Input = PushInput;
    type Output = NoOutput;

    fn execute(&self, ctx: &Context, cfg: Self::Input) -> MiddlewareResult<Self::Output> {
        let pkg_path = resolve(ctx.working_dir(), &cfg.package);
        if !pkg_path.is_file() {
            return MiddlewareResult::failure(format!(
                "NuGet package file not found at path: {}",
                pkg_path.display()
            ));
        }

        let plugin = ctx.plugin_config::<DotnetConfig>();
        let source = cfg
            .source
            .as_deref()
            .filter(|s| non_blank(s))
            .unwrap_or(plugin.nuget_source.as_str());
        if !non_blank(source) {
            return MiddlewareResult::failure(
                "NuGet source is not specified in both global and local configuration.",
            );
        }
        let api_key = cfg
            .api_key
            .as_deref()
            .filter(|s| non_blank(s))
            .unwrap_or(plugin.resolved_api_key());
        if !non_blank(api_key) {
            return MiddlewareResult::failure(
                "NuGet API key is not specified in both global and local configuration.",
            );
        }

        // On the argv any local user could read the key while the push runs.
        // English output, because the failure arms below match on its text.
        let args = [
            "nuget",
            "push",
            cfg.package.as_str(),
            "--source",
            source,
            "--timeout",
            "30",
            "--force-english-output",
        ];

        match dotnet(ctx)
            .args(args)
            .env(API_KEY_VARIABLE, api_key)
            .stream(LineHandler::severity())
        {
            Ok(o) if o.success() => MiddlewareResult::ok(NoOutput {}),
            Ok(o) => {
                let combined = format!("{}\n{}", o.stdout(), o.stderr()).to_ascii_lowercase();
                // An older SDK ignores the variable, warns, and pushes without a key.
                if combined.contains("no api key was provided") {
                    MiddlewareResult::failure(
                        "Failed to push package: dotnet did not read the API key. Pushing needs .NET SDK 10.0.300 or later.",
                    )
                } else if combined.contains("401 (")
                    || combined.contains("403 (")
                    || combined.contains("unauthorized")
                    || combined.contains("forbidden")
                {
                    // Anchor on the `NNN (` status form (`401 (Unauthorized)`) or the words
                    // themselves, so a bare `401` in a filename/hash can't trip the auth arm.
                    MiddlewareResult::failure(
                        "Failed to push package: Authentication error. Please check your API key and permissions.",
                    )
                } else {
                    MiddlewareResult::failure(format!(
                        "Failed to push package: {}",
                        exit_phrase(o.exit_code)
                    ))
                }
            }
            Err(e) => MiddlewareResult::failure(format!("Failed to push package: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlit_pdk::process::{OutputChunk, StdioStream};
    use moonlit_pdk::testing::{run, MockHost};

    fn pkg_dir() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("App.1.0.0.nupkg"), b"pkg").unwrap();
        d
    }
    fn ctx_with<'a>(
        host: &'a MockHost,
        dir: &std::path::Path,
        cfg: &'a DotnetConfig,
    ) -> Context<'a> {
        Context::new(host, dir.to_str().unwrap().into(), "push".into()).with_plugin_config(cfg)
    }
    fn err(text: &str) -> OutputChunk {
        OutputChunk {
            stream: StdioStream::Stderr,
            text: text.to_string(),
        }
    }
    fn out(text: &str) -> OutputChunk {
        OutputChunk {
            stream: StdioStream::Stdout,
            text: text.to_string(),
        }
    }

    #[test]
    fn pushes_with_the_key_in_the_environment_and_off_the_argv() {
        let d = pkg_dir();
        let host = MockHost::new().with_process_result(0, vec![]);
        let plugin = DotnetConfig::default();
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "App.1.0.0.nupkg".into(),
            source: Some("https://feed/v3".into()),
            api_key: Some("SECRET".into()),
        };
        assert!(run(&Push, &ctx, cfg).is_success());
        let cmds = host.recorded_commands();
        assert_eq!(
            cmds[0].args,
            vec![
                "nuget",
                "push",
                "App.1.0.0.nupkg",
                "--source",
                "https://feed/v3",
                "--timeout",
                "30",
                "--force-english-output",
            ]
        );
        assert_eq!(
            cmds[0].env,
            vec![("NUGET_API_KEY".to_string(), "SECRET".to_string())]
        );
    }

    #[test]
    fn falls_back_to_plugin_config_source_and_key() {
        let d = pkg_dir();
        let host = MockHost::new().with_process_result(0, vec![]);
        let plugin: DotnetConfig = serde_json::from_value(
            serde_json::json!({ "nugetSource": "https://plug", "apiKey": "PKEY" }),
        )
        .unwrap();
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "App.1.0.0.nupkg".into(),
            source: None,
            api_key: None,
        };
        assert!(run(&Push, &ctx, cfg).is_success());
        let cmds = host.recorded_commands();
        assert_eq!(cmds[0].args[3], "--source");
        assert_eq!(cmds[0].args[4], "https://plug");
        assert_eq!(
            cmds[0].env,
            vec![("NUGET_API_KEY".to_string(), "PKEY".to_string())]
        );
    }

    #[test]
    fn missing_package_fails() {
        let d = tempfile::tempdir().unwrap();
        let host = MockHost::new();
        let plugin = DotnetConfig::default();
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "nope.nupkg".into(),
            source: Some("s".into()),
            api_key: Some("k".into()),
        };
        let w = run(&Push, &ctx, cfg).into_wit();
        assert!(w
            .error_message
            .unwrap()
            .starts_with("NuGet package file not found at path:"));
    }

    #[test]
    fn blank_source_everywhere_fails() {
        let d = pkg_dir();
        let host = MockHost::new();
        let plugin: DotnetConfig =
            serde_json::from_value(serde_json::json!({ "nugetSource": "" })).unwrap();
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "App.1.0.0.nupkg".into(),
            source: None,
            api_key: Some("k".into()),
        };
        let w = run(&Push, &ctx, cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("NuGet source is not specified in both global and local configuration.")
        );
    }

    #[test]
    fn blank_key_everywhere_fails() {
        let d = pkg_dir();
        let host = MockHost::new();
        let plugin = DotnetConfig::default(); // blank keys
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "App.1.0.0.nupkg".into(),
            source: Some("s".into()),
            api_key: None,
        };
        let w = run(&Push, &ctx, cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("NuGet API key is not specified in both global and local configuration.")
        );
    }

    #[test]
    fn http_401_maps_to_auth_error() {
        let d = pkg_dir();
        let host = MockHost::new().with_process_result(
            1,
            vec![err(
                "error: Response status code does not indicate success: 401 (Unauthorized).",
            )],
        );
        let plugin = DotnetConfig::default();
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "App.1.0.0.nupkg".into(),
            source: Some("s".into()),
            api_key: Some("k".into()),
        };
        let w = run(&Push, &ctx, cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("Failed to push package: Authentication error. Please check your API key and permissions.")
        );
    }

    #[test]
    fn sdk_that_ignores_the_key_variable_is_named() {
        let d = pkg_dir();
        let host = MockHost::new().with_process_result(
            1,
            vec![
                out("warn : No API Key was provided and no API Key could be found for 's'."),
                out("error: Response status code does not indicate success: 401 (Unauthorized)."),
            ],
        );
        let plugin = DotnetConfig::default();
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "App.1.0.0.nupkg".into(),
            source: Some("s".into()),
            api_key: Some("k".into()),
        };
        let w = run(&Push, &ctx, cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("Failed to push package: dotnet did not read the API key. Pushing needs .NET SDK 10.0.300 or later.")
        );
    }

    #[test]
    fn missing_key_warning_on_a_successful_push_is_not_a_failure() {
        let d = pkg_dir();
        let host = MockHost::new().with_process_result(
            0,
            vec![out(
                "warn : No API Key was provided and no API Key could be found for 's'.",
            )],
        );
        let plugin = DotnetConfig::default();
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "App.1.0.0.nupkg".into(),
            source: Some("s".into()),
            api_key: Some("k".into()),
        };
        assert!(run(&Push, &ctx, cfg).is_success());
    }

    #[test]
    fn missing_key_warning_wins_over_another_error() {
        let d = pkg_dir();
        let host = MockHost::new().with_process_result(
            1,
            vec![
                out("warn : No API Key was provided and no API Key could be found for 's'."),
                out("error: Response status code does not indicate success: 409 (Conflict)."),
            ],
        );
        let plugin = DotnetConfig::default();
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "App.1.0.0.nupkg".into(),
            source: Some("s".into()),
            api_key: Some("k".into()),
        };
        let w = run(&Push, &ctx, cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("Failed to push package: dotnet did not read the API key. Pushing needs .NET SDK 10.0.300 or later.")
        );
    }

    #[test]
    fn other_non_zero_maps_to_generic() {
        let d = pkg_dir();
        let host = MockHost::new().with_process_result(1, vec![err("error: connection reset")]);
        let plugin = DotnetConfig::default();
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "App.1.0.0.nupkg".into(),
            source: Some("s".into()),
            api_key: Some("k".into()),
        };
        let w = run(&Push, &ctx, cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("Failed to push package: Dotnet command failed with exit code 1")
        );
    }

    #[test]
    fn bare_401_in_output_is_not_misclassified_as_auth() {
        // A `401` appearing only inside an unrelated token (a package filename) must not
        // trip the auth arm — the anchored `401 (` / word matching should fall through.
        let d = pkg_dir();
        let host = MockHost::new().with_process_result(
            1,
            vec![err(
                "error: push of App.1.401.0.nupkg failed: connection reset",
            )],
        );
        let plugin = DotnetConfig::default();
        let ctx = ctx_with(&host, d.path(), &plugin);
        let cfg = PushInput {
            package: "App.1.0.0.nupkg".into(),
            source: Some("s".into()),
            api_key: Some("k".into()),
        };
        let w = run(&Push, &ctx, cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("Failed to push package: Dotnet command failed with exit code 1")
        );
    }
}
