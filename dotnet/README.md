# moonlit-plugin-dotnet — Moonlit first-party dotnet plugin

Four middlewares — `build`, `pack`, `push`, `test` — built to a `wasm32-wasip2`
component. Shells out to the `dotnet` CLI (`exec` permission `["dotnet"]`, filesystem =
working directory).

## Use

```yaml
plugins:
  - name: dotnet
    url: "oci://registry.moonlit.rs/wolfware/dotnet:0.1.0"
    config:
      nugetApiKey: $(NUGET_API_KEY)
    permissions:
      exec: ["dotnet"]
      env: ["NUGET_API_KEY"]
      filesystem: read-write
```

`pack` and `test` write into a `.moonlit/` directory under the working directory, hence `filesystem: read-write`.

`push` needs .NET SDK 10.0.300 or later and the `NUGET_API_KEY` grant. See [Environment](#environment).

Released independently; see the [releases](https://github.com/wolfware-labs/moonlit-plugins/releases?q=dotnet-v) for versions.

## Environment

Moonlit 5 starts `dotnet` with a cleared environment: a small baseline (on Unix: `PATH`, `HOME`, `TMPDIR`, `LANG`, `TZ`, `USER`, `LOGNAME`, `LC_*`) plus the host variables whose names `permissions.env` lists. The plugin may set a variable on `dotnet` only when `permissions.env` covers its name; otherwise the whole command is refused. Grant the narrowest names you need, not wide patterns: a grant also lets the plugin itself read the variable.

A program the plugin runs is a native process with the user's own access. The plugin's filesystem and network permissions do not limit it, so grant `exec` only to programs you trust with that.

| Variable | Grant it when |
| --- | --- |
| `NUGET_API_KEY` | the pipeline uses `push`, which sets it on `dotnet` to the `apiKey` input or the configured key. |
| the proxy variables your host sets, such as `HTTPS_PROXY`, `https_proxy` or `NO_PROXY` | restore or `push` needs a proxy. Names match case, so grant each one exactly as your host spells it. |
| `NuGetPackageSourceCredentials_<name>`, or any `NAME` a `nuget.config` reads as `%NAME%` | a private feed takes its credentials from the environment. |

A credential you grant, including a proxy URL that holds a user name and password, reaches every `dotnet` command this plugin entry runs, project code included. Give it the least access the pipeline needs: read-only, unless `push` itself uses it.

Moonlit fills `$(NUGET_API_KEY)` in the example above from the host variable `MOONLIT_NUGET_API_KEY`, or from `NUGET_API_KEY` in the `.env` file of the working directory. Do not also set a plain `NUGET_API_KEY` on the host: the grant would pass it to every `dotnet` command this plugin entry runs, including the project code that `build`, `pack` and `test` run.

## Build

    cargo build -p moonlit-plugin-dotnet --target wasm32-wasip2 --release

Requires: `rustup target add wasm32-wasip2`. Verify with
`moonlit plugin inspect target/wasm32-wasip2/release/dotnet.wasm`.

## Design notes

- **Output directories** are working-dir subdirs — `.moonlit/dotnet/<slug>/` (pack) and
  `.moonlit/dotnet-test/<slug>/` (test), wiped per run. A wasm component can only read
  back files inside its preopen and has no clock, so outputs go to a stable working-dir
  subdir rather than a host temp path. `<slug>` is the project's relative path minus its
  extension with separators flattened to `_` (e.g. `src/Api/Api.csproj` → `src_Api_Api`),
  so same-named projects in different directories don't share — and wipe — one output dir.
- **`packagePath`** is working-dir-relative and chains into `push`, which resolves it
  against the same working dir.
- **`push`** uses `dotnet nuget push` with `--timeout 30`, `--force-english-output` and no `--skip-duplicate`.
  Errors collapse to three arms: a key the SDK did not read, auth (the `401 (`/`403 (` status form, or
  `Unauthorized`/`Forbidden`) → the frozen authentication message; otherwise a generic
  exit-code failure (the CLI exposes only exit code + text).
  The API key goes to `dotnet` in the `NUGET_API_KEY` variable, never on the command
  line, so it does not appear in the host process listing (`/proc/<pid>/cmdline`). SDKs
  before 10.0.300 ignore the variable and push without this key; when the feed refuses
  the push, the step fails and names the version it needs.
- **nupkg scan is sorted** for deterministic package selection.
- **`test`** outputs `passed`/`failed`/`skipped`/`total`; `skipped = total − executed`
  from the TRX `<Counters>` element.
