//! Display-only profile photos. No cookies, browser navigation or recorder locks.
use super::{Recorder, matching, text};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Url, blocking::Client, redirect::Policy};
use std::{
    collections::BTreeMap,
    io::Read,
    sync::{Arc, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 128 * 1024;
const TTL: Duration = Duration::from_secs(30 * 60);
const RETRY: Duration = Duration::from_secs(75);

fn validated(raw: &str) -> Option<Url> {
    if raw.len() > 4096 || raw.contains(['\\', '#']) || raw.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
        || ![
            ".douyinpic.com",
            ".douyincdn.com",
            ".douyinstatic.com",
            ".byteimg.com",
        ]
        .iter()
        .any(|suffix| host.ends_with(suffix))
        || url.path().len() <= 1
    {
        return None;
    }
    Some(url)
}

fn image_data(bytes: &[u8]) -> Option<String> {
    if bytes.len() > LIMIT || bytes.len() < 16 {
        return None;
    }
    let mime = if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpeg"
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.starts_with(b"RIFF") && bytes[8..12] == *b"WEBP" {
        "webp"
    } else {
        return None;
    };
    Some(format!(
        "data:image/{mime};base64,{}",
        STANDARD.encode(bytes)
    ))
}

fn fetch(client: &Client, url: Url) -> Option<String> {
    let response = client
        .get(url)
        .header("Referer", "https://www.douyin.com/")
        .header("Accept", "image/jpeg,image/png,image/webp")
        .send()
        .ok()?;
    if !response.status().is_success() || response.content_length().unwrap_or(0) > LIMIT as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    response
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    image_data(&bytes)
}

// Exclude changing CDN signatures from the cache key. A changed image path
// bypasses the TTL. Failed requests leave the previous image for this room.
fn key(url: &Url) -> String {
    format!("{}{}", url.host_str().unwrap_or_default(), url.path())
}

pub(super) fn run(owner: Arc<Recorder>) {
    let Ok(client) = Client::builder()
        .redirect(Policy::none())
        .https_only(true)
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(6))
        .build()
    else {
        return;
    };
    let mut due: BTreeMap<String, (String, Instant)> = BTreeMap::new();
    while !owner.closing.load(Ordering::Acquire) {
        if let Ok(bindings) = owner.bindings() {
            let urls: BTreeMap<_, _> = {
                let mut snap = owner.snapshot();
                snap.avatars.retain(|id, _| bindings.contains_key(id));
                bindings
                    .iter()
                    .filter_map(|(room, b)| {
                        let row = matching(&snap.rows, b)?;
                        Some((room.clone(), validated(text(row, "avatar"))?))
                    })
                    .collect()
            };
            due.retain(|id, _| bindings.contains_key(id));
            for (id, url) in urls {
                if owner.closing.load(Ordering::Acquire) {
                    return;
                }
                let path = key(&url);
                if due
                    .get(&id)
                    .is_some_and(|(k, t)| k == &path && *t > Instant::now())
                {
                    continue;
                }
                let avatar = fetch(&client, url);
                let delay = if avatar.is_some() { TTL } else { RETRY };
                due.insert(id.clone(), (path.clone(), Instant::now() + delay));
                if let Some(data) = avatar {
                    let mut snap = owner.snapshot();
                    // An old request cannot overwrite a mid-fetch profile change.
                    let current = matching(&snap.rows, &bindings[&id])
                        .and_then(|r| validated(text(r, "avatar")));
                    if current.is_some_and(|u| key(&u) == path) {
                        snap.avatars.insert(id, data);
                    }
                }
            }
        }
        thread::sleep(Duration::from_secs(3));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_non_cdn_or_non_raster() {
        for url in [
            "https://localhost/a",
            "file:///live.png",
            "https://douyinpic.com.attacker.net/a",
            "https://p3.douyinpic.com:8080/a",
            "https://user@p3.douyinpic.com/u",
            "http://p3.douyinpic.com/a",
            "data:image/svg+xml,x",
        ] {
            assert!(validated(url).is_none());
        }
        assert!(image_data(b"<svg width='100' height='90'>").is_none());
        assert!(image_data(&vec![0; LIMIT + 1]).is_none());
        assert!(
            image_data(b"\xff\xd8\xff0123456789012345")
                .unwrap()
                .starts_with("data:image/jpeg;base64,")
        );
    }

    #[test]
    fn new_photo_bypasses_cache_without_leaking_signature() {
        let photo = |s| key(&validated(s).unwrap());
        let a = photo("https://p3-pc.douyinpic.com/aweme/100x100/a.jpeg?sig=old");
        assert_eq!(
            a,
            photo("https://p3-pc.douyinpic.com/aweme/100x100/a.jpeg?sig=renewed")
        );
        assert_ne!(
            a,
            photo("https://p3-pc.douyinpic.com/aweme/100x100/b.jpeg?sig=old")
        );
        assert!(!a.contains("sig"));
    }
}
