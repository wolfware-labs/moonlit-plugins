# moonlit-plugin-gitlab — Moonlit first-party gitlab plugin

Three middlewares — `related-items`, `create-release`, `write-variables` — built
to a `wasm32-wasip2` component over the GitLab REST API v4.

## Use

```yaml
plugins:
  - name: gitlab
    url: "oci://registry.moonlit.rs/wolfware/gitlab:0.1.0"
    config:
      token: $(GITLAB_TOKEN)
    permissions:
      network: ["gitlab.com"]
      exec: ["git"]
      filesystem: read-write
```

`related-items` and `create-release` run `git remote get-url origin`; `write-variables` appends to a file in the working directory (`filesystem: read-write`). For a self-hosted instance, add its host to `network`.

Released independently; see the [releases](https://github.com/wolfware-labs/moonlit-plugins/releases?q=gitlab-v) for versions.

## Build

    cargo build -p moonlit-plugin-gitlab --target wasm32-wasip2 --release

Requires: `rustup target add wasm32-wasip2`. Verify with
`moonlit plugin inspect target/wasm32-wasip2/release/gitlab.wasm`.

## `related-items`

Finds the merged merge requests whose merge or squash commit is in `commits`, and the issues they close.

| Input | Type | Description |
| --- | --- | --- |
| `commits` | `{sha, date}`[] | Commits to look up, such as the `details` output of `git.commits`. `date`, the author date in RFC 3339, is optional. |
| `includeMergeRequests` | bool | Include the merge requests. Defaults to true. `includePullRequests` is an alias. |
| `includeIssues` | bool | Include the issues those merge requests close. Defaults to true. |

When every commit has a valid RFC 3339 date, the step lists only merge requests updated
since a day before the oldest date. `git.commits` publishes the author date, so a commit
written long before its merge makes the listing longer. A date more than a day later than
the merge can leave the merge request out.

The step fails when the listing needs more than 50 pages of 100 merge requests, or when
issues are included and more than 500 merge requests match. If that happens, pass fewer
commits, each with its `date`, or turn a lookup off. Set `includeIssues: false` for the
issues or `includeMergeRequests: false` for both.

For each merge request, the step takes the first 50 issues that GitLab lists and warns
when there are more. GitLab lists only the issues that the token can see. Any error in a
lookup fails the step.

The pages are read one after the other while the project is in use. If a merge request is
deleted between two reads, another one can be missing from the result.

When listing merge requests, the step follows a next page link only when it is another
page of the same listing, at the address built from `baseUrl`. The step fails on any
other next page link. On a self-hosted GitLab, set `baseUrl` in the plugin's `config` to
the external URL that GitLab is configured with.

The step publishes `mrs`, `prs` (the same list), and `issues`. A list with nothing in it is published empty.

## `create-release`

Creates a GitLab release, then comments on related merge requests and issues. Supply
a nonblank `body` or at least one category in `changelog`.

| Input | Type | Description |
| --- | --- | --- |
| `name` | string, required | Release name. |
| `tag` | string, required | Git tag the release points at. |
| `label` | string | Label to add to each related merge request and issue. |
| `body` | string | Release description in Markdown. Overrides the rendered changelog. |
| `changelog` | category[] | Categories to render as the description when `body` is blank or missing. |
| `draft` | bool | GitLab does not support draft releases. The step logs a warning and ignores this flag when true. Defaults to false. |
| `prerelease` | bool | Append ` (pre-release)` to the name. Defaults to false. |
| `mergeRequests` | `{iid}`[] | Merge requests to comment on and label. `pullRequests` is an alias. |
| `issues` | `{iid}`[] | Issues to comment on and label. |

In both lists, `iid` is the number within the project. `number` is an alias for `iid`.

One run comments on and labels at most 100 items, `mergeRequests` first and then `issues`. The step warns
about the rest, and the release is published either way. A comment or label that GitLab refuses is logged and
does not fail the step.

The step publishes `name` and `url`.
