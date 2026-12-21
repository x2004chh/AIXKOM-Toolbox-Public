use crate::{Failure, Issue};
use reqwest::{
    StatusCode,
    blocking::{Client, Response},
    dns::{Addrs, Name, Resolve, Resolving},
    header::{HeaderMap, LOCATION, RETRY_AFTER},
};
use std::{io, io::Read, net::IpAddr, sync::Arc, time::Duration};
use url::{Host, Url};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 2;
pub(crate) const MAX_BODY: usize = 256 * 1024;
pub(crate) const MAX_CHUNK: usize = 32 * 1024 * 1024;
const MAX_URL: usize = 8192;
pub(crate) const MIN_INTERVAL_MS: i64 = 2_000;
const MAX_RETRY_MS: i64 = 300_000;

#[derive(Clone, Copy)]
pub(crate) enum Access {
    Public,
    #[cfg(any(test, feature = "loopback-fixture"))]
    Fixture,
}

impl Access {
    fn permits(self, ip: IpAddr) -> bool {
        match self {
            Self::Public => public_ip(ip),
            #[cfg(any(test, feature = "loopback-fixture"))]
            Self::Fixture => ip == IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        }
    }

    fn trusts_headers(self, url: &Url) -> bool {
        match self {
            Self::Public => url.scheme() == "https",
            #[cfg(any(test, feature = "loopback-fixture"))]
            Self::Fixture => true,
        }
    }
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => match ip.segments() {
            [0x2001, 0..=0x01ff | 0x0db8, ..] | [0x2002 | 0x3fff, ..] => false,
            [0x2000..=0x3fff, ..] => true,
            _ => false,
        },
    }
}

#[derive(Debug)]
struct AddressRejected;

impl std::fmt::Display for AddressRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DNS returned a non-public address")
    }
}

impl std::error::Error for AddressRejected {}

#[derive(Debug)]
struct DnsLookup;

impl std::fmt::Display for DnsLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HLS DNS lookup failed")
    }
}

impl std::error::Error for DnsLookup {}

struct PublicDns;

impl Resolve for PublicDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses: Vec<_> = tokio::net::lookup_host((name.as_str(), 0))
                .await
                .map_err(|_| DnsLookup)?
                .collect();
            let addresses = public_dns_answers(addresses)?;
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

fn public_dns_answers(
    addresses: Vec<std::net::SocketAddr>,
) -> Result<Vec<std::net::SocketAddr>, AddressRejected> {
    if addresses.iter().any(|address| !public_ip(address.ip())) {
        return Err(AddressRejected);
    }
    Ok(addresses)
}

pub(crate) fn client() -> reqwest::Result<Client> {
    client_with_dns(Arc::new(PublicDns))
}

fn client_with_dns(dns: Arc<impl Resolve + 'static>) -> reqwest::Result<Client> {
    Client::builder()
        .dns_resolver(dns)
        .no_proxy()
        .referer(false)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
}

pub(crate) fn endpoint(url: &Url, access: Access) -> Result<(), Failure> {
    let valid_host = match url.host() {
        Some(Host::Ipv4(ip)) => access.permits(ip.into()),
        Some(Host::Ipv6(ip)) => access.permits(ip.into()),
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            matches!(access, Access::Public)
                && name.contains('.')
                && !name.ends_with(".localhost")
                && !name.ends_with(".local")
                && !name.ends_with(".internal")
                && !name.ends_with(".home.arpa")
        }
        None => false,
    };
    if !valid_host
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
        || url.fragment().is_some()
        || url.as_str().len() > MAX_URL
    {
        return Err(Issue::UnsafeTarget.into());
    }
    Ok(())
}

pub(crate) fn follow(base: &Url, reference: &str, access: Access) -> Result<Url, Failure> {
    if reference.is_empty() || reference.len() > MAX_URL {
        return Err(Issue::UnsafeTarget.into());
    }
    let target = base.join(reference).map_err(|_| Issue::UnsafeTarget)?;
    endpoint(&target, access)?;
    if base.origin() != target.origin() {
        return Err(Issue::UnsafeTarget.into());
    }
    Ok(target)
}

