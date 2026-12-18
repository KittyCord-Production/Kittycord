#![cfg_attr(not(all(windows, target_arch = "x86_64")), allow(dead_code))]
#[cfg(all(windows, target_arch = "x86_64"))]
use std::cell::RefCell;
use std::collections::BTreeMap;
#[cfg(all(windows, target_arch = "x86_64"))]
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
#[cfg(all(windows, target_arch = "x86_64"))]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use regex_lite::Regex;
use serde_json::{Value, json};

use crate::api::gateway::Verdict;
use crate::log;
use crate::utils::image::Image;

const EVENT: &str = "equicord:rest-after";
const MAX_BODY: usize = 1 << 20;
const MAX_HEADERS: usize = 256;
const MAX_HEADER_VALUE: usize = 8192;
const MAX_URL: usize = 8192;
const PENDING_RESULT: u64 = u64::MAX - 1;
const ERROR_RESULT: u64 = u64::MAX;

#[derive(Debug, Clone)]
pub(crate) struct RequestInfo {
    method: &'static str,
    path: String,
}

pub(crate) struct ResponseFilter {
    method: Option<String>,
    prefix: Option<String>,
    regex: Option<Regex>,
}

impl ResponseFilter {
    fn parse(spec: &Value) -> Result<Self, String> {
        let spec = match spec {
            Value::String(text) if text.starts_with('/') => json!({ "prefix": text }),
            Value::String(text) => json!({ "regex": text }),
            other => other.clone(),
        };
        let object = spec.as_object().ok_or("the filter must be an object")?;
        let field = |name: &str| match object.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(format!("the {name} filter must be a string")),
        };
        let prefix = field("prefix")?;
        let source = field("regex")?;
        let method = field("method")?;
        if prefix.is_none() && source.is_none() {
            return Err("a response filter needs a prefix or a regex".to_owned());
        }
        if let Some(prefix) = &prefix
            && (prefix.is_empty() || !prefix.starts_with('/') || prefix.len() > 1024)
        {
            return Err("a response prefix must be an API path starting with / and at most 1024 bytes".to_owned());
        }
        let regex = source
            .map(|source| {
                if source.len() > 1024 {
                    return Err("a response regex is at most 1024 bytes".to_owned());
                }
                Regex::new(&source).map_err(|err| format!("invalid response regex: {err}"))
            })
            .transpose()?;
        if let Some(method) = &method
            && (method.is_empty() || method.len() > 16 || !method.bytes().all(|byte| byte.is_ascii_alphabetic()))
        {
            return Err("a response method must be letters".to_owned());
        }
        Ok(ResponseFilter { method, prefix, regex })
    }

    pub(crate) fn matches(&self, url: &str, method: &str) -> bool {
        self.method
            .as_ref()
            .is_none_or(|expected| expected.eq_ignore_ascii_case(method))
            && self
                .prefix
                .as_ref()
                .is_none_or(|prefix| url.starts_with(prefix.as_str()))
            && self.regex.as_ref().is_none_or(|regex| regex.is_match(url))
    }
}

struct FilterEntry {
    id: u32,
    owner: String,
    filter: ResponseFilter,
}

static FILTERS: Mutex<Vec<FilterEntry>> = Mutex::new(Vec::new());
static NEXT_FILTER: AtomicU32 = AtomicU32::new(1);
static FILTER_COUNT: AtomicUsize = AtomicUsize::new(0);

fn lock_filters() -> std::sync::MutexGuard<'static, Vec<FilterEntry>> {
    FILTERS.lock().unwrap_or_else(|error| error.into_inner())
}

pub(crate) fn register(owner: &str, spec: &str) -> Result<u32, String> {
    let spec: Value = serde_json::from_str(spec).map_err(|_| "the filter is not valid JSON".to_owned())?;
    let filter = ResponseFilter::parse(&spec)?;
    let id = NEXT_FILTER.fetch_add(1, Ordering::Relaxed);
    let mut entries = lock_filters();
    entries.push(FilterEntry {
        id,
        owner: owner.to_owned(),
        filter,
    });
    FILTER_COUNT.store(entries.len(), Ordering::Release);
    Ok(id)
}

