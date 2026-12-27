# moonlit-plugin-github — Moonlit first-party github plugin

Four middlewares — `related-items`, `create-release`, `commit-files`, `write-variables` — built
to a `wasm32-wasip2` component over the GitHub REST API.

## Use

```yaml
plugins:
  - name: github
    url: "oci://registry.moonlit.rs/wolfware/github:0.1.0"
    config:
      token: $(GITHUB_TOKEN)
    permissions:
      network: ["api.github.com", "*.github.com"]
      exec: ["git", "sh"]
      env: ["GITHUB_*"]
      filesystem: read-only
```

`create-release`, `commit-files` and `related-items` (when given commits) use the origin URL from `git remote get-url origin`. The plugin caches the result for the run. `commit-files` also runs `git rev-parse HEAD` when `expectedHeadSha` is unset. `write-variables` runs `sh` and reads `$GITHUB_OUTPUT` / `$GITHUB_ENV` (`env: ["GITHUB_*"]`). `commit-files` reads working-tree files (`filesystem: read-only`) and calls the GraphQL API under `api.github.com`.

The origin URL must have one of these forms: `http(s)://[user[:password]@]github.com/owner/repo`, `ssh://[user@]github.com[:port]/owner/repo` or `[user@]github.com:owner/repo`. An `ssh://` URL may also use the host `ssh.github.com`. A `.git` suffix and one trailing slash are optional. Any other form, such as a mirror's URL or a local path, fails with "Not a valid GitHub URL."

Released independently; see the [releases](https://github.com/wolfware-labs/moonlit-plugins/releases?q=github-v) for versions.

## Build

    cargo build -p moonlit-plugin-github --target wasm32-wasip2 --release

Requires: `rustup target add wasm32-wasip2`. Verify with
`moonlit plugin inspect target/wasm32-wasip2/release/github.wasm`.

## `related-items`

Finds the merged pull requests whose merge commit is in `commits`, and the issues they close.

| Input | Type | Description |
| --- | --- | --- |
| `commits` | `{sha, date}`[] | Commits to look up, such as the `details` output of `git.commits`. `date`, the author date in RFC 3339, is optional. |
| `includePullRequests` | bool | Include the pull requests. Defaults to true. |
| `includeIssues` | bool | Include the issues those pull requests close. Defaults to true. |

When every commit has a valid RFC 3339 date, the lookup stops after the first page whose
last pull request was updated more than a day before the oldest date. `git.commits`
publishes the author date, so a commit written long before its merge makes the listing
longer. A date more than a day later than the merge can leave the pull request out.

The step fails when the listing needs more than 50 pages of 100 pull requests, or
when the pull requests link more than 500 issues, counting at most 50 for each one. If
that happens, pass fewer commits, each with its `date`, or turn a lookup off:
`includeIssues: false` for the issues, `includePullRequests: false` for both.

Only three HTTP responses make the step skip an issue with a warning. They are
301 (moved), 404 (not found or inaccessible with the token) and 410 (deleted).
Any other lookup error, including HTTP 403, fails the step.

For each pull request, the step looks up the first 50 distinct issues that it has
not already looked up. It warns about the rest. If a later pull request links
one of those issues, the step can still look it up.

The pages are read one after the other while the repository is in use. A pull request that
changes place in the list between two reads can be missing from the result.

Output: `prs`, `pullRequests` (the same list), `issues`. A list with nothing in it is published empty.

## `create-release`

Creates a GitHub Release, then comments on and labels related PRs/issues.

| Input | Type | Description |
| --- | --- | --- |
| `name` | string, required | Release name/title. |
| `tag` | string, required | Git tag the release points at. |
| `targetCommitish` | string | Commit SHA or branch the tag is created at when it does not exist yet. Defaults to the repository's default branch. Sent as `target_commitish` only when set. |
| `body` | string | Release body markdown. Overrides the rendered changelog. |
| `changelog` | category[] | Structured changelog rendered into the body when `body` is unset. |
| `label` | string | Label added to related PRs/issues. |
| `draft` | bool | Create as a draft. Defaults to false. |
| `prerelease` | bool | Mark as a prerelease. Defaults to false. |
| `pullRequests` | `{number}`[] | Pull requests to comment on and label. |
| `issues` | `{number}`[] | Issues to comment on and label. |

One run comments on and labels at most 100 items, `pullRequests` first and then `issues`. The step warns
about the rest, and the release is published either way. A comment or label that GitHub refuses is logged and
does not fail the step.

Output: `name`, `url`.

## `commit-files`

Commits working-tree files to a branch through GitHub's GraphQL
`createCommitOnBranch` mutation. GitHub signs commits made through the API with
an App token, so they satisfy "require signed commits" with no signing key in CI.

| Input | Type | Description |
| --- | --- | --- |
| `branch` | string, required | Branch to commit to. |
| `message` | string, required | Commit message; the first line is the headline, the rest the body. |
| `files` | string[], required | Repository-relative paths whose working-tree contents are committed. Must not leave the repository. |
| `expectedHeadSha` | string | Commit the branch must still point at. Defaults to the local `HEAD`. |

Output: `sha`, `url` of the new commit.

Permissions: `network: ["api.github.com"]`, `exec: ["git"]`, `filesystem: read-only`.

## `write-variables`

Appends step outputs and environment variables for later steps of the job.

| Input | Type | Description |
| --- | --- | --- |
| `output` | map of strings | Written to `$GITHUB_OUTPUT`. A key starts with a letter or `_` and holds only letters, digits, `_` and `-`. |
| `environment` | map of strings | Written to `$GITHUB_ENV`. A key starts with a letter or `_` and holds only letters, digits and `_`. |

The step fails before it writes anything when a key breaks these rules, when a
single-line value has a carriage return, or when a multi-line value has a line
that holds only `EOF`, with or without whitespace around it.

Permissions: `exec: ["sh"]`, `env: ["GITHUB_*"]`.
