//! Thin GitLab REST client over `ctx.http()`: PRIVATE-TOKEN auth, Link-header
//! pagination, and status→error mapping. The API base is dynamic (self-hosted
//! GitLab via `baseUrl`), so callers pass `api_base` (e.g. `https://gitlab.com/api/v4`).

use moonlit_pdk::http::{Request, Response};
use moonlit_pdk::prelude::*;
use serde_json::Value;

/// Most pages one listing may span; at 100 items a page, 5,000 items.
const MAX_PAGES: usize = 50;

fn auth<'a>(req: Request<'a>, token: &str) -> Request<'a> {
    req.header("PRIVATE-TOKEN", token)
        .header("User-Agent", "moonlit")
        .header("Accept", "application/json")
}

fn check_status(resp: &Response) -> Result<(), String> {
    if resp.is_success() {
        return Ok(());
    }
    let status = resp.status();
    if status == 401 || status == 403 {
        return Err(format!(
            "GitLab authentication failed (HTTP {status}). Check the configured token."
        ));
    }
    let body = resp.text().unwrap_or_default();
    Err(format!("GitLab API request failed (HTTP {status}): {body}"))
}

/// The entry of a `Link` header with `rel="next"`, if present.
fn next_entry(resp: &Response) -> Option<&str> {
    resp.header("link")?
        .split(',')
        .map(str::trim)
        .find(|entry| entry.contains("rel=\"next\""))
}

/// The `rel="next"` URL from a `Link` header, if present. The server chooses it and the
/// next request carries the token, so only another page of `listing` is accepted: that
/// same URL, which has no query, followed by one. Any other URL, or an entry that cannot
/// be read, is an error and never the end of the listing.
fn next_link(resp: &Response, listing: &str) -> Result<Option<String>, String> {
    let Some(entry) = next_entry(resp) else {
        return Ok(None);
    };
    let url = entry
        .strip_prefix('<')
        .and_then(|rest| rest.split_once('>'))
        .map(|(url, _)| url);
    match url {
        Some(url)
            if url
                .strip_prefix(listing)
                .is_some_and(|query| query.starts_with('?')) =>
        {
            Ok(Some(url.to_string()))
        }
        _ => Err(format!(
            "GitLab API returned a next page link that is not a page of {listing}: '{}'",
            entry.escape_debug()
        )),
    }
}

/// GET `path` (relative to `api_base`), following pagination. Accumulates each
/// page's JSON array. The listing fails if it needs more than `MAX_PAGES` pages.
/// The error names the inputs of `related-items`, the only caller.
pub fn get_paginated(
    ctx: &Context,
    api_base: &str,
    token: &str,
    path: &str,
) -> Result<Vec<Value>, String> {
    let sep = if path.contains('?') { '&' } else { '?' };
    let mut url = format!("{api_base}{path}{sep}per_page=100");
    let address = path.split_once('?').map_or(path, |(address, _)| address);
    let listing = format!("{api_base}{address}");
    let mut out = Vec::new();
    for _ in 0..MAX_PAGES {
        let resp = auth(ctx.http().get(url.as_str()), token).send()?;
        check_status(&resp)?;
        let page: Vec<Value> = resp.json()?;
        out.extend(page);
        match next_link(&resp, &listing)? {
            Some(next) => url = next,
            None => return Ok(out),
        }
    }
    Err(format!(
        "GitLab API listing '{path}' has more than {MAX_PAGES} pages. \
         Pass fewer commits to related-items, or set includeMergeRequests to false."
    ))
}

/// GET the first `count` items of the listing at `path` (relative to `api_base`, with no
/// query) in one request. The flag says whether GitLab has more. The next page is never
/// requested, so its link is not checked.
pub fn get_first(
    ctx: &Context,
    api_base: &str,
    token: &str,
    path: &str,
    count: usize,
) -> Result<(Vec<Value>, bool), String> {
    let url = format!("{api_base}{path}?per_page={count}");
    let resp = auth(ctx.http().get(url.as_str()), token).send()?;
    check_status(&resp)?;
    let mut items: Vec<Value> = resp.json()?;
    let more = items.len() > count || next_entry(&resp).is_some();
    items.truncate(count);
    Ok((items, more))
}

