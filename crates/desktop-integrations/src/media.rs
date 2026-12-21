pub use aixkom_assets_core::byte_range;
use http::{Method, Request, Response, StatusCode, header};
use std::{borrow::Cow, collections::VecDeque, sync::Mutex};
use uuid::Uuid;

const LIMIT_BYTES: usize = 24 * 1024 * 1024;
const LIMIT_FRAMES: usize = 16;

pub struct PreviewMedia {
    frames: Mutex<VecDeque<(Uuid, Vec<u8>)>>,
}

impl Default for PreviewMedia {
    fn default() -> Self {
        Self {
            frames: Mutex::new(VecDeque::new()),
        }
    }
}

impl PreviewMedia {
    pub fn publish_png(&self, bytes: Vec<u8>) -> String {
        let key = Uuid::new_v4();
        let mut frames = self
            .frames
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        frames.push_back((key, bytes));
        while frames.len() > 1
            && (frames.len() > LIMIT_FRAMES
                || frames.iter().map(|(_, bytes)| bytes.len()).sum::<usize>() > LIMIT_BYTES)
        {
            frames.pop_front();
        }
        format!("/index.html?r5-media={}", key.simple())
    }

    pub fn clear(&self) {
        self.frames
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    pub fn respond(&self, request: &Request<Vec<u8>>) -> Option<Response<Cow<'static, [u8]>>> {
        if request.uri().path() != "/index.html" {
            return None;
        }
        let key = request.uri().query()?.strip_prefix("r5-media=")?;
        let builder = Response::builder()
            .header(header::CACHE_CONTROL, "private, no-store")
            .header("Cross-Origin-Resource-Policy", "same-origin")
            .header("X-Content-Type-Options", "nosniff")
            .header("Content-Security-Policy", "default-src 'none'; sandbox");
        let empty = |builder: http::response::Builder, status| {
            Some(
                builder
                    .status(status)
                    .body(Cow::Borrowed(&[][..]))
                    .expect("static response"),
            )
        };
        if request.method() != Method::GET && request.method() != Method::HEAD {
            return empty(
                builder.header(header::ALLOW, "GET, HEAD"),
                StatusCode::METHOD_NOT_ALLOWED,
            );
        }
        let frames = self
            .frames
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let id = Uuid::try_parse(key).ok();
        let Some((_, bytes)) = frames.iter().find(|(stored, _)| Some(*stored) == id) else {
            return empty(builder, StatusCode::NOT_FOUND);
        };
        let builder = builder
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_TYPE, "image/png");
        let full = 0..bytes.len();
        let (builder, span) = match request.headers().get(header::RANGE) {
            Some(raw) => match raw
                .to_str()
                .ok()
                .and_then(|raw| byte_range(raw, bytes.len()))
            {
                Some(span) => (
                    builder.status(StatusCode::PARTIAL_CONTENT).header(
                        header::CONTENT_RANGE,
                        format!("bytes {}-{}/{}", span.start, span.end - 1, bytes.len()),
                    ),
                    span,
                ),
                None => {
                    return empty(
                        builder.header(header::CONTENT_RANGE, format!("bytes */{}", bytes.len())),
                        StatusCode::RANGE_NOT_SATISFIABLE,
                    );
                }
            },
            None => (builder.status(StatusCode::OK), full),
        };
        let builder = builder.header(header::CONTENT_LENGTH, span.len());
        if request.method() == Method::HEAD {
            return Some(
                builder
                    .body(Cow::Borrowed(&[][..]))
                    .expect("static response"),
            );
        }
        Some(
            builder
                .body(Cow::Owned(bytes[span].to_vec()))
                .expect("static response"),
        )
    }
}

#[cfg(test)]
#[path = "media_tests.rs"]
mod tests;
