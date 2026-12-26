# moonlit-plugin-git — Moonlit first-party git plugin

Five middlewares — `repo-context`, `latest-tag`, `commits`, `tag`, `push` — built
to a `wasm32-wasip2` component that shells out to the `git` CLI.

## Use

```yaml
plugins:
  - name: git
    url: "oci://registry.moonlit.rs/wolfware/git:0.1.0"
    permissions:
      exec: ["git"]
```

The plugin spawns only `git`. See [Environment](#environment) for the variables a push, a tag or a commit identity can need.

Released independently; see the [releases](https://github.com/wolfware-labs/moonlit-plugins/releases?q=git-v) for versions.

## Environment

Moonlit 5 starts `git` with a cleared environment: a small baseline (on Unix: `PATH`, `HOME`, `TMPDIR`, `LANG`, `TZ`, `USER`, `LOGNAME`, `LC_*`) plus the host variables whose names `permissions.env` lists. Git still reads `$HOME/.gitconfig`, so settings kept there need no grant. Grant the narrowest names you need, not wide patterns: a grant also lets the plugin itself read the variable.

A program the plugin runs is a native process with the user's own access. The plugin's filesystem and network permissions do not limit it, so grant `exec` only to programs you trust with that.

| Variable | Grant it when |
| --- | --- |
| `SSH_AUTH_SOCK` | `push` uses an SSH remote and the key is in an SSH agent, or `tag` signs with an SSH key held by the agent. |
| `GIT_ASKPASS` | `push` over HTTPS gets its password from an askpass program. |
| `GIT_SSH_COMMAND` | `push` must use a specific `ssh` command. |
| `GIT_COMMITTER_NAME`, `GIT_COMMITTER_EMAIL` | the identity comes from the environment, not from git config (`tag` needs one to create an annotated or signed tag). |
| `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_<n>`, `GIT_CONFIG_VALUE_<n>` | the CI passes git settings through the environment. List every numbered name you use. |
| `GNUPGHOME` | `tag` signs with GnuPG and the key ring is not under `$HOME/.gnupg`. |
| `GH_TOKEN` or `GITHUB_TOKEN` | a `gh` credential helper supplies the HTTPS password. `gh` reads either name; grant the one your CI sets. |
| `https_proxy` (or `HTTPS_PROXY`), `http_proxy`, `all_proxy` (or `ALL_PROXY`), `no_proxy` (or `NO_PROXY`), `GIT_SSL_CAINFO` | the network needs a proxy, or a certificate authority file that git does not find on its own. Git picks the proxy variable by the remote's scheme: `https_proxy` for `https://` remotes, `http_proxy` (lower case only) for `http://` ones. `all_proxy` is the fallback for both, and `no_proxy` lists hosts that bypass the proxy. Grant only the names your network uses. |

Example for a CI that pushes over SSH with an agent:

```yaml
    permissions:
      exec: ["git"]
      env: ["SSH_AUTH_SOCK"]
```

## Build

    cargo build -p moonlit-plugin-git --target wasm32-wasip2 --release

Requires: `rustup target add wasm32-wasip2`. Verify with
`moonlit plugin inspect target/wasm32-wasip2/release/git.wasm`.

## Middlewares

| Middleware | Purpose |
| --- | --- |
| `repo-context` | Current branch and the `origin` remote URL. |
| `latest-tag` | Newest tag matching a pattern; stores its commit SHA for `commits`. |
| `commits` | Commits in a range, newest first. |
| `tag` | Create a lightweight or annotated tag. |
| `push` | Push the current branch, and optionally tags, to a remote. |

Every middleware fails when the working directory is not inside a git repository.

## `repo-context`

Reports the current branch and the `origin` remote URL. Takes no input.

Output: `branch`, `remoteUrl`.

## `latest-tag`

Finds the newest tag matching a pattern and remembers its commit SHA so a later `commits` step can start after it.

A step that looks for a tag and finds none, or fails while looking, clears the SHA an earlier `latest-tag` step stored. A later `commits` step with no boundary of its own then lists the whole history up to `until`.

| Input | Type | Description |
| --- | --- | --- |
| `prefix` | string | Plain text a tag must start with, in any case, stripped from `name` (e.g. `v`). |
| `suffix` | string | Plain text a tag must end with, in any case, stripped from `name`. |
| `pattern` | string | Regex the tag core (between prefix and suffix) must match. Defaults to a semver `X.Y.Z` pattern. |

Output: `name`, `fullName`, `commitSha`. All three are empty strings, with a warning, when no tag matched. `calculate-version` in the semantic-release plugin reads an empty `baseVersion` as no base version and starts from `initialVersion`.

## `commits`

Lists commits in a range.

| Input | Type | Description |
| --- | --- | --- |
| `sinceSha` | string | Commit SHA to start after (exclusive). Takes precedence over `since` and the shared context. |
| `useSharedContext` | bool | When no explicit boundary is set, start after the tag found by the `latest-tag` step. Defaults to true. |
| `since` | string | Git revision to start after (exclusive), resolved to a commit (e.g. a tag or branch name). |
| `until` | string | Git revision to stop at (inclusive). Defaults to `HEAD`. |

Output: `details` (newest first; each `sha`, `author`, `email`, `date`, `message`) and `count`.

## `tag`

Creates a tag. An existing tag of the same name is left alone with a warning.

| Input | Type | Description |
| --- | --- | --- |
| `tagName` | string, required | Name of the tag to create (e.g. `v1.2.0`). |
| `message` | string | Annotation message. When set, creates an annotated tag instead of a lightweight one. Defaults to the tag name when Git signs every tag. |

Without a `message`, the tag is lightweight and has no signature. If `tag.gpgSign` is true in your Git config, the step creates a signed tag instead, with the tag name as its message. A tag with a `message` is signed under the same setting. Lines of a `message` that start with `#` are kept.

The step fails with Git's own error when Git cannot create or sign the tag.

No output.

## `push`

Pushes the current branch, then optionally the tags.

| Input | Type | Description |
| --- | --- | --- |
| `remote` | string | Name of the remote to push to. Defaults to `origin`. |
| `pushTags` | bool | Also push tags after the branch. Defaults to true. |

No output.
