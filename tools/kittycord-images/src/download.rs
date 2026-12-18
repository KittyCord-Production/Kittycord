use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::time::Duration;

use sha2::Digest;

use crate::manifest::{MAX_PACKAGE_SIZE, Package, Sha256};
use crate::path_error::PathError;

const MAX_MANIFEST_ANSWER: u64 = 1 << 20;
const BODY_TIMEOUT: Duration = Duration::from_secs(4 * 60 * 60);
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub enum FetchError {
    Http(ureq::Error),
    Io(PathError),
    Verify(VerifyError),
    ContentLength { expected: u64, announced: u64 },
    PackageTooLarge { limit: u64 },
    NoDate,
}

#[derive(Clone, Copy)]
pub struct DownloadInfo {
    pub size: u64,
    pub sha256: Sha256,
}

#[derive(Debug)]
pub enum VerifyError {
    Read(io::Error),
    Write(io::Error),
    Short { expected: u64, got: u64 },
    Long { expected: u64 },
    Hash { expected: Sha256, actual: Sha256 },
}

pub struct Client(ureq::Agent);

impl Client {
    pub fn new() -> Client {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(5)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .timeout_recv_body(Some(BODY_TIMEOUT))
            .build();
        Client(config.into())
    }

    pub fn manifest(&self, address: &str) -> Result<Vec<u8>, FetchError> {
        let response = self
            .0
            .get(address)
            .config()
            .timeout_recv_body(Some(MANIFEST_TIMEOUT))
            .build()
            .call()
            .map_err(FetchError::Http)?;
        response
            .into_body()
            .into_with_config()
            .limit(MAX_MANIFEST_ANSWER)
            .read_to_vec()
            .map_err(FetchError::Http)
    }

    pub fn published(&self, url: &str) -> Result<Option<String>, FetchError> {
        let response = match self.0.head(url).call() {
            Ok(response) => response,
            Err(ureq::Error::StatusCode(403 | 404)) => return Ok(None),
            Err(err) => return Err(FetchError::Http(err)),
        };
        let date = response
            .headers()
            .get("last-modified")
            .and_then(|value| value.to_str().ok())
            .and_then(|date| date.split_once(", "))
            .ok_or(FetchError::NoDate)?
            .1;
        let day: Vec<&str> = date.split(' ').take(3).collect();
        Ok(Some(day.join(" ")))
    }

    pub fn package(&self, package: &Package, part: &Path, dest: &Path) -> Result<DownloadInfo, FetchError> {
        let response = self.0.get(&package.url).call().map_err(FetchError::Http)?;
        let body = response.into_body();
        if let Some(announced) = body.content_length() {
            if let Some(expected) = package.size.filter(|expected| *expected != announced) {
                return Err(FetchError::ContentLength { expected, announced });
            }
            if package.size.is_none() && announced > MAX_PACKAGE_SIZE {
                return Err(FetchError::PackageTooLarge {
                    limit: MAX_PACKAGE_SIZE,
                });
            }
        }
        let file = File::create(part).map_err(PathError::at(part))?;
        let mut writer = BufWriter::new(file);
        let result = read_package_body(body, &mut writer, package.size, package.sha256)
            .and_then(|info| writer.flush().map(|()| info).map_err(VerifyError::Write))
            .map_err(FetchError::Verify);
        drop(writer);
        let info = match result {
            Ok(info) => info,
            Err(err) => {
                let _ = fs::remove_file(part);
                return Err(err);
            }
        };
        fs::rename(part, dest).map_err(PathError::at(dest))?;
        Ok(info)
    }
}

fn read_package_body(
    body: ureq::Body,
    writer: impl Write,
    size: Option<u64>,
    sha256: Option<Sha256>,
) -> Result<DownloadInfo, VerifyError> {
    match (size, sha256) {
        (Some(size), Some(sha256)) => {
            read_body(body, writer, size, sha256)?;
            Ok(DownloadInfo { size, sha256 })
        }
        (None, None) => copy_limited(body.into_with_config().limit(MAX_PACKAGE_SIZE + 1).reader(), writer),
        _ => Err(VerifyError::Read(io::Error::other(
            "incomplete package integrity metadata",
        ))),
    }
}

fn copy_limited(reader: impl Read, mut writer: impl Write) -> Result<DownloadInfo, VerifyError> {
    let mut reader = reader.take(MAX_PACKAGE_SIZE + 1);
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    let mut got = 0u64;
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(VerifyError::Read(err)),
        };
        got += read as u64;
        if got > MAX_PACKAGE_SIZE {
            return Err(VerifyError::Long {
                expected: MAX_PACKAGE_SIZE,
            });
        }
        hasher.update(&buffer[..read]);
        writer.write_all(&buffer[..read]).map_err(VerifyError::Write)?;
    }
    if got == 0 {
        return Err(VerifyError::Short { expected: 1, got });
    }
    Ok(DownloadInfo {
        size: got,
        sha256: Sha256::from_hasher(hasher),
    })
}

