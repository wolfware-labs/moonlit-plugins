# moonlit-plugin-nodejs — Moonlit first-party nodejs plugin

Six middlewares — `install`, `run-script`, `build`, `pack`, `push`, `test` — built to a
`wasm32-wasip2` component. Shells out to the `npm` CLI. See [Use](#use) for the permissions to grant.

## Use

```yaml
plugins:
  - name: nodejs
    url: "oci://registry.moonlit.rs/wolfware/nodejs:0.1.0"
    config:
      token: $(NPM_TOKEN)
    permissions:
      exec: ["npm"]
      filesystem: read-write
```

See [Environment](#environment) for the variables an install or a build can need.

`pack` writes a tarball and `push` writes a scoped `.npmrc` (removed afterwards) under the working directory, hence `filesystem: read-write`.

Released independently; see the [releases](https://github.com/wolfware-labs/moonlit-plugins/releases?q=nodejs-v) for versions.

## Environment

Moonlit 5 starts `npm` with a cleared environment: a small baseline (on Unix: `PATH`, `HOME`, `TMPDIR`, `LANG`, `TZ`, `USER`, `LOGNAME`, `LC_*`) plus the host variables whose names `permissions.env` lists. Grant the narrowest names you need, not wide patterns: a grant also lets the plugin itself read the variable.

A program the plugin runs is a native process with the user's own access. The plugin's filesystem and network permissions do not limit it, so grant `exec` only to programs you trust with that.

The `directory` input of `install`, `run-script`, `build`, `pack` and `test` must stay inside the working directory; Moonlit 5 refuses a program started anywhere else.

`push` sets no variable: its token goes in through a `--userconfig` file, not the environment. Grant a name only when your npm setup reads it. A project `.npmrc` takes precedence over that file, so when it sets the same registry's token from `${NAME}`, `push` needs `NAME` granted too:

| Variable | Grant it when |
| --- | --- |
| `NPM_TOKEN` | a `.npmrc` in the project interpolates `${NPM_TOKEN}`. Any other `${NAME}` in an `.npmrc` needs `NAME` granted too. |
| `NODE_AUTH_TOKEN`, `NPM_CONFIG_USERCONFIG` | `actions/setup-node` wrote the registry login: it writes an `.npmrc` that reads `${NODE_AUTH_TOKEN}` and points `NPM_CONFIG_USERCONFIG` at it. |
| `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY` | the network needs a proxy. npm also reads their lower-case forms (`http_proxy`, `https_proxy`, `no_proxy`); a grant matches the exact name, so grant the spelling your host sets. |

A granted variable reaches every npm command this plugin entry runs, including the install scripts of your dependencies. Grant a token that can only read packages, and give `push` its publish token through the `token` input (`config: token: $(NPM_TOKEN)`), which reaches npm only through the `--userconfig` file. A token line for the same registry in a project `.npmrc` overrides the `token` input, so with such a line either grant the variable it names or remove the line.

Example for a private registry with a token in `.npmrc`:

```yaml
    permissions:
      exec: ["npm"]
      filesystem: read-write
      env: ["NPM_TOKEN"]
```

## Build

    cargo build -p moonlit-plugin-nodejs --target wasm32-wasip2 --release

Requires: `rustup target add wasm32-wasip2`. Verify with
`moonlit plugin inspect target/wasm32-wasip2/release/nodejs.wasm`.

## Design notes

- **npm only** — the `packageManager` field (yarn/pnpm) is not consulted (MVP scope).
- **`package.json` pre-flight** — `install`/`run-script`/`build`/`pack`/`test` fail with
  `package.json not found in directory: <dir>` before invoking npm, giving a branded
  message and a deterministic offline failure path.
- **`pack` output** — the tarball is written to `.moonlit/npm-pack/` under the middleware
  `directory` (wiped per run), or an explicit `destination` (created if missing, not
  wiped). The emitted `packagePath` is **working-dir-relative** so it chains into `push`.
  A wasm component has no clock and can only read files inside its preopen, so the
  spec's `<tmp>/npm-packs/<name>/<timestamp>/` default is replaced by this scheme.
  `destination` is interpreted as a working-dir-relative path; an absolute path is out
  of contract under the wasm filesystem sandbox.
- **`push` auth** — the token is written to a scoped `.npmrc` under `.moonlit/npm-push/`
  (wiped per run) and passed via `--userconfig`; it never appears on the argv, so it is
  not visible in the host process listing (`/proc/<pid>/cmdline`). A blank token (local
  and plugin config) fails fast with a branded message. Non-zero exits classify to
  `Version already published.` (`EPUBLISHCONFLICT` / cannot-publish-over) or an
  authentication error (`401 (`/`403 (`, `E401`, `ENEEDAUTH`, unauthorized/forbidden);
  everything else is a generic exit-code failure. The `.npmrc` is removed immediately after
  the publish attempt (success or failure), so the token does not linger in the working tree.
  On a native/Unix run it is created owner-only (`0o600`); on the `wasm32-wasip2` artifact,
  WASI has no Unix mode bits, so the file's permissions are set by the **host** — operators
  on shared machines should run the engine with a restrictive `umask` and keep
  `.moonlit/npm-push/` unreadable to other users for the duration of a publish.
- **`test`** implements the spec's optional test stretch, mirroring `dotnet.test`.
