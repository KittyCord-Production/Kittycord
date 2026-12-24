use super::rest::{Response, is_allowed_external_url};
use serde_json::Value;
#[cfg(any(not(test), not(feature = "quickjs")))]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use ureq::http::{Request, Uri};

type Result<T> = std::result::Result<T, String>;

#[cfg(any(not(test), not(feature = "quickjs")))]
pub(crate) fn dispatch(
    work: impl FnOnce() -> Result<Response> + Send + 'static,
    done: impl FnOnce(Result<Response>) + Send + 'static,
) {
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    if ACTIVE
        .try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < 16).then_some(n + 1))
        .is_err()
    {
        return done(Err("too many active HTTP requests".into()));
    }
    let callback = std::sync::Arc::new(std::sync::Mutex::new(Some(done)));
    let on_error = callback.clone();
    if std::thread::Builder::new()
        .name("equicord-fetch".into())
        .spawn(move || {
            let result = work();
            ACTIVE.fetch_sub(1, Ordering::Release);
            if let Some(done) = callback.lock().unwrap().take() {
                done(result);
            }
        })
        .is_err()
    {
        ACTIVE.fetch_sub(1, Ordering::Release);
        if let Some(done) = on_error.lock().unwrap().take() {
            done(Err("could not start HTTP request".into()));
        }
    }
}

pub(crate) fn origin(url: &str) -> Result<String> {
    if !is_allowed_external_url(url) || url.contains(['\\', '#']) {
        return Err("invalid external URL".into());
    }
    let uri = url.parse::<Uri>().map_err(|_| "invalid URL")?;
    let authority = uri.authority().ok_or("missing host")?.as_str();
    if authority.contains('@') || authority.contains('%') || uri.host().is_none_or(str::is_empty) {
        return Err("invalid host".into());
    }
    Ok(format!(
        "{}://{}",
        uri.scheme_str().ok_or("missing scheme")?,
        authority.to_ascii_lowercase()
    ))
}

pub(crate) enum Mode {
    External,
    Download,
    #[cfg(not(feature = "quickjs"))]
    Plugin,
}

pub(crate) fn send(request: &Value, body: Option<(Vec<u8>, &'static str)>, mode: Mode) -> Result<Response> {
    let url = request["path"].as_str().ok_or("missing URL")?;
    origin(url)?;
    let method = request["method"].as_str().unwrap_or("GET");
    if !matches!(method, "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS") {
        return Err("unsupported HTTP method".into());
    }
    if body.is_some() && matches!(method, "GET" | "HEAD") {
        return Err("GET and HEAD cannot have a body".into());
    }
    let mut builder = Request::builder().method(method).uri(url);
    let mut has_type = false;
    if let Some(headers) = request["headers"].as_object() {
        for (name, value) in headers {
            match name.to_ascii_lowercase().as_str() {
                "host"
                | "connection"
                | "transfer-encoding"
                | "content-length"
                | "upgrade"
                | "proxy-authorization"
                | "proxy-connection" => return Err("reserved HTTP header".into()),
                "content-type" => has_type = true,
                _ => {}
            }
            builder = builder.header(name, value.as_str().ok_or("expected a header string")?);
        }
    }
    let (timeout, limit) = match mode {
        #[cfg(not(feature = "quickjs"))]
        Mode::Plugin => (Duration::from_millis(1500), 2 << 20),
        _ => (Duration::from_secs(15), 10 << 20),
    };
    let follow = matches!(mode, Mode::Download)
        && url.starts_with("https://")
        && method == "GET"
        && body.is_none()
        && request["headers"].is_null();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .https_only(follow)
        .max_redirects(if follow { 5 } else { 0 })
        .http_status_as_error(false)
        .proxy(None)
        .build()
        .into();
    let response = if let Some((bytes, content_type)) = body {
        if !has_type {
            builder = builder.header("content-type", content_type);
        }
        agent.run(builder.body(bytes).map_err(|_| "invalid HTTP request")?)
    } else {
        agent.run(builder.body(()).map_err(|_| "invalid HTTP request")?)
    };
    let mut response = response.map_err(|_| "HTTP request failed")?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(key, value)| Some((key.as_str().to_owned(), value.to_str().ok()?.to_owned())))
        .collect();
    let bytes = response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|_| "could not read HTTP response within the limit")?;
    Ok(Response {
        status,
        headers,
        text: String::from_utf8_lossy(&bytes).into_owned(),
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn origins_exclude_credentials_and_preserve_ports() {
        assert_eq!(
            origin("https://EXAMPLE.test:8443/path?q").unwrap(),
            "https://example.test:8443"
        );
        for url in [
            "http://example.test/",
            "https://name@example.test/",
            "https://example.test\\@other.test/",
            "file:///tmp/a",
        ] {
            assert!(origin(url).is_err(), "{url}");
        }
    }

    #[test]
    fn post_preserves_headers_and_limits_response_size() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/settings", server.server_addr());
        let fixture = std::thread::spawn(move || {
            let mut req = server.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
            assert_eq!(req.method().as_str(), "POST");
            assert!(
                req.headers()
                    .iter()
                    .any(|h| h.field.equiv("content-type") && h.value.as_str() == "application/json")
            );
            let mut body = String::new();
            req.as_reader().read_to_string(&mut body).unwrap();
            assert_eq!(body, r#"{"test":true}"#);
            req.respond(
                tiny_http::Response::from_string("ok")
                    .with_header(tiny_http::Header::from_bytes("ETag", "42").unwrap()),
            )
            .unwrap();
            let req = server.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
            let _ = req.respond(tiny_http::Response::from_data(vec![0; (10 << 20) + 1]));
        });
        let input = json!({"method":"POST","path":url});
        let result = send(
            &input,
            Some((br#"{"test":true}"#.to_vec(), "application/json")),
            Mode::External,
        )
        .unwrap();
        assert_eq!(result.headers["etag"], "42");
        assert_eq!(result.text, "ok");
        assert!(send(&json!({"path":url}), None, Mode::External).is_err());
        fixture.join().unwrap();
    }
}