fn read_body(body: ureq::Body, writer: impl Write, size: u64, expected: Sha256) -> Result<(), VerifyError> {
    let reader = body.into_with_config().limit(size.saturating_add(1)).reader();
    copy_verified(reader, writer, size, expected)
}

pub fn file_matches(path: &Path, size: u64, sha256: Sha256) -> Result<bool, FetchError> {
    let io_err = PathError::at(path);
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(io_err(err).into()),
    };
    if file.metadata().map_err(io_err)?.len() != size {
        return Ok(false);
    }
    match copy_verified(file, io::sink(), size, sha256) {
        Ok(()) => Ok(true),
        Err(VerifyError::Short { .. } | VerifyError::Long { .. } | VerifyError::Hash { .. }) => Ok(false),
        Err(VerifyError::Read(err) | VerifyError::Write(err)) => Err(io_err(err).into()),
    }
}

pub fn copy_verified(
    reader: impl Read,
    mut writer: impl Write,
    size: u64,
    expected: Sha256,
) -> Result<(), VerifyError> {
    let mut reader = reader.take(size.saturating_add(1));
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    let mut got = 0u64;
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(VerifyError::Read(err)),
        };
        got += read as u64;
        if got > size {
            return Err(VerifyError::Long { expected: size });
        }
        hasher.update(&buffer[..read]);
        writer.write_all(&buffer[..read]).map_err(VerifyError::Write)?;
    }
    if got < size {
        return Err(VerifyError::Short { expected: size, got });
    }
    let actual = Sha256::from_hasher(hasher);
    if actual != expected {
        return Err(VerifyError::Hash { expected, actual });
    }
    Ok(())
}

fn describe_http(err: &ureq::Error) -> String {
    match err {
        ureq::Error::StatusCode(code) => format!("the server answered {code}"),
        ureq::Error::Timeout(timeout) => format!("it ran out of time ({timeout})"),
        ureq::Error::HostNotFound => "the host was not found".to_owned(),
        ureq::Error::ConnectionFailed => "the connection failed".to_owned(),
        ureq::Error::TooManyRedirects => "it redirected too often".to_owned(),
        ureq::Error::RedirectFailed => "a redirect failed".to_owned(),
        ureq::Error::RequireHttpsOnly(_) => "an address or a redirect was not https".to_owned(),
        ureq::Error::BadUri(_) => "an address did not parse".to_owned(),
        ureq::Error::BodyExceedsLimit(limit) => format!("the answer is over {limit} bytes"),
        ureq::Error::BodyStalled => "the download stalled".to_owned(),
        ureq::Error::Io(err) => format!("the connection broke ({})", err.kind()),
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => "the TLS handshake failed (certificate or protocol)".to_owned(),
        ureq::Error::ConnectProxyFailed(_) => "the proxy refused the connection".to_owned(),
        ureq::Error::InvalidProxyUrl => "the proxy address is not valid".to_owned(),
        ureq::Error::Protocol(_) | ureq::Error::Http(_) => "the server sent malformed HTTP".to_owned(),
        ureq::Error::LargeResponseHeader(..) => "the server sent oversized headers".to_owned(),
        _ => "details hidden because they can carry the server address".to_owned(),
    }
}

fn describe_read(err: &io::Error) -> String {
    match err.get_ref().and_then(|inner| inner.downcast_ref::<ureq::Error>()) {
        Some(inner) => describe_http(inner),
        None => format!("the connection broke ({})", err.kind()),
    }
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::Http(err) => write!(f, "the request failed, {}", describe_http(err)),
            FetchError::Io(err) => write!(f, "{err}"),
            FetchError::Verify(err) => write!(f, "{err}"),
            FetchError::ContentLength { expected, announced } => {
                write!(
                    f,
                    "the server announced {announced} bytes, the manifest says {expected}"
                )
            }
            FetchError::PackageTooLarge { limit } => write!(f, "the package is over the {limit} byte cap"),
            FetchError::NoDate => write!(f, "the server sent no Last-Modified date"),
        }
    }
}

