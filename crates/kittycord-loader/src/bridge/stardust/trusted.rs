use super::{TASK_LIMIT, Worker, host};
use crate::api::{fetch::origin, rest::Response};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

type Reply = Result<Response, String>;

struct Job {
    request: Value,
    deadline: Instant,
    reply: SyncSender<Reply>,
}

struct Service {
    executable: PathBuf,
    queue: SyncSender<Job>,
    closing: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

static SERVICE: Mutex<Option<Service>> = Mutex::new(None);

fn public_get(request: Value) -> Result<Value, String> {
    if request.get("method").is_some_and(|m| m != "GET") || !request["body"].is_null() {
        return Err("expected a public GET request".into());
    }
    let url = request["path"].as_str().ok_or("missing fetch URL")?;
    origin(url)?;
    if url.len() > 8192 {
        return Err("fetch URL too long".into());
    }
    let mut headers = json!({});
    if let Some(input) = request.get("headers") {
        for (name, value) in input.as_object().ok_or("expected HTTP headers")? {
            let name = name.to_ascii_lowercase();
            if !matches!(name.as_str(), "accept" | "user-agent" | "cache-control")
                || !headers[&name].is_null()
                || !value
                    .as_str()
                    .is_some_and(|s| s.len() <= 4096 && !s.chars().any(char::is_control))
            {
                return Err("invalid public fetch header".into());
            }
            headers[name] = value.clone();
        }
    }
    Ok(json!({"method":"GET","path":url,"headers":headers,"body":null}))
}

struct Session {
    client: Worker,
    grant: Arc<Mutex<Option<(Instant, Value)>>>,
}

impl Session {
    fn get(session: &mut Option<Self>, path: &Path, request: Value, deadline: Instant) -> Reply {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("fetch timed out")?;
        if session.is_none() {
            let grant = Arc::new(Mutex::new(None::<(Instant, Value)>));
            let expected = grant.clone();
            let client = Worker::start_with_host(
                path,
                r#"definePlugin({async get(request) {
                    const response = await fetch(request.path, { headers: request.headers });
                    return {
                        status: response.status,
                        headers: Object.fromEntries(response.headers.entries()),
                        body: (await response.bytes()).toBase64()
                    };
                }})"#,
                &json!({}),
                remaining,
                include_str!("fetch.js"),
                &["host.fetch"],
                move |method, args| {
                    let [actual] = args else {
                        return Err("invalid fetch arguments".into());
                    };
                    let Some((deadline, allowed)) = expected.lock().unwrap_or_else(|e| e.into_inner()).take() else {
                        return Err("unexpected public fetch request".into());
                    };
                    if method != "host.fetch" || actual != &allowed || Instant::now() >= deadline {
                        return Err("unexpected public fetch request".into());
                    }
                    host::fetch(actual, |_, url| allowed["path"] == url)
                },
            )
            .map_err(|e| e.to_string())?;
            *session = Some(Self { client, grant });
        }
        let Self { client, grant } = session.as_mut().ok_or("missing fetch worker")?;
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("fetch timed out")?;
        *grant.lock().unwrap_or_else(|e| e.into_inner()) = Some((deadline, request.clone()));
        let answer = client.call("get", &[request], remaining).map_err(|e| e.to_string())?;
        if grant.lock().unwrap_or_else(|e| e.into_inner()).take().is_some() {
            return Err("missing fetch request".into());
        }
        let bytes = STANDARD
            .decode(answer["body"].as_str().ok_or("missing fetch body")?)
            .map_err(|_| "invalid fetch body")?;
        let headers = serde_json::from_value(answer["headers"].clone()).map_err(|_| "invalid fetch headers")?;
        let status = answer["status"]
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .ok_or("invalid HTTP status")?;
        Ok(Response {
            status,
            headers,
            text: String::from_utf8_lossy(&bytes).into_owned(),
            bytes,
        })
    }
}

