//! HTTP through the platform's own stack, so requests follow the system's
//! certificates, proxy and VPN, and phoenix ships no TLS code.

/// Loaders run 11 to 25 MB, so anything far larger is a wrong URL.
pub const LIMIT: usize = 64 << 20;
pub const TIMEOUT_MS: i32 = 15_000;

#[derive(Debug, flub::Error)]
pub enum FetchError {
   #[error("{url}: HTTP {status}")]
   Status { url: String, status: i32 },
   #[error("{url}: {message}")]
   Platform { url: String, message: String },
   #[error("{url}: larger than {LIMIT} bytes")]
   TooLarge { url: String },
   #[error("{url}: not an HTTP URL")]
   NotHttp { url: String },
   #[error("{url}: phoenix has not started")]
   NotStarted { url: String },
   #[error("{url}: redirected to {to}, which the plugin may not reach")]
   Redirected { url: String, to: String },
   #[error(transparent)]
   Backend(Box<dyn std::error::Error + Send + Sync>),
}

pub struct Request {
   pub url:              String,
   pub method:           String,
   pub headers:          Vec<(String, String)>,
   pub body:             Option<Vec<u8>>,
   /// When false, a 3xx comes back as the response with its `Location` header.
   pub follow_redirects: bool,
}

pub struct Response {
   pub status:  i32,
   /// In wire order, with repeated names kept.
   pub headers: Vec<(String, String)>,
   pub body:    Vec<u8>,
}

/// The body of a 2xx answer to a GET.
pub fn get(url: &str) -> Result<Vec<u8>, FetchError> {
   get_with(url, Vec::new())
}

/// [`get`] with request headers.
pub fn get_with(url: &str, headers: Vec<(String, String)>) -> Result<Vec<u8>, FetchError> {
   let response = send(&Request {
      url: url.to_owned(),
      method: "GET".to_owned(),
      headers,
      body: None,
      follow_redirects: true,
   })?;
   if !(200..300).contains(&response.status) {
      return Err(FetchError::Status {
         url:    url.to_owned(),
         status: response.status,
      });
   }
   Ok(response.body)
}

/// Sends `request` through the platform's native HTTP stack.
pub fn send(request: &Request) -> Result<Response, FetchError> {
   let platform = crate::platform().ok_or_else(|| {
      FetchError::NotStarted {
         url: request.url.clone(),
      }
   })?;
   platform.send(request)
}

/// Redirects [`send_within`] follows before it gives up.
const REDIRECTS: usize = 10;

/// [`send`] for a plugin, following redirects itself so each hop has to pass
/// `allowed` as the first URL did.
pub fn send_within(
   mut request: Request,
   allowed: impl Fn(&str) -> bool,
) -> Result<Response, FetchError> {
   request.follow_redirects = false;
   for _ in 0..=REDIRECTS {
      let response = send(&request)?;
      if !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
         return Ok(response);
      }
      let Some(location) = response
         .headers
         .iter()
         .find(|(name, _)| name.eq_ignore_ascii_case("location"))
         .map(|(_, value)| value.trim())
      else {
         return Ok(response);
      };
      let next = resolve(&request.url, location);
      if !allowed(&next)
         || (request.url.starts_with("https://") && !next.starts_with("https://"))
      {
         return Err(FetchError::Redirected {
            url: request.url,
            to:  next,
         });
      }
      if origin(&next) != origin(&request.url) {
         request.headers.retain(|(name, _)| {
            !["authorization", "cookie", "proxy-authorization"]
               .iter()
               .any(|private| name.eq_ignore_ascii_case(private))
         });
      }
      if response.status == 303
         || (matches!(response.status, 301 | 302) && request.method == "POST")
      {
         "GET".clone_into(&mut request.method);
         request.body = None;
      }
      request.url = next;
   }
   Err(FetchError::Platform {
      url:     request.url,
      message: format!("more than {REDIRECTS} redirects"),
   })
}

fn origin(url: &str) -> String {
   let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
   let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
   format!("{scheme}://{authority}").to_ascii_lowercase()
}

/// `location` read against `base`, per RFC 3986's reference forms.
pub(crate) fn resolve(base: &str, location: &str) -> String {
   if location.starts_with("http://") || location.starts_with("https://") {
      return location.to_owned();
   }
   let (scheme, rest) = base.split_once("://").unwrap_or(("https", base));
   if let Some(path) = location.strip_prefix("//") {
      return format!("{scheme}://{path}");
   }
   let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
   if location.starts_with('/') {
      return format!("{scheme}://{authority}{location}");
   }
   let path = rest[authority.len()..]
      .split(['?', '#'])
      .next()
      .unwrap_or_default();
   if location.is_empty() || location.starts_with(['?', '#']) {
      let kept = if location.starts_with('?') {
         &rest[..authority.len() + path.len()]
      } else {
         rest.split('#').next().unwrap_or(rest)
      };
      return format!("{scheme}://{kept}{location}");
   }
   let dir = path.rfind('/').map_or("/", |at| &path[..=at]);
   format!("{scheme}://{authority}{dir}{location}")
}
