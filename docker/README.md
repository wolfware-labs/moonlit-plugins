# moonlit-plugin-docker — Moonlit first-party docker plugin

Four middlewares — `login`, `setup-buildx`, `build-and-push`, `deploy` — built to a
`wasm32-wasip2` component. Shells out to the `docker` CLI (`exec` permission
`["docker"]`). One component instance per pipeline run
holds `DockerShared` (the buildx builder name recorded by `setup-buildx` and read by
`build-and-push`).

## Use

```yaml
plugins:
  - name: docker
    url: "oci://registry.moonlit.rs/wolfware/docker:0.1.0"
    permissions:
      exec: ["docker"]
```

A plain `login`, `setup-buildx`, `build-and-push` and `deploy` need nothing more. See [Environment](#environment) for the variables a remote daemon, a TLS host or a compose file can need.

Released independently; see the [releases](https://github.com/wolfware-labs/moonlit-plugins/releases?q=docker-v) for versions.

## Environment

Moonlit 5 starts `docker` with a cleared environment: a small baseline (on Unix: `PATH`, `HOME`, `TMPDIR`, `LANG`, `TZ`, `USER`, `LOGNAME`, `LC_*`) plus the host variables whose names `permissions.env` lists. The plugin may set a variable on `docker` only when `permissions.env` covers its name; otherwise the whole command is refused. Grant the narrowest names you need, not wide patterns: a grant also lets the plugin itself read the variable.

A program the plugin runs is a native process with the user's own access. The plugin's filesystem and network permissions do not limit it, so grant `exec` only to programs you trust with that.

`deploy` passes `host` as `docker -H <host> compose ...`, so it sets no `DOCKER_HOST` variable and a plain deploy needs no grant. A `DOCKER_HOST` key in `environment` is refused, in any letter case, because `host` already names the target. Variables named `PATH`, `LD_*`, `DYLD_*`, `GCONV_PATH` or `LOCPATH` are refused even when granted.

Build side (`login`, `setup-buildx`, `build-and-push`). They set no variable on `docker`. `docker` reads all but the last from the host when you grant them, and `build-and-push` itself reads the last:

| Variable | Grant it when |
| --- | --- |
| `DOCKER_HOST` | the CI daemon is remote (for example docker-in-docker). It does not move `deploy`, because `-H` wins. |
| `DOCKER_TLS_VERIFY`, `DOCKER_CERT_PATH` | that daemon uses TLS. |
| `DOCKER_CONFIG` | the client configuration is not under `$HOME/.docker`. |
| `DOCKER_CONTEXT` | the build commands should use a Docker context other than the one saved in the client configuration. The context store is read from `$HOME/.docker`, or from `DOCKER_CONFIG` when you grant it. A granted `DOCKER_HOST` wins over it. It does not move `deploy`, because `-H` wins. |
| `SSH_AUTH_SOCK` | `DOCKER_HOST`, the `endpoint` of `setup-buildx` (an address or a Docker context name), or the Docker context in use reaches the daemon over `ssh://` and the key is in an SSH agent. |
| `MOONLIT_DOCKER_BUILDX_BUILDER` | `build-and-push` should fall back to this builder name. |

Deploy side (`deploy`):

| Variable | Grant it when |
| --- | --- |
| `SSH_AUTH_SOCK` | `host` is an `ssh://` address and the key is in an SSH agent. |
| `DOCKER_TLS_VERIFY`, `DOCKER_CERT_PATH` | `host` is a TLS address. |
| `DOCKER_CONFIG` | the target needs a client configuration outside `$HOME/.docker`. |
| each key of `environment` | always: every key is set on `docker compose`, which uses it to fill in the compose file's `${VAR}` references. |

Example for a deploy over SSH that fills in `${TAG}`:

```yaml
plugins:
  - name: docker
    url: "oci://registry.moonlit.rs/wolfware/docker:0.1.0"
    permissions:
      exec: ["docker"]
      env: ["SSH_AUTH_SOCK", "TAG"]
stages:
  release:
    - name: deploy
      run: docker.deploy
      config:
        image: img
        host: ssh://deploy@example.com
        composeFile: compose.yml
        environment:
          TAG: v1.2.0
```

## Build

    cargo build -p moonlit-plugin-docker --target wasm32-wasip2 --release

Requires: `rustup target add wasm32-wasip2`. Verify with
`moonlit plugin inspect target/wasm32-wasip2/release/docker.wasm`.

## Design notes

- **Randomness** — where a value must be generated (the default buildx builder name in
  `setup-buildx`), it comes from the SDK's `ctx.random().uuid()`, which is itself backed
  by `Host::random_bytes`. A wasm component has no OS entropy source of its own, so all
  randomness is routed through the host.
- **Shared state** — `DockerShared.builder` is a `Shared<Option<String>>` set by
  `setup-buildx` (when `setBuilderVariable` is true) and read by `build-and-push`.
  `build-and-push` resolves the builder name in priority order: explicit `builder`
  config, then shared state, then the `MOONLIT_DOCKER_BUILDX_BUILDER` environment
  variable — first non-blank value wins.
- **Login password via stdin** — `login` never puts the password on the argv. It is
  piped in via `--password-stdin`, so it does not appear in the host process listing
  (`/proc/<pid>/cmdline`). Both `username` and `password` must be non-blank or the
  middleware fails before spawning a process.
- **`build-and-push` fixed argument order** — argv is built in a fixed sequence
  (`--builder`, `--tag`\*, `--file`, `--build-arg`\*, `--label`\*, `--platform`,
  `--no-cache`, `--cache-from`\*, `--cache-to`\*, `--pull`, `--push`/`--load`,
  `<context>`) per MVP_SPEC §11.7, so generated commands are deterministic and
  testable byte-for-byte. `push` defaults to `true` (`--push`); setting it to `false`
  switches to `--load`. `labels` is a `BTreeMap`, so `--label` flags are always emitted
  in sorted key order regardless of input order.
- **`deploy` is compose-only; swarm is a stub** — `service` being set is treated as a
  swarm deployment and fails immediately with `"Swarm deploys are not supported yet."`
  before any process is spawned; only the `docker compose` path is implemented for MVP.
  `host` is passed as `docker -H <host> compose ...`, not through `DOCKER_HOST`.
  `environment` entries are exported as process environment variables on the spawned
  `docker compose` command, so they are visible to the compose file's variable
  substitution; each key needs a `permissions.env` grant, and a `DOCKER_HOST` key is
  refused. `image` is accepted in
  `DeployInput` but is inert in MVP — it is not referenced by `execute`; matching
  images to services is left to the compose file itself.
