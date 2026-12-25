//! GitHub owner/repo, derived once per run from the `origin` remote and cached.

use moonlit_pdk::prelude::*;
use regex::Regex;

#[derive(Clone)]
pub struct GithubContext {
    pub owner: String,
    pub repo: String,
}

impl GithubContext {
    pub fn commit_url_prefix(&self) -> String {
        format!("https://github.com/{}/{}/commit/", self.owner, self.repo)
    }
}

/// Plugin-wide shared state (one instance per pipeline run).
#[derive(Default)]
pub struct GithubShared {
    pub context: Shared<Option<GithubContext>>,
}

/// Resolve owner/repo, caching the result for the run. Shells `git remote
/// get-url origin` (no user-controlled positional → no injection surface) and
/// parses the GitHub URL.
pub fn resolve_context<T>(ctx: &Context) -> Result<GithubContext, MiddlewareResult<T>> {
    if let Some(c) = ctx.state::<GithubShared>().context.get() {
        return Ok(c);
    }
    let url = match ctx
        .command("git")
        .cwd(ctx.working_dir())
        .arg("remote")
        .arg("get-url")
        .arg("origin")
        .run()
    {
        Ok(o) if o.success() => o.stdout().trim().to_string(),
        _ => return Err(MiddlewareResult::failure("Remote 'origin' not found.")),
    };
    // The whole URL must have one of these forms, so `github.com` counts only
    // where git reads the host. Anything else is refused.
    let re = Regex::new(
        r"(?x)^(?:
            https?://(?:(?:[A-Za-z0-9._~!$&'()*+,;=:-]|%[0-9A-Fa-f]{2})*@)?github\.com/
          | ssh://(?:(?:[A-Za-z0-9._~!$&'()*+,;=:-]|%[0-9A-Fa-f]{2})*@)?(?:ssh\.)?github\.com(?::[0-9]+)?/
          | (?:[A-Za-z0-9._-]+@)?github\.com:
        )
        (?P<owner>[A-Za-z0-9_-]+)/(?P<repo>[A-Za-z0-9._-]+?)(?:\.git)?/?$",
    )
    .unwrap();
    let caps = match re.captures(&url) {
        Some(c) if !matches!(&c["repo"], "." | ".." | ".git") => c,
        _ => return Err(MiddlewareResult::failure("Not a valid GitHub URL.")),
    };
    let context = GithubContext {
        owner: caps["owner"].to_string(),
        repo: caps["repo"].to_string(),
    };
    ctx.state::<GithubShared>()
        .context
        .set(Some(context.clone()));
    Ok(context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlit_pdk::process::{OutputChunk, StdioStream};
    use moonlit_pdk::testing::MockHost;

    fn out(text: &str) -> OutputChunk {
        OutputChunk {
            stream: StdioStream::Stdout,
            text: text.to_string(),
        }
    }

    #[test]
    fn parses_https_url() {
        let host = MockHost::new()
            .with_process_result(0, vec![out("https://github.com/octo/Hello-World.git")]);
        let shared = GithubShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let c = resolve_context::<NoOutput>(&ctx).unwrap_or_else(|_| panic!("must resolve"));
        assert_eq!(c.owner, "octo");
        assert_eq!(c.repo, "Hello-World");
        assert_eq!(
            c.commit_url_prefix(),
            "https://github.com/octo/Hello-World/commit/"
        );
        let cmds = host.recorded_commands();
        assert_eq!(cmds[0].program, "git");
        assert_eq!(cmds[0].cwd.as_deref(), Some("/repo"));
        assert_eq!(cmds[0].args, vec!["remote", "get-url", "origin"]);
    }

    #[test]
    fn parses_ssh_url() {
        let host = MockHost::new().with_process_result(0, vec![out("git@github.com:me/repo.git")]);
        let shared = GithubShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let c = resolve_context::<NoOutput>(&ctx).unwrap_or_else(|_| panic!("must resolve"));
        assert_eq!(c.owner, "me");
        assert_eq!(c.repo, "repo");
    }

    #[test]
    fn non_github_url_fails_with_exact_message() {
        let host =
            MockHost::new().with_process_result(0, vec![out("https://gitlab.com/me/repo.git")]);
        let shared = GithubShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let msg = match resolve_context::<NoOutput>(&ctx) {
            Ok(_) => panic!("gitlab url must fail"),
            Err(f) => f.error_message().unwrap().to_string(),
        };
        assert_eq!(msg, "Not a valid GitHub URL.");
    }

    #[test]
    fn missing_origin_fails_with_exact_message() {
        let host = MockHost::new().with_process_result(128, vec![]);
        let shared = GithubShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let msg = match resolve_context::<NoOutput>(&ctx) {
            Ok(_) => panic!("missing origin must fail"),
            Err(f) => f.error_message().unwrap().to_string(),
        };
        assert_eq!(msg, "Remote 'origin' not found.");
    }

    #[test]
    fn lookalike_host_is_rejected() {
        // The real host appears only as a substring of `evilgithub.com`; the host
        // boundary must reject it rather than derive owner/repo from a foreign host.
        let host =
            MockHost::new().with_process_result(0, vec![out("https://evilgithub.com/me/repo.git")]);
        let shared = GithubShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let msg = match resolve_context::<NoOutput>(&ctx) {
            Ok(_) => panic!("look-alike host must fail"),
            Err(f) => f.error_message().unwrap().to_string(),
        };
        assert_eq!(msg, "Not a valid GitHub URL.");
    }

    #[test]
    fn result_is_cached_git_runs_once() {
        // Only ONE process result enqueued: a second git call would return the
        // MockHost "no process result configured" error, so a cache miss fails.
        let host = MockHost::new().with_process_result(0, vec![out("https://github.com/o/r.git")]);
        let shared = GithubShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let a = resolve_context::<NoOutput>(&ctx).unwrap_or_else(|_| panic!("first resolve"));
        let b = resolve_context::<NoOutput>(&ctx).unwrap_or_else(|_| panic!("cached resolve"));
        assert_eq!(a.owner, b.owner);
        assert_eq!(
            host.recorded_commands().len(),
            1,
            "git must run exactly once"
        );
    }

    /// The `owner/repo` read from an origin URL, or `None` when it is refused.
    fn resolved(url: &str) -> Option<String> {
        let host = MockHost::new().with_process_result(0, vec![out(url)]);
        let shared = GithubShared::default();
        let ctx = Context::new(&host, "/repo".into(), "s".into()).with_state(&shared);
        let c = resolve_context::<NoOutput>(&ctx).ok()?;
        Some(format!("{}/{}", c.owner, c.repo))
    }

    #[test]
    fn repository_name_keeps_its_dots() {
        for (url, name) in [
            ("https://github.com/o/socket.io.git", "o/socket.io"),
            ("https://github.com/o/socket.io", "o/socket.io"),
            ("git@github.com:o/socket.io.git", "o/socket.io"),
            ("https://github.com/o/.github.git", "o/.github"),
            ("https://github.com/o/o.github.io", "o/o.github.io"),
        ] {
            assert_eq!(resolved(url).as_deref(), Some(name), "{url}");
        }
    }

    #[test]
    fn only_a_literal_git_suffix_is_cut() {
        assert_eq!(
            resolved("https://github.com/o/go-git").as_deref(),
            Some("o/go-git")
        );
    }

    #[test]
    fn one_trailing_slash_is_not_part_of_the_name() {
        for url in ["https://github.com/o/r/", "https://github.com/o/r.git/"] {
            assert_eq!(resolved(url).as_deref(), Some("o/r"), "{url}");
        }
    }

    #[test]
    fn url_without_exactly_owner_and_repo_is_rejected() {
        for url in [
            "https://github.com/o",
            "https://github.com/o/",
            "https://github.com/o/r/tree/main",
            "https://github.com/o/r//",
        ] {
            assert_eq!(resolved(url), None, "{url}");
        }
    }

    /// The URLs of `urls` that are read as a repository, with what was read.
    fn accepted<'a>(urls: &[&'a str]) -> Vec<(&'a str, String)> {
        urls.iter()
            .filter_map(|url| resolved(url).map(|name| (*url, name)))
            .collect()
    }

    #[test]
    fn every_listed_url_form_is_read() {
        let wrong: Vec<_> = [
            "https://github.com/o/r",
            "https://github.com/o/r.git",
            "http://github.com/o/r.git",
            "https://@github.com/o/r",
            "https://user@github.com/o/r.git",
            "https://user:@github.com/o/r.git",
            "https://user:p%40ss@github.com/o/r.git",
            "http://%aF@github.com/o/r.git",
            "ssh://github.com/o/r.git",
            "ssh://@github.com/o/r.git",
            "ssh://git:@github.com/o/r.git",
            "ssh://git%4A%2f@github.com/o/r.git",
            "ssh://git@github.com/o/r.git",
            "ssh://git@github.com:22/o/r.git",
            "ssh://git@ssh.github.com:443/o/r.git",
            "github.com:o/r.git",
            "git@github.com:o/r.git",
            "org-1234@github.com:o/r.git",
        ]
        .into_iter()
        .filter(|url| resolved(url).as_deref() != Some("o/r"))
        .collect();
        assert!(wrong.is_empty(), "{wrong:?}");
        assert_eq!(
            resolved("https://github.com/my-org_corp/r_1.x-y").as_deref(),
            Some("my-org_corp/r_1.x-y")
        );
    }

    #[test]
    fn github_com_outside_the_host_is_refused() {
        let read = accepted(&[
            // in the path, the query or the fragment
            "https://example.com/github.com/o/r.git",
            "https://example.com/https://github.com/o/r.git",
            "https://example.com/x@github.com/o/r.git",
            "https://example.com/?u=/github.com/o/r",
            "https://example.com/#/github.com/o/r",
            "https://example.com?@github.com/o/r",
            "https://example.com#@github.com/o/r",
            "https://example.com\\@github.com/o/r",
            "ssh://git@example.com/github.com/o/r.git",
            "ssh://git@example.com/x@github.com/o/r.git",
            "git@example.com:github.com/o/r.git",
            "git@example.com:x@github.com:o/r.git",
            // in the user part
            "https://github.com@example.com/o/r.git",
            "https://github.com:x@example.com/r.git",
            "ssh://github.com@example.com/o/r.git",
            "ssh://git@github.com:22@example.com/o/r.git",
            "github.com@example.com:o/r.git",
            // a host that only looks like it
            "https://evilgithub.com/o/r.git",
            "https://github.com.example.com/o/r.git",
            "https://githubXcom/o/r.git",
            "ssh://git@githubXcom/o/r.git",
            "ssh://git@sshXgithub.com/o/r.git",
            "git@githubXcom:o/r.git",
            "git@github.com.example.com:o/r.git",
            "https://ssh.github.com/o/r.git",
        ]);
        assert!(read.is_empty(), "{read:?}");
    }

    #[test]
    fn unlisted_url_form_is_refused() {
        let read = accepted(&[
            "/srv/github.com/o/r.git",
            "../github.com/o/r",
            "file:///srv/github.com/o/r.git",
            "github.com/o/r",
            "git@github.com/o/r.git",
            "git://github.com/o/r.git",
            "git+ssh://git@github.com/o/r.git",
            "ssh+git://git@github.com/o/r.git",
            "ftp://github.com/o/r.git",
            "HTTPS://github.com/o/r.git",
            "https://github.com:o/r.git",
            "https://github.com:443/r.git",
            "https://github.com:443/o/r.git",
            "ssh://git@github.com:o/r.git",
            "ssh://git@github.com:22/r.git",
            "ssh://git@github.com:x/o/r.git",
            "https://me@example.com@github.com/o/r.git",
            "https://user:p^ss@github.com/o/r.git",
            "https://user:%ZZ@github.com/o/r.git",
            "https://user:%@github.com/o/r.git",
            "https://user:%4@github.com/o/r.git",
            "https://user:%4G@github.com/o/r.git",
            "ssh://git%G4@github.com/o/r.git",
            "ssh://git%@github.com/o/r.git",
            "ssh://git%4@github.com/o/r.git",
            "ssh://git%4G@github.com/o/r.git",
        ]);
        assert!(read.is_empty(), "{read:?}");
    }

    #[test]
    fn text_that_is_not_a_repository_name_is_refused() {
        let read = accepted(&[
            "https://github.com/a.b/r",
            "https://github.com/o/r?x=1",
            "https://github.com/o/repo#x",
            "https://github.com/o/r%2Fx",
            "https://github.com/o/r x",
            "https://github.com/o/r\nx",
            "https://github.com/o/.",
            "https://github.com/o/..",
            "https://github.com/o/.git",
        ]);
        assert!(read.is_empty(), "{read:?}");
    }
}