pub(crate) enum PlaylistResponse {
    Missing,
    Playlist {
        url: Url,
        text: String,
        broadcast_id: Option<String>,
    },
}

pub(crate) fn fetch(
    client: &Client,
    url: Url,
    access: Access,
    now_ms: impl Fn() -> i64,
) -> Result<PlaylistResponse, Failure> {
    let Some((url, response)) = request(client, url, access, now_ms)? else {
        return Ok(PlaylistResponse::Missing);
    };
    let broadcast_id =
        if access.trusts_headers(&url) && response.headers().contains_key("x-live-broadcast-id") {
            Some(broadcast_id(response.headers()).ok_or(Issue::HeaderInvalid)?)
        } else {
            None
        };
    let text =
        String::from_utf8(read_body(response, MAX_BODY)?).map_err(|_| Issue::InvalidPlaylist)?;
    Ok(PlaylistResponse::Playlist {
        url,
        text,
        broadcast_id,
    })
}

pub(crate) fn request(
    client: &Client,
    mut url: Url,
    access: Access,
    now_ms: impl Fn() -> i64,
) -> Result<Option<(Url, Response)>, Failure> {
    endpoint(&url, access)?;
    for redirects in 0..=MAX_REDIRECTS {
        let response = client
            .get(url.clone())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .map_err(network_failure)?;
        match response.status() {
            StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT => {
                if redirects == MAX_REDIRECTS {
                    return Err(Issue::RedirectLimit.into());
                }
                let location =
                    single_header(response.headers(), LOCATION).ok_or(Issue::RedirectMalformed)?;
                url = follow(&url, location, access).map_err(|_| Issue::RedirectRejected)?;
            }
            StatusCode::NOT_FOUND | StatusCode::GONE => return Ok(None),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(Issue::Authorization.into());
            }
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                let retry = access
                    .trusts_headers(&url)
                    .then(|| retry_after(response.headers(), now_ms()))
                    .flatten();
                let issue = if response.status() == StatusCode::TOO_MANY_REQUESTS {
                    Issue::RateLimit
                } else {
                    Issue::Transport
                };
                return Err(Failure {
                    issue,
                    retry_after_ms: retry,
                });
            }
            StatusCode::OK => return Ok(Some((url, response))),
            status if status.is_redirection() => return Err(Issue::RedirectRejected.into()),
            status if status.is_server_error() => return Err(Issue::Transport.into()),
            _ => return Err(Issue::InvalidPlaylist.into()),
        }
    }
    unreachable!("the final redirect exits the loop")
}

pub(crate) fn has_trusted_broadcast_header(headers: &HeaderMap, url: &Url, access: Access) -> bool {
    access.trusts_headers(url) && headers.contains_key("x-live-broadcast-id")
}

pub(crate) fn check_broadcast(
    headers: &HeaderMap,
    url: &Url,
    access: Access,
    expected: &str,
) -> Result<(), Failure> {
    if access.trusts_headers(url)
        && headers.contains_key("x-live-broadcast-id")
        && broadcast_id(headers).as_deref() != Some(expected)
    {
        return Err(Issue::NoEvidence.into());
    }
    Ok(())
}

fn network_failure(error: reqwest::Error) -> Failure {
    let mut cause: &dyn std::error::Error = &error;
    while let Some(inner) = cause.source() {
        if inner.is::<AddressRejected>() {
            return Issue::AddressRejected.into();
        }
        if inner.is::<DnsLookup>() {
            return Issue::DnsLookup.into();
        }
        cause = inner;
    }
    Issue::Transport.into()
}

pub(crate) fn read_body(response: Response, limit: usize) -> Result<Vec<u8>, Failure> {
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(Issue::BodyLimit.into());
    }
    let mut bytes = Vec::new();
    response
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_: io::Error| Issue::Transport)?;
    if bytes.len() > limit {
        return Err(Issue::BodyLimit.into());
    }
    Ok(bytes)
}