impl From<PathError> for FetchError {
    fn from(err: PathError) -> FetchError {
        FetchError::Io(err)
    }
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::Read(err) => write!(f, "the download broke off, {}", describe_read(err)),
            VerifyError::Write(err) => write!(f, "could not write the package: {err}"),
            VerifyError::Short { expected, got } => write!(f, "the package ended after {got} of {expected} bytes"),
            VerifyError::Long { expected } => write!(f, "the package is longer than the {expected} bytes it should be"),
            VerifyError::Hash { expected, actual } => {
                write!(f, "the package has sha256 {actual}, the manifest says {expected}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn hash(text: &str) -> Sha256 {
        Sha256::parse_hex(text).unwrap()
    }

    #[test]
    fn request_errors_use_fixed_texts() {
        let catch_all = FetchError::Http(ureq::Error::Other(Box::new(io::Error::other(
            "https://example.invalid/",
        ))));
        assert_eq!(
            catch_all.to_string(),
            "the request failed, details hidden because they can carry the server address"
        );
        let proxy = FetchError::Http(ureq::Error::ConnectProxyFailed("example.invalid said no".to_owned()));
        assert_eq!(
            proxy.to_string(),
            "the request failed, the proxy refused the connection"
        );
        let read = VerifyError::Read(ureq::Error::BadUri("https://example.invalid:x/".to_owned()).into_io());
        assert_eq!(read.to_string(), "the download broke off, an address did not parse");
    }

    #[test]
    fn a_refused_address_is_not_shown() {
        let err = Client::new().manifest("http://example.invalid/x").unwrap_err();
        assert!(
            matches!(err, FetchError::Http(ureq::Error::RequireHttpsOnly(_))),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            "the request failed, an address or a redirect was not https"
        );
        let bad = FetchError::Http(ureq::Error::BadUri("https://example.invalid:x/".to_owned()));
        assert!(!bad.to_string().contains("example.invalid"), "{bad}");
    }

    #[test]
    fn a_whole_download_has_a_time_limit() {
        let timeouts = Client::new().0.config().timeouts();
        assert_eq!(timeouts.recv_body, Some(Duration::from_secs(14400)));
        assert_eq!(
            Client::new().0.config().timeout_per_read(),
            Some(Duration::from_secs(60))
        );
    }

    #[test]
    fn a_body_of_exactly_the_declared_size_is_accepted() {
        let mut out = Vec::new();
        read_body(ureq::Body::builder().data(&b"abc"[..]), &mut out, 3, hash(ABC)).unwrap();
        assert_eq!(out, b"abc");
    }

    #[test]
    fn a_body_one_byte_over_the_declared_size_reads_as_too_long() {
        let err = read_body(ureq::Body::builder().data(&b"abcd"[..]), io::sink(), 3, hash(ABC)).unwrap_err();
        assert!(matches!(err, VerifyError::Long { expected: 3 }), "{err:?}");
    }

    #[test]
    fn copies_a_package_with_the_right_size_and_hash() {
        let mut out = Vec::new();
        copy_verified(&b"abc"[..], &mut out, 3, hash(ABC)).unwrap();
        assert_eq!(out, b"abc");
    }

    #[test]
    fn refuses_a_hash_mismatch() {
        let err = copy_verified(&b"abd"[..], io::sink(), 3, hash(ABC)).unwrap_err();
        let VerifyError::Hash { expected, actual } = err else {
            panic!("got {err:?}")
        };
        assert_eq!(expected.to_string(), ABC);
        assert_eq!(
            actual.to_string(),
            "a52d159f262b2c6ddb724a61840befc36eb30c88877a4030b65cbe86298449c9"
        );
    }

    #[test]
    fn refuses_a_short_package() {
        let err = copy_verified(&b"ab"[..], io::sink(), 3, hash(ABC)).unwrap_err();
        assert!(matches!(err, VerifyError::Short { expected: 3, got: 2 }), "{err:?}");
    }

    #[test]
    fn refuses_a_long_package_without_writing_past_the_size() {
        let mut out = Vec::new();
        let err = copy_verified(&b"abcd"[..], &mut out, 3, hash(ABC)).unwrap_err();
        assert!(matches!(err, VerifyError::Long { expected: 3 }), "{err:?}");
        assert!(out.len() <= 3);
    }

    #[test]
    fn a_cached_package_counts_only_with_size_and_hash() {
        let dir = std::env::temp_dir().join(format!("kittycord-images-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("2.0.4242.distro");
        assert!(!file_matches(&path, 3, hash(ABC)).unwrap());
        fs::write(&path, b"abc").unwrap();
        assert!(file_matches(&path, 3, hash(ABC)).unwrap());
        assert!(!file_matches(&path, 3, hash(EMPTY)).unwrap());
        assert!(!file_matches(&path, 4, hash(ABC)).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }
}
