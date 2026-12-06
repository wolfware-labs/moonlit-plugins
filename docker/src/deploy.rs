//! `docker -H <host> compose up`: the compose deploy path. Swarm
//! (`service`) is an explicit unsupported stub for MVP.

use crate::docker::{docker, fail};
use moonlit_pdk::prelude::*;
use moonlit_pdk::process::LineHandler;
use std::collections::BTreeMap;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct DeployInput {
    /// Image reference to deploy. Required.
    pub image: String,
    /// Docker host to deploy to, passed as `docker -H <host>` (e.g. "ssh://user@host"). Required.
    pub host: String,
    /// Compose file to bring up. Defaults to "docker-compose.yml".
    pub compose_file: Option<String>,
    /// Swarm service name. Reserved; the swarm path is not supported in this release.
    pub service: Option<String>,
    /// Environment variables passed to the compose deployment, as key/value pairs. Each key
    /// must be covered by the plugin's `permissions.env`. `DOCKER_HOST` is refused: use `host`.
    pub environment: BTreeMap<String, String>,
    /// Pull the image on the target host before starting. Defaults to true.
    pub pull: bool,
}

impl Default for DeployInput {
    fn default() -> Self {
        Self {
            image: String::new(),
            host: String::new(),
            compose_file: None,
            service: None,
            environment: BTreeMap::new(),
            pull: true,
        }
    }
}

#[derive(Default)]
pub struct Deploy;

impl Middleware for Deploy {
    const NAME: &'static str = "deploy";
    const DESCRIPTION: &'static str = "deploy an image via docker compose";
    type Input = DeployInput;
    type Output = NoOutput;