fn single_header(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first.trim())
}

fn broadcast_id(headers: &HeaderMap) -> Option<String> {
    let id = single_header(
        headers,
        reqwest::header::HeaderName::from_static("x-live-broadcast-id"),
    )?;
    (!id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')))
    .then(|| id.to_owned())
}

fn retry_after(headers: &HeaderMap, now_ms: i64) -> Option<i64> {
    let value = single_header(headers, RETRY_AFTER)?;
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        let seconds = value.parse::<i64>().unwrap_or(i64::MAX);
        return Some(seconds.saturating_mul(1000).min(MAX_RETRY_MS));
    }
    let at = httpdate::parse_http_date(value).ok()?;
    let unix_ms = at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    let unix_ms = i64::try_from(unix_ms).ok()?;
    Some(unix_ms.saturating_sub(now_ms).clamp(0, MAX_RETRY_MS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_and_dns_address_policy() {
        for host in [
            "0.0.0.0",
            "127.1",
            "10.0.0.1",
            "100.100.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "[::1]",
            "[::ffff:127.0.0.1]",
            "[fc00::1]",
            "[fe80::1]",
            "[2002:7f00:1::]",
            "example.local",
            "single-label",
        ] {
            assert!(
                endpoint(
                    &Url::parse(&format!("http://{host}/")).unwrap(),
                    Access::Public
                )
                .is_err(),
                "{host}"
            );
        }
        for ip in ["127.0.0.1", "10.0.0.1", "::ffff:10.0.0.1", "64:ff9b::a00:1"] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(public_ip("8.8.8.8".parse().unwrap()));
        assert!(public_ip("2606:4700::1111".parse().unwrap()));
        let public = "8.8.8.8:0".parse().unwrap();
        let private = "192.168.0.1:0".parse().unwrap();
        assert_eq!(public_dns_answers(vec![public]).unwrap(), vec![public]);
        assert!(public_dns_answers(vec![public, private]).is_err());
        let url = Url::parse("http://127.0.0.1/live").unwrap();
        assert!(endpoint(&url, Access::Fixture).is_ok());
        assert!(!Access::Public.trusts_headers(&url));
        assert!(Access::Public.trusts_headers(&Url::parse("https://example.com/").unwrap()));
    }

    #[test]
    fn checked_resolution_rejects_mixed_public_and_private_dns_before_connect() {
        struct FixtureDns;
        impl Resolve for FixtureDns {
            fn resolve(&self, _: Name) -> Resolving {
                Box::pin(async {
                    let addresses = public_dns_answers(vec![
                        "8.8.8.8:0".parse().unwrap(),
                        "127.0.0.1:0".parse().unwrap(),
                    ])?;
                    unreachable!("mixed DNS response must be rejected: {addresses:?}");
                })
            }
        }
        let client = client_with_dns(Arc::new(FixtureDns)).unwrap();
        let url = Url::parse("https://fixture.test/signed").unwrap();
        let failure = request(&client, url, Access::Public, || 0).err().unwrap();
        assert!(matches!(failure.issue, Issue::AddressRejected));
        assert_eq!(failure.issue.error(None), Issue::UnsafeTarget.error(None));
    }

    #[test]
    fn retry_after_requires_one_valid_value() {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, "9999999999999999999999".parse().unwrap());
        assert_eq!(retry_after(&headers, 0), Some(300_000));
        headers.insert(
            RETRY_AFTER,
            "Thu, 01 Jan 1970 00:01:00 GMT".parse().unwrap(),
        );
        assert_eq!(retry_after(&headers, 10_000), Some(50_000));
        assert_eq!(retry_after(&headers, 70_000), Some(0));
        headers.append(RETRY_AFTER, "9".parse().unwrap());
        assert_eq!(retry_after(&headers, 0), None);
        headers.insert(RETRY_AFTER, "-15".parse().unwrap());
        assert_eq!(retry_after(&headers, 0), None);
    }
}
