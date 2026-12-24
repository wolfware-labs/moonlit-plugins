//! Thin GitHub REST client over `ctx.http()`: canonical headers, Link-header
//! pagination, and status→error mapping.

use moonlit_pdk::http::{Request, Response};
use moonlit_pdk::prelude::*;
use serde_json::Value;

const BASE: &str = "https://api.github.com";

/// Most pages one listing may span; at 100 items a page, 5,000 items.
const MAX_PAGES: usize = 50;

fn auth<'a>(req: Request<'a>, token: &str) -> Request<'a> {
    req.bearer(token)
        .header("User-Agent", "moonlit")
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
}

fn check_status(resp: &Response) -> Result<(), String> {
    if resp.is_success() {
        return Ok(());
    }
    let status = resp.status();
    if status == 401 || status == 403 {
        return Err(format!(
            "GitHub authentication failed (HTTP {status}). Check the configured token."
        ));
    }
    let body = resp.text().unwrap_or_default();
    Err(format!("GitHub API request failed (HTTP {status}): {body}"))
}

/// The `rel="next"` URL from a `Link` header, if present. The server chooses it
/// and the next request carries the token, so a URL that is not under `BASE`, or
/// an entry that cannot be read, is an error and never the end of the listing.
fn next_link(resp: &Response) -> Result<Option<String>, String> {
    let entry = resp.header("link").and_then(|link| {
        link.split(',')
            .map(str::trim)
            .find(|entry| entry.contains("rel=\"next\""))
    });
    let Some(entry) = entry else {
        return Ok(None);
    };
    let url = entry
        .strip_prefix('<')
        .and_then(|rest| rest.split_once('>'))
        .map(|(url, _)| url);
    match url {
        Some(url)
            if url
                .strip_prefix(BASE)
                .is_some_and(|path| path.starts_with('/')) =>
        {
            Ok(Some(url.to_string()))
        }
        _ => Err(format!(
            "GitHub API returned a next page link that is not under {BASE}: '{}'",
            entry.escape_debug()
        )),
    }
}

/// GET `path` (relative to the API base), following pagination. Accumulates
/// each page's JSON array. The listing fails if it needs more than `MAX_PAGES` pages.
/// The error names the inputs of `related-items`, the only caller.
/// `is_last` sees each page; when it returns true, that page is kept and no further
/// page is requested.
pub fn get_paginated(
    ctx: &Context,
    token: &str,
    path: &str,
    is_last: impl Fn(&[Value]) -> bool,
) -> Result<Vec<Value>, String> {
    let sep = if path.contains('?') { '&' } else { '?' };
    let mut url = format!("{BASE}{path}{sep}per_page=100");
    let mut out = Vec::new();
    for _ in 0..MAX_PAGES {
        let resp = auth(ctx.http().get(url.as_str()), token).send()?;
        check_status(&resp)?;
        let page: Vec<Value> = resp.json()?;
        let done = is_last(&page);
        out.extend(page);
        if done {
            return Ok(out);
        }
        match next_link(&resp)? {
            Some(next) => url = next,
            None => return Ok(out),
        }
    }
    Err(format!(
        "GitHub API listing '{path}' has more than {MAX_PAGES} pages. \
         Pass fewer commits to related-items, or set includePullRequests to false."
    ))
}

/// POST `body` to `path` (relative to the API base).
pub fn post_json(ctx: &Context, token: &str, path: &str, body: &Value) -> Result<Response, String> {
    let url = format!("{BASE}{path}");
    let resp = auth(ctx.http().post(url.as_str()), token)
        .json(body)
        .send()?;
    check_status(&resp)?;
    Ok(resp)
}