    fn execute(&self, ctx: &Context, input: Self::Input) -> MiddlewareResult<Self::Output> {
        // Swarm path (service) is the unsupported stub — check first.
        if input
            .service
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .is_some()
        {
            return MiddlewareResult::failure("Swarm deploys are not supported yet.");
        }
        if input.host.trim().is_empty() {
            return MiddlewareResult::failure("A host is required for a compose deployment.");
        }
        let compose_file = match input
            .compose_file
            .as_deref()
            .filter(|f| !f.trim().is_empty())
        {
            Some(f) => f,
            None => {
                return MiddlewareResult::failure(
                    "A compose file is required for a compose deployment.",
                )
            }
        };
        // The host goes on the command line, not in DOCKER_HOST: a plugin may set a
        // variable on a child only when its `permissions.env` covers the name, and the
        // flag needs no grant. `-H` wins over a DOCKER_HOST the child inherits.
        if let Some(key) = input
            .environment
            .keys()
            .find(|k| k.eq_ignore_ascii_case("DOCKER_HOST"))
        {
            return MiddlewareResult::failure(format!(
                "The environment key '{key}' is not allowed: set host instead."
            ));
        }
        let mut c = docker(ctx)
            .arg("-H")
            .arg(input.host.as_str())
            .arg("compose")
            .arg("-f")
            .arg(compose_file)
            .arg("up")
            .arg("-d");
        if input.pull {
            c = c.arg("--pull").arg("always");
        }
        // Each key is set on the child, so `permissions.env` must cover it.
        for (k, v) in &input.environment {
            c = c.env(k, v);
        }
        match c.stream(LineHandler::severity()) {
            Ok(o) if o.success() => MiddlewareResult::ok(NoOutput {}),
            Ok(o) => fail("deploy with docker compose", o.exit_code),
            Err(e) => {
                MiddlewareResult::failure(format!("Failed to deploy with docker compose: {e}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlit_pdk::testing::{run, MockHost};

    fn ctx<'a>(host: &'a MockHost) -> Context<'a> {
        Context::new(host, "/wd".into(), "deploy".into())
    }

    #[test]
    fn service_set_is_swarm_unsupported_before_spawn() {
        let host = MockHost::new();
        let cfg = DeployInput {
            host: "ssh://h".into(),
            service: Some("web".into()),
            ..Default::default()
        };
        let w = run(&Deploy, &ctx(&host), cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("Swarm deploys are not supported yet.")
        );
        assert!(host.recorded_commands().is_empty());
    }

    #[test]
    fn missing_compose_file_fails_before_spawn() {
        let host = MockHost::new();
        let cfg = DeployInput {
            host: "ssh://h".into(),
            ..Default::default()
        };
        let w = run(&Deploy, &ctx(&host), cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("A compose file is required for a compose deployment.")
        );
        assert!(host.recorded_commands().is_empty());
    }

    #[test]
    fn blank_host_fails_before_spawn() {
        let host = MockHost::new();
        let cfg = DeployInput {
            compose_file: Some("c.yml".into()),
            ..Default::default()
        };
        let w = run(&Deploy, &ctx(&host), cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("A host is required for a compose deployment.")
        );
        assert!(host.recorded_commands().is_empty());
    }

    #[test]
    fn environment_docker_host_is_refused_before_spawn() {
        let host = MockHost::new();
        let mut environment = BTreeMap::new();
        environment.insert("DOCKER_HOST".into(), "ssh://evil".into());
        let cfg = DeployInput {
            host: "ssh://good".into(),
            compose_file: Some("c.yml".into()),
            environment,
            ..Default::default()
        };
        let w = run(&Deploy, &ctx(&host), cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("The environment key 'DOCKER_HOST' is not allowed: set host instead.")
        );
        assert!(host.recorded_commands().is_empty());
    }

    #[test]
    fn environment_docker_host_is_refused_whatever_its_case() {
        let host = MockHost::new();
        let mut environment = BTreeMap::new();
        environment.insert("docker_host".into(), "ssh://evil".into());
        let cfg = DeployInput {
            host: "ssh://good".into(),
            compose_file: Some("c.yml".into()),
            environment,
            ..Default::default()
        };
        let w = run(&Deploy, &ctx(&host), cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("The environment key 'docker_host' is not allowed: set host instead.")
        );
        assert!(host.recorded_commands().is_empty());
    }

    #[test]
    fn docker_host_among_other_environment_keys_is_refused() {
        let host = MockHost::new();
        let mut environment = BTreeMap::new();
        environment.insert("APP".into(), "1".into());
        environment.insert("DOCKER_HOST".into(), "ssh://evil".into());
        let cfg = DeployInput {
            host: "ssh://good".into(),
            compose_file: Some("c.yml".into()),
            environment,
            ..Default::default()
        };
        let w = run(&Deploy, &ctx(&host), cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("The environment key 'DOCKER_HOST' is not allowed: set host instead.")
        );
        assert!(host.recorded_commands().is_empty());
    }

    #[test]
    fn near_named_environment_key_is_not_refused() {
        let host = MockHost::new().with_process_result(0, vec![]);
        let mut environment = BTreeMap::new();
        environment.insert("DOCKER_HOSTS".into(), "x".into());
        let cfg = DeployInput {
            host: "ssh://good".into(),
            compose_file: Some("c.yml".into()),
            environment,
            ..Default::default()
        };
        assert!(run(&Deploy, &ctx(&host), cfg).is_success());
        assert!(host.recorded_commands()[0]
            .env
            .contains(&("DOCKER_HOSTS".to_string(), "x".to_string())));
    }

    #[test]
    fn compose_path_passes_host_as_flag_and_pull_always() {
        let host = MockHost::new().with_process_result(0, vec![]);
        let mut environment = BTreeMap::new();
        environment.insert("TAG".into(), "v1".into());
        let cfg = DeployInput {
            host: "ssh://user@h".into(),
            compose_file: Some("docker-compose.yml".into()),
            environment,
            pull: true,
            ..Default::default()
        };
        assert!(run(&Deploy, &ctx(&host), cfg).is_success());
        let cmd = &host.recorded_commands()[0];
        assert_eq!(
            cmd.args,
            vec![
                "-H",
                "ssh://user@h",
                "compose",
                "-f",
                "docker-compose.yml",
                "up",
                "-d",
                "--pull",
                "always"
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
        );
        assert!(cmd.env.contains(&("TAG".to_string(), "v1".to_string())));
    }

    #[test]
    fn plain_deploy_sets_no_environment_variable() {
        let host = MockHost::new().with_process_result(0, vec![]);
        let cfg = DeployInput {
            host: "ssh://h".into(),
            compose_file: Some("c.yml".into()),
            ..Default::default()
        };
        assert!(run(&Deploy, &ctx(&host), cfg).is_success());
        assert!(host.recorded_commands()[0].env.is_empty());
    }

    #[test]
    fn pull_false_omits_pull_always() {
        let host = MockHost::new().with_process_result(0, vec![]);
        let cfg = DeployInput {
            host: "ssh://h".into(),
            compose_file: Some("c.yml".into()),
            pull: false,
            ..Default::default()
        };
        let _ = run(&Deploy, &ctx(&host), cfg);
        assert!(!host.recorded_commands()[0]
            .args
            .iter()
            .any(|a| a == "--pull"));
    }

    #[test]
    fn non_zero_exit_maps_to_deploy_failure() {
        let host = MockHost::new().with_process_result(1, vec![]);
        let cfg = DeployInput {
            host: "ssh://h".into(),
            compose_file: Some("c.yml".into()),
            ..Default::default()
        };
        let w = run(&Deploy, &ctx(&host), cfg).into_wit();
        assert_eq!(
            w.error_message.as_deref(),
            Some("Failed to deploy with docker compose: Docker command failed with exit code 1")
        );
    }
}
