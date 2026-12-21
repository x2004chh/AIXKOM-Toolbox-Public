use super::*;

#[test]
fn serves_only_published_frames_and_handles_single_ranges() {
    let media = PreviewMedia::default();
    let url = media.publish_png(b"0123456789".to_vec());
    let request = |method: Method, path: &str, range: Option<&str>| {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(range) = range {
            request = request.header(header::RANGE, range);
        }
        media.respond(&request.body(Vec::new()).unwrap()).unwrap()
    };
    let full = request(Method::GET, &url, None);
    assert_eq!(full.status(), StatusCode::OK);
    assert_eq!(full.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(&**full.body(), b"0123456789");
    let partial = request(Method::GET, &url, Some("bytes=1-2"));
    assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(partial.headers()[header::CONTENT_RANGE], "bytes 1-2/10");
    assert_eq!(&**partial.body(), b"12");
    let head = request(Method::HEAD, &url, None);
    assert_eq!(head.headers()[header::CONTENT_LENGTH], "10");
    assert!(head.body().is_empty());
    for input in ["bytes=10-", "bytes=3-1", "bytes=-0", "bytes=1-2,4-7"] {
        let invalid = request(Method::GET, &url, Some(input));
        assert_eq!(invalid.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(invalid.headers()[header::CONTENT_RANGE], "bytes */10");
    }
    assert_eq!(
        request(Method::POST, &url, None).status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    assert_eq!(
        request(Method::GET, "/index.html?r5-media=file%3A%2F%2Ftest", None).status(),
        StatusCode::NOT_FOUND
    );
    for _ in 0..LIMIT_FRAMES {
        media.publish_png(b"new".to_vec());
    }
    assert_eq!(
        request(Method::GET, &url, None).status(),
        StatusCode::NOT_FOUND
    );
    let newest = media.publish_png(vec![42]);
    media.clear();
    assert_eq!(
        request(Method::GET, &newest, None).status(),
        StatusCode::NOT_FOUND
    );
}