impl Service {
    fn start(executable: &Path) -> Result<Self, String> {
        let (queue, jobs) = sync_channel::<Job>(8);
        let closing = Arc::new(AtomicBool::new(false));
        let stop = closing.clone();
        let path = executable.to_owned();
        let thread = std::thread::Builder::new()
            .name("equicord-public-fetch".into())
            .spawn(move || {
                let mut session = None;
                while let Ok(Job {
                    request,
                    deadline,
                    reply,
                }) = jobs.recv()
                {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if deadline <= Instant::now() {
                        continue;
                    }
                    let result = Session::get(&mut session, &path, request, deadline);
                    let failed = result.is_err();
                    let _ = reply.try_send(result);
                    if failed {
                        session = None;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            executable: executable.to_owned(),
            queue,
            closing,
            thread,
        })
    }
}

pub(super) fn fetch(executable: &Path, request: Value) -> Reply {
    let deadline = Instant::now() + TASK_LIMIT;
    let request = public_get(request)?;
    let (reply, received) = sync_channel(1);
    {
        let mut state = SERVICE.lock().unwrap_or_else(|e| e.into_inner());
        if state.as_ref().is_none_or(|service| service.thread.is_finished()) {
            *state = Some(Service::start(executable)?);
        }
        let service = state.as_ref().ok_or("missing fetch service")?;
        if service.executable != executable {
            return Err("public fetch worker path changed".into());
        }
        service
            .queue
            .try_send(Job {
                request,
                deadline,
                reply,
            })
            .map_err(|_| "public fetch queue unavailable")?;
    }
    received
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|e| e.to_string())?
}

pub(super) fn shutdown() {
    let mut state = SERVICE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(service) = state.take() {
        service.closing.store(true, Ordering::Release);
        drop(service.queue);
        let _ = service.thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_fetch_rejects_private_headers_and_request_bodies() {
        let url = "https://example.test/config";
        for request in [
            json!({"path":url,"headers":{"Authorization":"test"}}),
            json!({"path":url,"headers":{"cOoKie":"test"}}),
            json!({"path":url,"headers":{"Accept":"x","accept":"y"}}),
            json!({"path":url,"method":"POST"}),
            json!({"path":url,"body":"data"}),
            json!({"path":"https://name@example.test/config"}),
        ] {
            assert!(public_get(request).is_err());
        }
    }

    #[test]
    #[ignore = "requires a built worker"]
    fn public_fetch_reuses_the_worker() {
        let exe = PathBuf::from(std::env::var_os("STARDUST_TEST_WORKER").unwrap());
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr());
        let fixture = std::thread::spawn(move || {
            for path in ["/first", "/second"] {
                let req = server.recv_timeout(TASK_LIMIT * 3).unwrap().unwrap();
                assert_eq!(req.url(), path);
                let has_header = req
                    .headers()
                    .iter()
                    .any(|h| h.field.equiv("Cache-Control") && h.value.as_str() == "no-cache");
                assert_eq!(has_header, path == "/first");
                req.respond(tiny_http::Response::from_data(vec![0, 255])).unwrap();
            }
        });
        let mut session = None;
        let first = public_get(json!({"path":format!("{url}/first"),"headers":{"Cache-Control":"no-cache","User-Agent":"Kittycord","Accept":"application/json"}})).unwrap();
        let second = public_get(json!({"path":format!("{url}/second")})).unwrap();
        let response = Session::get(&mut session, &exe, first, Instant::now() + TASK_LIMIT).unwrap();
        assert_eq!(response.bytes, [0, 255]);
        let grant = session.as_ref().unwrap().grant.clone();
        let response = Session::get(&mut session, &exe, second, Instant::now() + TASK_LIMIT).unwrap();
        assert_eq!(response.bytes, [0, 255]);
        assert!(Arc::ptr_eq(&grant, &session.as_ref().unwrap().grant));
        assert!(grant.lock().unwrap().is_none());
        fixture.join().unwrap();
    }
}