/// POST `body` to `path` (relative to `api_base`).
pub fn post_json(
    ctx: &Context,
    api_base: &str,
    token: &str,
    path: &str,
    body: &Value,
) -> Result<Response, String> {
    let resp = auth(ctx.http().post(format!("{api_base}{path}")), token)
        .json(body)
        .send()?;
    check_status(&resp)?;
    Ok(resp)
}

/// PUT `path` (relative to `api_base`) with no body — used for `?add_labels=`.
pub fn put(ctx: &Context, api_base: &str, token: &str, path: &str) -> Result<Response, String> {
    let resp = auth(ctx.http().put(format!("{api_base}{path}")), token).send()?;
    check_status(&resp)?;
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use moonlit_pdk::http::HttpMethod;
    use moonlit_pdk::testing::MockHost;

    const BASE: &str = "https://gitlab.com/api/v4";

    /// The token that a recorded request with these headers carries.
    fn token(headers: &[(String, String)]) -> Option<&str> {
        headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("private-token"))
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn get_attaches_private_token_and_per_page() {
        let host = MockHost::new().with_http_response(200, b"[]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let _ = get_paginated(
            &ctx,
            BASE,
            "tok",
            "/projects/o%2Fr/merge_requests?state=merged",
        )
        .unwrap();
        let reqs = host.recorded_requests();
        assert_eq!(reqs[0].authority, "gitlab.com");
        assert_eq!(
            reqs[0].path_with_query,
            "/api/v4/projects/o%2Fr/merge_requests?state=merged&per_page=100"
        );
        let has = |k: &str, v: &str| {
            reqs[0]
                .headers
                .iter()
                .any(|(hk, hv)| hk.eq_ignore_ascii_case(k) && hv == v)
        };
        assert!(has("private-token", "tok"));
        assert!(has("user-agent", "moonlit"));
        assert!(has("accept", "application/json"));
    }

    #[test]
    fn follows_link_header_to_second_page() {
        let host = MockHost::new()
            .with_http_response_headers(
                200,
                vec![(
                    "link".into(),
                    "<https://gitlab.com/api/v4/x?page=2>; rel=\"next\"".into(),
                )],
                b"[{\"iid\":1}]",
            )
            .with_http_response(200, b"[{\"iid\":2}]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let items = get_paginated(&ctx, BASE, "tok", "/x").unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(host.recorded_requests().len(), 2);
        assert_eq!(
            host.recorded_requests()[1].path_with_query,
            "/api/v4/x?page=2"
        );
        assert_eq!(token(&host.recorded_requests()[1].headers), Some("tok"));
    }

    #[test]
    fn get_first_sends_one_request_with_the_token_and_the_count() {
        let host = MockHost::new().with_http_response(200, b"[{\"iid\":1}]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let (items, more) = get_first(&ctx, BASE, "tok", "/x", 50).unwrap();
        assert_eq!(items.len(), 1);
        assert!(!more);
        let reqs = host.recorded_requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].path_with_query, "/api/v4/x?per_page=50");
        assert_eq!(token(&reqs[0].headers), Some("tok"));
    }

    #[test]
    fn auth_error_maps_401() {
        let host = MockHost::new().with_http_response(401, b"{}");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let e = match get_paginated(&ctx, BASE, "tok", "/x") {
            Ok(_) => panic!("401 must be an error"),
            Err(e) => e,
        };
        assert_eq!(
            e,
            "GitLab authentication failed (HTTP 401). Check the configured token."
        );
    }

    #[test]
    fn server_error_maps_with_body() {
        let host = MockHost::new().with_http_response(500, b"boom");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let e = match put(&ctx, BASE, "tok", "/x") {
            Ok(_) => panic!("500 must be an error"),
            Err(e) => e,
        };
        assert_eq!(e, "GitLab API request failed (HTTP 500): boom");
    }

    #[test]
    fn post_sends_json_body() {
        let host = MockHost::new().with_http_response(201, br#"{"name":"1.0"}"#);
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let r = post_json(
            &ctx,
            BASE,
            "tok",
            "/projects/o%2Fr/releases",
            &serde_json::json!({"name":"1.0"}),
        )
        .unwrap();
        assert!(r.is_success());
        let reqs = host.recorded_requests();
        assert_eq!(reqs[0].method, HttpMethod::Post);
        assert_eq!(reqs[0].path_with_query, "/api/v4/projects/o%2Fr/releases");
        assert_eq!(reqs[0].body.as_deref().unwrap(), br#"{"name":"1.0"}"#);
        assert_eq!(token(&reqs[0].headers), Some("tok"));
    }

    #[test]
    fn put_sends_request_to_path() {
        let host = MockHost::new().with_http_response(200, b"{}");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let r = put(
            &ctx,
            BASE,
            "tok",
            "/projects/o%2Fr/issues/9?add_labels=released",
        )
        .unwrap();
        assert!(r.is_success());
        let reqs = host.recorded_requests();
        assert_eq!(reqs[0].method, HttpMethod::Put);
        assert_eq!(
            reqs[0].path_with_query,
            "/api/v4/projects/o%2Fr/issues/9?add_labels=released"
        );
        assert_eq!(token(&reqs[0].headers), Some("tok"));
    }

    fn page_with_link(host: MockHost, link: &str) -> MockHost {
        host.with_http_response_headers(200, vec![("link".into(), link.into())], b"[{\"iid\":1}]")
    }

    /// The error of a listing whose first page carries `link`, with the number of requests sent.
    fn refused(link: &str) -> (String, usize) {
        let host = page_with_link(MockHost::new(), link);
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let e = match get_paginated(&ctx, BASE, "tok", "/x") {
            Ok(_) => panic!("{link} must be an error"),
            Err(e) => e,
        };
        (e, host.recorded_requests().len())
    }

    #[test]
    fn next_link_to_another_address_is_refused_before_a_request() {
        for url in [
            // Another server, or the same one written differently.
            "https://other.example/api/v4/x?page=2",
            "http://gitlab.com/api/v4/x?page=2",
            "https://gitlab.com.other.example/api/v4/x?page=2",
            "https://gitlab.com@other.example/api/v4/x?page=2",
            "https://gitlab.com:8443/api/v4/x?page=2",
            "https://GitLab.com/api/v4/x?page=2",
            "https://other.example/https://gitlab.com/api/v4/x?page=2",
            "/api/v4/x?page=2",
            // Another address on the same server.
            "https://gitlab.com/x?page=2",
            "https://gitlab.com/api/v4?page=2",
            "https://gitlab.com/api/v4x/x?page=2",
            "https://gitlab.com/api/v4/y?page=2",
            "https://gitlab.com/api/v4/X?page=2",
            "https://gitlab.com/api/v4/xy?page=2",
            "https://gitlab.com/api/v4/x/y?page=2",
            "https://gitlab.com/api/v4/x/?page=2",
            "https://gitlab.com/api/v4//x?page=2",
            "https://gitlab.com/api/v4/../admin?page=2",
            "https://gitlab.com/api/v4/%2e%2e/admin?page=2",
            "https://gitlab.com/api/v4/x/../../admin?page=2",
            "https://gitlab.com/api/v4/x/%2E%2E/y?page=2",
            "https://gitlab.com/api/v4/./x?page=2",
            // The listing's address with no query names no page.
            "https://gitlab.com/api/v4/x",
            "https://gitlab.com/api/v4/x#?page=2",
            "",
        ] {
            let (e, requests) = refused(&format!("<{url}>; rel=\"next\""));
            assert!(
                e.starts_with("GitLab API returned a next page link that is not a page of https://gitlab.com/api/v4/x: '"),
                "{url}: {e}"
            );
            assert_eq!(requests, 1, "{url}");
        }
    }

    #[test]
    fn unreadable_next_link_is_refused_and_quoted_escaped() {
        for link in [
            "https://gitlab.com/api/v4/x?page=2>; rel=\"next\"",
            "> <https://gitlab.com/api/v4/x?page=2; rel=\"next\"",
            "<https://gitlab.com/api/v4/x?a=1,2>; rel=\"next\"",
            "rel=\"next\"",
        ] {
            let (e, requests) = refused(link);
            assert!(
                e.contains("next page link that is not a page of"),
                "{link}: {e}"
            );
            assert_eq!(requests, 1, "{link}");
        }
        let (e, _) = refused("<\u{1b}[2J>; rel=\"next\"");
        assert_eq!(
            e,
            r#"GitLab API returned a next page link that is not a page of https://gitlab.com/api/v4/x: '<\u{1b}[2J>; rel=\"next\"'"#
        );
    }

    #[test]
    fn next_link_is_found_among_other_relations() {
        let host = page_with_link(
            MockHost::new(),
            "<https://gitlab.com/api/v4/x?page=1>; rel=\"prev\", <https://gitlab.com/api/v4/x?page=3>; rel=\"next\", <https://gitlab.com/api/v4/x?page=9>; rel=\"last\"",
        )
        .with_http_response(200, b"[]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        get_paginated(&ctx, BASE, "tok", "/x").unwrap();
        assert_eq!(
            host.recorded_requests()[1].path_with_query,
            "/api/v4/x?page=3"
        );
    }

    #[test]
    fn next_link_with_an_encoded_project_and_a_rewritten_query_is_followed() {
        // As gitlab.com answers: the address as requested, the query with more and encoded values.
        let next = "/api/v4/projects/o%2Fr.js/merge_requests?id=o%2Fr.js&page=2&state=merged&updated_after=2026-01-30T23%3A00%3A00%2B00%3A00";
        let host = page_with_link(
            MockHost::new(),
            &format!("<https://gitlab.com{next}>; rel=\"next\""),
        )
        .with_http_response(200, b"[]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        get_paginated(
            &ctx,
            BASE,
            "tok",
            "/projects/o%2Fr.js/merge_requests?state=merged&updated_after=2026-01-30T23:00:00Z",
        )
        .unwrap();
        assert_eq!(host.recorded_requests()[1].path_with_query, next);
    }

    #[test]
    fn next_link_under_a_self_hosted_base_is_followed() {
        let base = "https://git.example.com:8443/gitlab/api/v4";
        let host = page_with_link(MockHost::new(), &format!("<{base}/x?page=2>; rel=\"next\""))
            .with_http_response(200, b"[]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        get_paginated(&ctx, base, "tok", "/x").unwrap();
        let second = &host.recorded_requests()[1];
        assert_eq!(second.authority, "git.example.com:8443");
        assert_eq!(second.path_with_query, "/gitlab/api/v4/x?page=2");
    }

    #[test]
    fn link_cycle_fails_at_the_page_cap() {
        let host = (0..50).fold(MockHost::new(), |host, _| {
            page_with_link(host, "<https://gitlab.com/api/v4/x?page=1>; rel=\"next\"")
        });
        let ctx = Context::new(&host, "/w".into(), "s".into());
        let e = match get_paginated(&ctx, BASE, "tok", "/x") {
            Ok(_) => panic!("a cycle must fail"),
            Err(e) => e,
        };
        assert_eq!(
            e,
            "GitLab API listing '/x' has more than 50 pages. Pass fewer commits to related-items, or set includeMergeRequests to false."
        );
        assert_eq!(host.recorded_requests().len(), 50);
    }

    #[test]
    fn listing_of_exactly_the_page_cap_succeeds() {
        let host = (1..50)
            .fold(MockHost::new(), |host, _| {
                page_with_link(host, "<https://gitlab.com/api/v4/x?page=2>; rel=\"next\"")
            })
            .with_http_response(200, b"[{\"iid\":1}]");
        let ctx = Context::new(&host, "/w".into(), "s".into());
        assert_eq!(get_paginated(&ctx, BASE, "tok", "/x").unwrap().len(), 50);
    }
}
