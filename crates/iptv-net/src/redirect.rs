//! Redirects, followed here rather than by reqwest.
//!
//! reqwest's automatic policy adds a `Referer` with the previous URL's
//! query (Xtream credentials) and keeps non-standard secret headers such
//! as Stalker's `SN` or a playlist's `X-Api-Key` on another host. Here a
//! hop that changes origin (scheme, host or port) keeps only what
//! [`crate::cross_origin`] allows, and no `Referer` is ever added.
//! HTTPS-to-HTTP downgrades are refused unless explicitly opted in for a
//! media stream request.

use iptv_import::{FetchError, FetchErrorKind};
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, LOCATION};
use reqwest::{Method, Url};

use crate::cross_origin;
use crate::error::from_reqwest;

/// A request that can be re-sent to a redirect target.
#[derive(Clone)]
pub(crate) struct Prepared {
    pub public_only: bool,
    pub same_origin_only: bool,
    /// Opt-in for media stream requests only; login/API callers leave this false.
    pub allow_https_downgrade: bool,
    #[cfg(debug_assertions)]
    pub allow_private_fixture: bool,
    pub method: Method,
    pub url: Url,
    pub headers: HeaderMap,
    pub body: Option<Vec<u8>>,
}

/// Failure from [`execute`], distinguishing a blocked HTTPS-to-HTTP downgrade
/// so the playback relay can report it explicitly instead of reconnecting.
pub(crate) enum ExecuteError {
    HttpsDowngrade(FetchError),
    Other(FetchError),
}

impl ExecuteError {
    pub(crate) fn into_fetch_error(self) -> FetchError {
        match self {
            Self::HttpsDowngrade(err) | Self::Other(err) => err,
        }
    }
}

impl From<FetchError> for ExecuteError {
    fn from(err: FetchError) -> Self {
        Self::Other(err)
    }
}

impl Prepared {
    fn request(&self) -> reqwest::Request {
        let mut req = reqwest::Request::new(self.method.clone(), self.url.clone());
        *req.headers_mut() = self.headers.clone();
        if let Some(body) = &self.body {
            *req.body_mut() = Some(body.clone().into());
        }
        req
    }
}

/// `scheme://host:port` of a URL, for logs.
fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// Sends `p`, following up to `max` redirects. `shown` is the redacted
/// original URL for logs.
pub(crate) async fn execute(
    client: &reqwest::Client,
    public_client: &reqwest::Client,
    mut p: Prepared,
    max: usize,
    hosts: Option<&[String]>,
    shown: &str,
    #[cfg(feature = "vpn")] route: &Option<crate::tunnel::Route>,
) -> Result<reqwest::Response, ExecuteError> {
    let redirect =
        |what: String| ExecuteError::Other(FetchError::new(FetchErrorKind::Redirect, what));
    let mut hops = 0;
    let initial_origin = p.url.origin();
    loop {
        #[cfg(feature = "vpn")]
        crate::tunnel::gateway::ensure_current(route)?;
        let restricted = p.public_only || p.url.origin() != initial_origin;
        #[cfg(debug_assertions)]
        let restricted = restricted && !p.allow_private_fixture;
        if restricted {
            iptv_providers::content_url::validate(p.url.as_str()).map_err(|_| {
                FetchError::new(
                    FetchErrorKind::InvalidRequest,
                    "content destination must be public HTTP(S)",
                )
            })?;
        }
        let transport = if restricted { public_client } else { client };
        let resp = transport.execute(p.request()).await.map_err(from_reqwest)?;
        let status = resp.status().as_u16();
        let location = match status {
            301 | 302 | 303 | 307 | 308 => resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim().to_owned()),
            _ => None,
        };
        let Some(location) = location else {
            return Ok(resp);
        };
        drop(resp);
        if hops >= max {
            return Err(redirect(format!("more than {max} redirects")));
        }
        hops += 1;
        let next = p
            .url
            .join(&location)
            .map_err(|_| redirect("invalid redirect location".into()))?;
        if !matches!(next.scheme(), "http" | "https") {
            return Err(redirect("redirect to an unsupported scheme".into()));
        }
        if let Some(hosts) = hosts
            && !next.host_str().is_some_and(|host| {
                hosts
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(host))
            })
        {
            return Err(redirect(format!(
                "redirect to {} is not allowed",
                origin(&next)
            )));
        }
        if p.same_origin_only && next.origin() != initial_origin {
            return Err(redirect("cross-origin API redirect is not allowed".into()));
        }
        if next.origin() != initial_origin {
            p.public_only = true;
        }
        if p.url.scheme() == "https" && next.scheme() == "http" {
            if !p.allow_https_downgrade {
                return Err(ExecuteError::HttpsDowngrade(FetchError::new(
                    FetchErrorKind::Redirect,
                    "HTTPS redirect would use an unencrypted connection",
                )));
            }
            log::warn!("{shown}: following HTTPS-to-HTTP redirect");
        }
        if next.origin() != p.url.origin() {
            // A body that is sent again (307/308) keeps its media type; the
            // method change below removes it together with the body.
            let content_type = p
                .body
                .as_ref()
                .and_then(|_| p.headers.get(CONTENT_TYPE).cloned());
            cross_origin::restrict(&mut p.headers, &p.url, &next);
            if let Some(content_type) = content_type {
                p.headers.insert(CONTENT_TYPE, content_type);
            }
        }
        if status == 303 || (matches!(status, 301 | 302) && p.method == Method::POST) {
            p.method = Method::GET;
            p.body = None;
            p.headers.remove(CONTENT_TYPE);
            p.headers.remove(CONTENT_LENGTH);
        }
        log::debug!("{shown}: HTTP {status} -> {}", origin(&next));
        p.url = next;
    }
}