/// GET a single JSON object (not paginated). `None` when GitHub has nothing to return
/// at `path`: not found (404), deleted (410) or moved elsewhere (301).
pub fn get_json(ctx: &Context, token: &str, path: &str) -> Result<Option<Value>, String> {
    let resp = auth(ctx.http().get(format!("{BASE}{path}")), token).send()?;
    if matches!(resp.status(), 301 | 404 | 410) {
        return Ok(None);
    }
    check_status(&resp)?;
    resp.json::<Value>().map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlit_pdk::testing::MockHost;

    #[test]
    fn get_attaches_canonical_headers_and_per_page() {
        let host = MockHost::new().with_http_response(200, b"[]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let _ = get_paginated(&ctx, "tok", "/repos/o/r/pulls?state=all", |_| false).unwrap();
        let reqs = host.recorded_requests();
        assert_eq!(reqs[0].authority, "api.github.com");
        assert_eq!(
            reqs[0].path_with_query,
            "/repos/o/r/pulls?state=all&per_page=100"
        );
        let has = |k: &str, v: &str| {
            reqs[0]
                .headers
                .iter()
                .any(|(hk, hv)| hk.eq_ignore_ascii_case(k) && hv == v)
        };
        assert!(has("authorization", "Bearer tok"));
        assert!(has("user-agent", "moonlit"));
        assert!(has("accept", "application/vnd.github+json"));
        assert!(has("x-github-api-version", "2022-11-28"));
    }

    #[test]
    fn follows_link_header_to_second_page() {
        let host = MockHost::new()
            .with_http_response_headers(
                200,
                vec![(
                    "link".into(),
                    "<https://api.github.com/x?page=2>; rel=\"next\"".into(),
                )],
                b"[{\"number\":1}]",
            )
            .with_http_response(200, b"[{\"number\":2}]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let items = get_paginated(&ctx, "tok", "/x", |_| false).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(host.recorded_requests().len(), 2);
        assert_eq!(host.recorded_requests()[1].path_with_query, "/x?page=2");
    }

    #[test]
    fn auth_error_maps_401() {
        let host = MockHost::new().with_http_response(401, b"{}");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let e = match get_paginated(&ctx, "tok", "/x", |_| false) {
            Ok(_) => panic!("401 must be an error"),
            Err(e) => e,
        };
        assert!(e.contains("authentication failed"), "got: {e}");
    }

    #[test]
    fn post_sends_json_body() {
        let host = MockHost::new().with_http_response(201, br#"{"html_url":"u"}"#);
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let r = post_json(
            &ctx,
            "tok",
            "/repos/o/r/releases",
            &serde_json::json!({"name":"1.0"}),
        )
        .unwrap();
        assert!(r.is_success());
        let reqs = host.recorded_requests();
        assert_eq!(reqs[0].path_with_query, "/repos/o/r/releases");
        assert_eq!(reqs[0].body.as_deref().unwrap(), br#"{"name":"1.0"}"#);
    }

    fn page_with_link(host: MockHost, link: &str) -> MockHost {
        host.with_http_response_headers(
            200,
            vec![("link".into(), link.into())],
            b"[{\"number\":1}]",
        )
    }

    /// The error of a listing whose first page carries `link`, with the number of requests sent.
    fn refused(link: &str) -> (String, usize) {
        let host = page_with_link(MockHost::new(), link);
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let e = match get_paginated(&ctx, "tok", "/x", |_| false) {
            Ok(_) => panic!("{link} must be an error"),
            Err(e) => e,
        };
        (e, host.recorded_requests().len())
    }

    #[test]
    fn next_link_outside_the_api_base_is_refused_before_a_request() {
        for url in [
            "https://evil.example/x?page=2",
            "http://api.github.com/x?page=2",
            "https://api.github.com.evil.example/x",
            "https://api.github.com@evil.example/x",
            "https://api.github.com:8443/x",
            "https://API.github.com/x",
            "https://evil.example/https://api.github.com/x",
            "https://api.github.com",
            "/x?page=2",
            "",
        ] {
            let (e, requests) = refused(&format!("<{url}>; rel=\"next\""));
            assert!(
                e.starts_with("GitHub API returned a next page link that is not under https://api.github.com: '"),
                "{url}: {e}"
            );
            assert_eq!(requests, 1, "{url}");
        }
    }

    #[test]
    fn unreadable_next_link_is_refused_and_quoted_escaped() {
        for link in [
            "https://api.github.com/x>; rel=\"next\"",
            "> <https://api.github.com/x; rel=\"next\"",
            "<https://api.github.com/x?a=1,2>; rel=\"next\"",
            "rel=\"next\"",
        ] {
            let (e, requests) = refused(link);
            assert!(
                e.contains("next page link that is not under"),
                "{link}: {e}"
            );
            assert_eq!(requests, 1, "{link}");
        }
        let (e, _) = refused("<\u{1b}[2J>; rel=\"next\"");
        assert_eq!(
            e,
            r#"GitHub API returned a next page link that is not under https://api.github.com: '<\u{1b}[2J>; rel=\"next\"'"#
        );
    }

    #[test]
    fn next_link_is_found_among_other_relations() {
        let host = page_with_link(
            MockHost::new(),
            "<https://api.github.com/x?page=1>; rel=\"prev\", <https://api.github.com/x?page=3>; rel=\"next\", <https://api.github.com/x?page=9>; rel=\"last\"",
        )
        .with_http_response(200, b"[]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        get_paginated(&ctx, "tok", "/x", |_| false).unwrap();
        assert_eq!(host.recorded_requests()[1].path_with_query, "/x?page=3");
    }

    #[test]
    fn link_cycle_fails_at_the_page_cap() {
        let host = (0..50).fold(MockHost::new(), |host, _| {
            page_with_link(host, "<https://api.github.com/x?page=1>; rel=\"next\"")
        });
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let e = match get_paginated(&ctx, "tok", "/x", |_| false) {
            Ok(_) => panic!("a cycle must fail"),
            Err(e) => e,
        };
        assert_eq!(
            e,
            "GitHub API listing '/x' has more than 50 pages. Pass fewer commits to related-items, or set includePullRequests to false."
        );
        assert_eq!(host.recorded_requests().len(), 50);
    }

    #[test]
    fn listing_of_exactly_the_page_cap_succeeds() {
        let host = (1..50)
            .fold(MockHost::new(), |host, _| {
                page_with_link(host, "<https://api.github.com/x?page=2>; rel=\"next\"")
            })
            .with_http_response(200, b"[{\"number\":1}]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        assert_eq!(
            get_paginated(&ctx, "tok", "/x", |_| false).unwrap().len(),
            50
        );
    }
}