pub(crate) fn remove(owner: &str, id: u32) {
    let mut entries = lock_filters();
    entries.retain(|entry| entry.id != id || entry.owner != owner);
    FILTER_COUNT.store(entries.len(), Ordering::Release);
}

pub(crate) fn clear_owner(owner: &str) {
    let mut entries = lock_filters();
    entries.retain(|entry| entry.owner != owner);
    FILTER_COUNT.store(entries.len(), Ordering::Release);
}

fn has_filters() -> bool {
    FILTER_COUNT.load(Ordering::Acquire) > 0
}

fn matches(url: &str, method: &str) -> bool {
    if !has_filters() {
        return false;
    }
    lock_filters().iter().any(|entry| entry.filter.matches(url, method))
}

pub(crate) fn private_path(path: &str) -> bool {
    path == "/auth" || path.starts_with("/auth/") || path == "/oauth2" || path.starts_with("/oauth2/")
}

pub(crate) fn should_intercept(path: &str, method: &str) -> bool {
    !private_path(path) && matches(path, method)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Edit {
    status: Option<u16>,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn valid_header_value(value: &str) -> bool {
    value.len() <= MAX_HEADER_VALUE && value.bytes().all(|byte| byte == b'\t' || (0x20..=0x7e).contains(&byte))
}

fn validate_header(name: &str, value: &str) -> Result<(), String> {
    if !valid_header_name(name) {
        return Err("a response header name is not valid".to_owned());
    }
    if !valid_header_value(value) {
        return Err("a response header value is not valid".to_owned());
    }
    Ok(())
}

fn decode_base64(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(4)
        || text
            .bytes()
            .any(|byte| !matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' | b'='))
    {
        return Err("the replacement response body is not valid base64".to_owned());
    }
    if let Some(padding) = text.find('=')
        && (text.len() - padding > 2 || text[padding..].bytes().any(|byte| byte != b'='))
    {
        return Err("the replacement response body is not valid base64".to_owned());
    }
    Ok(crate::bridge::b64_decode(text))
}

fn parse_patch(
    value: &Value,
    status: u16,
    headers: &BTreeMap<String, String>,
    body: &[u8],
) -> Result<Option<Edit>, String> {
    let object = value
        .as_object()
        .ok_or("the response hook returned something other than an object")?;
    let mut edit = Edit::default();
    if let Some(value) = object.get("status") {
        let new_status = value
            .as_u64()
            .and_then(|value| u16::try_from(value).ok())
            .filter(|value| (100..=599).contains(value))
            .ok_or("the response hook returned an invalid status")?;
        if new_status != status {
            edit.status = Some(new_status);
        }
    }
    if let Some(value) = object.get("headers") {
        let map = value.as_object().ok_or("the response hook returned invalid headers")?;
        if map.len() > MAX_HEADERS {
            return Err("the response hook returned too many headers".to_owned());
        }
        let mut changed = BTreeMap::new();
        for (name, value) in map {
            let value = value.as_str().ok_or("a response header value is not a string")?;
            let name = name.to_ascii_lowercase();
            validate_header(&name, value)?;
            if headers.get(&name).map(String::as_str) != Some(value) {
                changed.insert(name, value.to_owned());
            }
        }
        edit.headers = changed.into_iter().collect();
    }
    let text = object.get("body");
    let encoded = object.get("bodyBase64");
    let new_body = match (text, encoded) {
        (None, None) => None,
        (Some(Value::String(text)), None) => Some(text.as_bytes().to_vec()),
        (None, Some(Value::String(encoded))) => Some(decode_base64(encoded)?),
        (Some(Value::String(_)), Some(_)) => return Err("the response hook returned two bodies".to_owned()),
        _ => return Err("the response hook returned an invalid body".to_owned()),
    };
    if let Some(new_body) = new_body {
        if new_body.len() > MAX_BODY {
            return Err(format!("the replacement response body is larger than {MAX_BODY} bytes"));
        }
        if new_body != body {
            edit.body = Some(new_body);
        }
    }
    if edit.status.is_none() && edit.headers.is_empty() && edit.body.is_none() {
        return Ok(None);
    }
    Ok(Some(edit))
}

fn payload_json(request: &RequestInfo, status: u16, headers: &BTreeMap<String, String>, body: &[u8]) -> String {
    let mut payload = serde_json::Map::new();
    payload.insert("url".to_owned(), Value::String(request.path.clone()));
    payload.insert("method".to_owned(), Value::String(request.method.to_owned()));
    payload.insert("status".to_owned(), json!(status));
    payload.insert("headers".to_owned(), serde_json::to_value(headers).unwrap_or_default());
    payload.insert(
        "contentType".to_owned(),
        Value::String(headers.get("content-type").cloned().unwrap_or_default()),
    );
    match std::str::from_utf8(body) {
        Ok(text) => {
            payload.insert("body".to_owned(), Value::String(text.to_owned()));
        }
        Err(_) => {
            payload.insert("bodyBase64".to_owned(), Value::String(crate::bridge::b64_encode(body)));
        }
    }
    Value::Object(payload).to_string()
}

fn intercept_response(
    request: &RequestInfo,
    status: u16,
    headers: &BTreeMap<String, String>,
    body: &[u8],
    ask: impl FnOnce(String) -> Option<Verdict>,
) -> Option<Edit> {
    if request.path.len() > MAX_URL || body.len() > MAX_BODY || private_path(&request.path) {
        return None;
    }
    let payload = payload_json(request, status, headers, body);
    match ask(payload) {
        Some(Verdict::Replace(json)) => {
            let value = match serde_json::from_str::<Value>(&json) {
                Ok(value) => value,
                Err(_) => {
                    log("rest: response hook returned malformed JSON, the response passes through");
                    return None;
                }
            };
            match parse_patch(&value, status, headers, body) {
                Ok(edit) => edit,
                Err(err) => {
                    log(&format!(
                        "rest: response hook returned an invalid change, the response passes through: {err}"
                    ));
                    None
                }
            }
        }
        Some(Verdict::Drop) => {
            log("rest: response hook cancelled a response, the response passes through");
            None
        }
        _ => None,
    }
}

#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
struct RawResult([u64; 16]);

fn transport_ready(out: &RawResult) -> bool {
    out.0[0] != PENDING_RESULT && out.0[0] != ERROR_RESULT
}

fn read_status(out: &RawResult) -> u16 {
    (out.0[15] & 0xffff) as u16
}

fn write_status(out: &mut RawResult, status: u16) {
    out.0[15] = (out.0[15] & !0xffff) | u64::from(status);
}

fn api_path(url: &str) -> Option<&str> {
    if url.starts_with('/') && !url.starts_with("//") {
        return Some(url);
    }
    let rest = url.strip_prefix("https://")?;
    let at = rest.find("/api/v")? + "/api/v".len();
    let after = &rest[at..];
    let digits = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
    if digits == 0 {
        return None;
    }
    let path = &after[digits..];
    path.starts_with('/').then_some(path)
}

#[cfg(all(windows, target_arch = "x86_64"))]
struct Hooks {
    external: super::native::External,
    box_drop: usize,
}

#[cfg(all(windows, target_arch = "x86_64"))]
static HOOKS: OnceLock<Hooks> = OnceLock::new();

#[cfg(all(windows, target_arch = "x86_64"))]
enum BodyPlan {
    None,
    InPlace {
        ptr: *mut u8,
        len: usize,
    },
    Replace {
        new_ptr: *mut u8,
        new_len: usize,
        old_ptr: *mut u8,
        old_cap: usize,
        old_len: usize,
    },
}

#[cfg(all(windows, target_arch = "x86_64"))]
impl BodyPlan {
    fn prepare(out: &RawResult, new: &[u8]) -> Result<BodyPlan, String> {
        let old_cap = out.0[12] as usize;
        let old_ptr = out.0[13] as *mut u8;
        let old_len = out.0[14] as usize;
        if old_len > old_cap || (old_cap > 0 && old_ptr.is_null()) {
            return Err("the response body shape is invalid".to_owned());
        }
        if new.len() == old_len
            && (new.is_empty()
                || (!old_ptr.is_null() && unsafe { std::slice::from_raw_parts(old_ptr, old_len) } == new))
        {
            return Ok(BodyPlan::None);
        }
        if new.len() <= old_cap && (new.is_empty() || !old_ptr.is_null()) {
            return Ok(BodyPlan::InPlace {
                ptr: old_ptr,
                len: new.len(),
            });
        }
        let new_ptr = crate::components::gpui::allocate(1, new.len());
        if new_ptr.is_null() {
            return Err("no memory for the replacement response body".to_owned());
        }
        unsafe { std::ptr::copy_nonoverlapping(new.as_ptr(), new_ptr, new.len()) };
        Ok(BodyPlan::Replace {
            new_ptr,
            new_len: new.len(),
            old_ptr,
            old_cap,
            old_len,
        })
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn commit_body(out: &mut RawResult, plan: BodyPlan, new: &[u8], hooks: &Hooks) {
    match plan {
        BodyPlan::None => {}
        BodyPlan::InPlace { ptr, len } => {
            if len > 0 {
                unsafe { std::ptr::copy_nonoverlapping(new.as_ptr(), ptr, len) };
            }
            out.0[14] = len as u64;
        }
        BodyPlan::Replace {
            new_ptr,
            new_len,
            old_ptr,
            old_cap,
            old_len,
        } => {
            if old_cap > 0 && !old_ptr.is_null() {
                let mut dummy = [0u64; 16];
                let new_map: extern "C-unwind" fn(*mut u64) -> *mut u64 =
                    unsafe { std::mem::transmute(hooks.external.header_map) };
                new_map(dummy.as_mut_ptr());
                dummy[12] = old_cap as u64;
                dummy[13] = old_ptr as usize as u64;
                dummy[14] = old_len as u64;
                let drop: extern "C-unwind" fn(*mut u64) = unsafe { std::mem::transmute(hooks.external.response_drop) };
                drop(dummy.as_mut_ptr());
            }
            out.0[12] = new_len as u64;
            out.0[13] = new_ptr as usize as u64;
            out.0[14] = new_len as u64;
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn apply_edit(out: &mut RawResult, edit: &Edit, hooks: &Hooks) {
    let plan = match &edit.body {
        Some(body) => match catch_unwind(AssertUnwindSafe(|| BodyPlan::prepare(out, body))) {
            Ok(Ok(plan)) => plan,
            Ok(Err(err)) => {
                log(&format!("rest: {err}, the response passes through"));
                return;
            }
            Err(_) => {
                log("rest: response body replacement panicked, the response passes through");
                return;
            }
        },
        None => BodyPlan::None,
    };
    for (name, value) in &edit.headers {
        let insert: extern "C-unwind" fn(*mut u64, *const u8, usize, *const u8, usize) =
            unsafe { std::mem::transmute(hooks.external.insert) };
        insert(
            out.0.as_mut_ptr(),
            name.as_ptr(),
            name.len(),
            value.as_ptr(),
            value.len(),
        );
    }
    if let Some(status) = edit.status {
        write_status(out, status);
    }
    if let Some(body) = &edit.body {
        commit_body(out, plan, body, hooks);
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn handle_ready(out: &mut RawResult, request: &RequestInfo) {
    if !transport_ready(out) {
        return;
    }
    let Some(hooks) = HOOKS.get() else {
        return;
    };
    if !crate::api::gateway::has_before(EVENT) || !should_intercept(&request.path, request.method) {
        return;
    }
    let status = read_status(out);
    let old_cap = out.0[12] as usize;
    let old_ptr = out.0[13] as usize;
    let old_len = out.0[14] as usize;
    if old_len > MAX_BODY || old_len > old_cap || (old_cap > 0 && old_ptr == 0) {
        return;
    }
    let body = if old_len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(old_ptr as *const u8, old_len) }.to_vec()
    };
    let headers = unsafe { super::native::read_header_map(&hooks.external, out.0.as_ptr()) };
    if headers.len() > MAX_HEADERS || headers.values().any(|value| value.len() > MAX_HEADER_VALUE) {
        return;
    }
    let edit = intercept_response(request, status, &headers, &body, |payload| {
        crate::api::gateway::local(EVENT, payload)
    });
    let Some(edit) = edit else {
        return;
    };
    apply_edit(out, &edit, hooks);
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn request_info(request: *const u8) -> Option<RequestInfo> {
    if request.is_null() {
        return None;
    }
    let cap = unsafe { (request.add(0x98) as *const usize).read_unaligned() };
    let ptr = unsafe { (request.add(0xa0) as *const usize).read_unaligned() };
    let len = unsafe { (request.add(0xa8) as *const usize).read_unaligned() };
    if len == 0 || len > 4096 || len > cap || ptr == 0 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    let url = std::str::from_utf8(bytes).ok()?;
    let path = api_path(url)?;
    let code = unsafe { request.add(0xd0).read() };
    let method = match code {
        0 => "OPTIONS",
        1 => "GET",
        2 => "POST",
        3 => "PUT",
        4 => "DELETE",
        5 => "HEAD",
        6 => "TRACE",
        7 => "CONNECT",
        8 => "PATCH",
        9 => "QUERY",
        _ => return None,
    };
    Some(RequestInfo {
        method,
        path: path.to_owned(),
    })
}

#[cfg(all(windows, target_arch = "x86_64"))]
struct ResponseFuture {
    inner_data: usize,
    inner_vtable: usize,
    request: RequestInfo,
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) struct ResponseFutureLocation {
    boxer: usize,
    vtable: usize,
    poll: usize,
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn valid_vtable(image: &Image, vtable: usize) -> Option<usize> {
    if vtable == 0 || !vtable.is_multiple_of(8) {
        return None;
    }
    let slot = |at: usize| image.read_uint(vtable.checked_add(at)?, 8);
    let (drop, size, align, poll) = (slot(0)?, slot(8)?, slot(16)?, slot(24)?);
    let is_function = |at: usize| image.function_bounds(at).is_some_and(|(start, _)| start == at);
    if !is_function(drop)
        || !is_function(poll)
        || !(8..=0x4000).contains(&size)
        || !align.is_power_of_two()
        || align > 64
    {
        return None;
    }
    Some(poll)
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn locate_response_future(image: &Image, execute: usize) -> Result<ResponseFutureLocation, String> {
    let mut found = Vec::new();
    for callee in image.callees(execute, super::native::CALLEES) {
        let Some((start, end)) = image.function_bounds(callee).filter(|&(start, _)| start == callee) else {
            continue;
        };
        let insns = super::native::decoded(image, start, end);
        for (index, ins) in insns.iter().enumerate() {
            let address = match ins.code() {
                iced_x86::Code::Lea_r64_m if ins.is_ip_rel_memory_operand() => ins.ip_rel_memory_address() as usize,
                _ => continue,
            };
            if ins.op0_kind() != iced_x86::OpKind::Register || ins.op0_register() != iced_x86::Register::RDX {
                continue;
            }
            let clean = {
                let mut returns = false;
                for next in &insns[index + 1..] {
                    match next.flow_control() {
                        iced_x86::FlowControl::Next => {}
                        iced_x86::FlowControl::Return => {
                            returns = true;
                            break;
                        }
                        _ => break,
                    }
                }
                returns
            };
            if !clean {
                continue;
            }
            let Some(poll) = valid_vtable(image, address) else {
                continue;
            };
            found.push((callee, address, poll));
        }
    }
    found.sort_unstable();
    found.dedup();
    match found.as_slice() {
        [only] => Ok(ResponseFutureLocation {
            boxer: only.0,
            vtable: only.1,
            poll: only.2,
        }),
        found => Err(format!("response future vtable not unique ({} matches)", found.len())),
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
thread_local! {
    static PENDING_RESPONSE: RefCell<Option<RequestInfo>> = const { RefCell::new(None) };
}

#[cfg(all(windows, target_arch = "x86_64"))]
extern "C" fn execute_pre(_client: usize, request: usize) -> bool {
    if !has_filters() || !crate::api::gateway::has_before(EVENT) {
        return false;
    }
    let prepared = catch_unwind(AssertUnwindSafe(|| {
        let info = request_info(request as *const u8)?;
        should_intercept(&info.path, info.method).then_some(info)
    }));
    match prepared {
        Ok(Some(info)) => {
            PENDING_RESPONSE.with(|slot| *slot.borrow_mut() = Some(info));
            true
        }
        Ok(None) => false,
        Err(_) => {
            log("rest: response request check panicked, the request is left alone");
            false
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
extern "C" fn execute_post(data: usize, vtable: usize, out: *mut [usize; 2]) {
    unsafe {
        *out = [data, vtable];
    }
    let pending = catch_unwind(AssertUnwindSafe(|| {
        PENDING_RESPONSE.with(|slot| slot.borrow_mut().take())
    }))
    .ok()
    .flatten();
    let Some(request) = pending else {
        return;
    };
    if data == 0 || vtable == 0 {
        return;
    }
    let wrapped = catch_unwind(AssertUnwindSafe(|| {
        Box::into_raw(Box::new(ResponseFuture {
            inner_data: data,
            inner_vtable: vtable,
            request,
        }))
    }));
    match wrapped {
        Ok(ptr) => unsafe {
            *out = [ptr as usize, &RESPONSE_FUTURE_VTABLE as *const _ as usize];
        },
        Err(_) => log("rest: could not wrap a response future, the response passes through"),
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
type InnerPoll = unsafe extern "C" fn(usize, usize) -> RawResult;

#[cfg(all(windows, target_arch = "x86_64"))]
#[repr(C)]
struct ResponseFutureVtable {
    drop: extern "C" fn(usize),
    size: usize,
    align: usize,
    poll: unsafe extern "C" fn(usize, usize) -> RawResult,
}

#[cfg(all(windows, target_arch = "x86_64"))]
static RESPONSE_FUTURE_VTABLE: ResponseFutureVtable = ResponseFutureVtable {
    drop: response_future_drop,
    size: 0,
    align: 8,
    poll: response_future_poll,
};

#[cfg(all(windows, target_arch = "x86_64"))]
extern "C" fn response_future_drop(data: usize) {
    if data == 0 {
        return;
    }
    let wrapper = unsafe { Box::from_raw(data as *mut ResponseFuture) };
    if wrapper.inner_data != 0
        && let Some(hooks) = HOOKS.get()
    {
        let pair = [wrapper.inner_data, wrapper.inner_vtable];
        let drop: extern "C-unwind" fn(*const [usize; 2]) = unsafe { std::mem::transmute(hooks.box_drop) };
        let _ = catch_unwind(AssertUnwindSafe(|| drop(&pair)));
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
unsafe extern "C" fn response_future_poll(data: usize, cx: usize) -> RawResult {
    let wrapper = unsafe { &mut *(data as *mut ResponseFuture) };
    let poll_addr = unsafe { *((wrapper.inner_vtable + 0x18) as *const usize) };
    let inner_poll: InnerPoll = unsafe { std::mem::transmute(poll_addr) };
    let mut out = unsafe { inner_poll(wrapper.inner_data, cx) };
    if catch_unwind(AssertUnwindSafe(|| handle_ready(&mut out, &wrapper.request))).is_err() {
        log("rest: response hook panicked, the response passes through");
    }
    out
}

#[cfg(all(windows, target_arch = "x86_64"))]
static EXECUTE_TRAMP: AtomicUsize = AtomicUsize::new(0);

#[cfg(all(windows, target_arch = "x86_64"))]
unsafe extern "C" {
    fn eq_rest_response_execute();
}

#[cfg(all(windows, target_arch = "x86_64"))]
core::arch::global_asm!(
    ".globl eq_rest_response_execute",
    ".p2align 4",
    "eq_rest_response_execute:",
    "    sub rsp, 0x38",
    "    mov [rsp + 0x20], rcx",
    "    mov [rsp + 0x28], rdx",
    "    call {pre}",
    "    mov [rsp + 0x30], al",
    "    mov rcx, [rsp + 0x20]",
    "    mov rdx, [rsp + 0x28]",
    "    call qword ptr [rip + {original}]",
    "    mov [rsp + 0x20], rax",
    "    mov [rsp + 0x28], rdx",
    "    cmp byte ptr [rsp + 0x30], 0",
    "    je 2f",
    "    mov rcx, [rsp + 0x20]",
    "    mov rdx, [rsp + 0x28]",
    "    lea r8, [rsp + 0x20]",
    "    call {post}",
    "2:",
    "    mov rax, [rsp + 0x20]",
    "    mov rdx, [rsp + 0x28]",
    "    add rsp, 0x38",
    "    ret",
    pre = sym execute_pre,
    post = sym execute_post,
    original = sym EXECUTE_TRAMP,
);

pub fn install(image: &Image) -> String {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        install_response_hook(image)
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = image;
        "responses: not available on this platform yet".to_owned()
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn install_response_hook(image: &Image) -> String {
    let native = match super::native::resolved(image) {
        Ok(native) => native,
        Err(err) => return format!("responses: {err}"),
    };
    let external = match super::native::resolve_external(image, native.box_drop) {
        Ok(external) => external,
        Err(err) => return format!("responses: {err}"),
    };
    let location = match locate_response_future(image, external.execute) {
        Ok(location) => location,
        Err(err) => return format!("responses: {err}"),
    };
    let execute = external.execute;
    if HOOKS
        .set(Hooks {
            external,
            box_drop: native.box_drop,
        })
        .is_err()
    {
        return "responses: already installed".to_owned();
    }
    match unsafe {
        crate::utils::hook::Hook::install(execute, eq_rest_response_execute as *const () as usize, &EXECUTE_TRAMP)
    } {
        Ok(hook) => {
            std::mem::forget(hook);
            format!(
                "responses: hooked at {execute:#x}, poll at {:#x}, vtable at {:#x}, boxer at {:#x}",
                location.poll, location.vtable, location.boxer
            )
        }
        Err(err) => format!("responses: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(path: &str, method: &'static str) -> RequestInfo {
        RequestInfo {
            method,
            path: path.to_owned(),
        }
    }

    fn filter(spec: Value) -> ResponseFilter {
        match ResponseFilter::parse(&spec) {
            Ok(filter) => filter,
            Err(err) => panic!("{err}"),
        }
    }

    #[test]
    fn response_filters_match_prefix_regex_and_method() {
        let prefix = filter(json!({ "prefix": "/users/" }));
        assert!(prefix.matches("/users/@me?with_count=true", "GET"));
        assert!(!prefix.matches("/channels/1/messages", "GET"));

        let regex = filter(json!({ "regex": "^/channels/[0-9]+/messages$" }));
        assert!(regex.matches("/channels/42/messages", "GET"));
        assert!(!regex.matches("/channels/abc/messages", "PATCH"));

        let method = filter(json!({ "prefix": "/channels/", "method": "post" }));
        assert!(method.matches("/channels/1/messages", "POST"));
        assert!(!method.matches("/channels/1/messages", "GET"));

        assert!(ResponseFilter::parse(&json!({ "prefix": "users/" })).is_err());
        assert!(ResponseFilter::parse(&json!({ "regex": "(" })).is_err());
        assert!(ResponseFilter::parse(&json!({})).is_err());
    }

    #[test]
    fn private_paths_are_never_intercepted() {
        assert!(private_path("/auth"));
        assert!(private_path("/auth/login"));
        assert!(private_path("/auth/mfa/totp"));
        assert!(private_path("/oauth2"));
        assert!(private_path("/oauth2/authorize?client_id=1"));
        assert!(!private_path("/users/@me"));
        assert!(!private_path("/channels/1/messages"));
    }

    #[test]
    fn body_cap_passes_large_responses_through() {
        let request = request("/users/@me", "GET");
        let headers = BTreeMap::new();
        let large = vec![b'a'; MAX_BODY + 1];
        let mut called = false;
        let result = intercept_response(&request, 200, &headers, &large, |_| {
            called = true;
            Some(Verdict::Replace("{}".to_owned()))
        });
        assert!(result.is_none());
        assert!(!called);

        let result = intercept_response(&request, 200, &headers, b"{\"id\":\"1\"}", |_| {
            called = true;
            None
        });
        assert!(result.is_none());
        assert!(called);
    }

    #[test]
    fn timeout_and_malformed_returns_pass_the_original_through() {
        let request = request("/users/@me", "GET");
        let headers = BTreeMap::new();
        let body = b"{\"id\":\"1\"}";

        assert!(intercept_response(&request, 200, &headers, body, |_| None).is_none());
        assert!(
            intercept_response(&request, 200, &headers, body, |_| {
                Some(Verdict::Replace("{broken".to_owned()))
            })
            .is_none()
        );
        assert!(
            intercept_response(&request, 200, &headers, body, |_| {
                Some(Verdict::Replace(json!({ "status": 99 }).to_string()))
            })
            .is_none()
        );
        assert!(
            intercept_response(&request, 200, &headers, body, |_| {
                Some(Verdict::Replace(json!({ "headers": { "bad name": "x" } }).to_string()))
            })
            .is_none()
        );
        assert!(intercept_response(&request, 200, &headers, body, |_| Some(Verdict::Drop)).is_none());
    }

    #[test]
    fn status_header_and_body_rewrite_are_parsed() {
        let headers = BTreeMap::from([("content-type".to_owned(), "application/json".to_owned())]);
        let value = json!({
            "status": 418,
            "headers": { "X-Test": "yes", "content-type": "application/json" },
            "body": "new"
        });
        let edit = parse_patch(&value, 200, &headers, b"old").unwrap().unwrap();
        assert_eq!(edit.status, Some(418));
        assert_eq!(edit.headers, vec![("x-test".to_owned(), "yes".to_owned())]);
        assert_eq!(edit.body, Some(b"new".to_vec()));

        let unchanged = json!({ "status": 200, "headers": { "content-type": "application/json" }, "body": "old" });
        assert!(parse_patch(&unchanged, 200, &headers, b"old").unwrap().is_none());
        assert!(parse_patch(&json!({ "status": "201" }), 200, &headers, b"old").is_err());
        assert!(parse_patch(&json!({ "headers": { "x": "bad\nvalue" } }), 200, &headers, b"old").is_err());
        assert!(parse_patch(&json!({ "bodyBase64": "not base64!" }), 200, &headers, b"old").is_err());
        let large = "a".repeat(MAX_BODY + 1);
        assert!(parse_patch(&json!({ "body": large }), 200, &headers, b"old").is_err());
    }

    #[test]
    fn status_rewrite_sets_reply_field_and_errors_pass_through() {
        let mut out = RawResult([0; 16]);
        write_status(&mut out, 418);
        assert_eq!(read_status(&out), 418);
        assert!(transport_ready(&out));
        out.0[0] = PENDING_RESULT;
        assert!(!transport_ready(&out));
        out.0[0] = ERROR_RESULT;
        assert!(!transport_ready(&out));
    }

    #[test]
    fn api_paths_are_extracted_from_absolute_and_relative_urls() {
        assert_eq!(
            api_path("https://discord.com/api/v9/users/@me?x=1"),
            Some("/users/@me?x=1")
        );
        assert_eq!(api_path("/channels/1/messages"), Some("/channels/1/messages"));
        assert_eq!(api_path("https://example.com/other"), None);
        assert_eq!(api_path("//example.com/api/v9/x"), None);
    }

    #[test]
    fn response_filter_registry_registers_and_removes() {
        let owner = "__response_filter_test_owner__";
        let path = "/__response_filter_test__/12";
        let id = register(
            owner,
            r#"{"regex":"^/__response_filter_test__/[0-9]+$","method":"GET"}"#,
        )
        .unwrap();
        assert!(should_intercept(path, "GET"));
        assert!(!should_intercept("/__response_filter_test__/abc", "GET"));
        assert!(!should_intercept("/__response_filter_test__/12", "POST"));
        remove(owner, id);
        assert!(!should_intercept(path, "GET"));
        let _id = register(owner, r#"{"prefix":"/auth/"}"#).unwrap();
        assert!(!should_intercept("/auth/login", "POST"));
        assert!(!private_path(path));
        clear_owner(owner);
        assert!(!should_intercept(path, "GET"));
        assert!(register(owner, "{").is_err());
        assert!(register(owner, "{}").is_err());
        clear_owner(owner);
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn locates_the_response_future() {
        let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
            return;
        };
        let native = super::super::native::resolve(&image).unwrap();
        let external = super::super::native::resolve_external(&image, native.box_drop).unwrap();
        let found = locate_response_future(&image, external.execute).unwrap_or_else(|err| panic!("{err}"));
        let mut pins = crate::utils::pins::Pins::open(&image, "rest.responses");
        pins.address("boxer", found.boxer);
        pins.address("vtable", found.vtable);
        pins.address("poll", found.poll);
    }
}
