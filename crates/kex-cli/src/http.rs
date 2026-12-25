//! Reading published data over HTTP or HTTPS.
//!
//! TLS is rustls with the ring provider. Servers are checked against
//! Mozilla's root certificates, or against the PEM file that
//! `$SSL_CERT_FILE` names when it is set. A request
//! that fails in transit, or that the origin answers with 429 or a 5xx
//! status, is sent again up to [`ATTEMPTS`] times in total. Every other
//! unexpected answer is a data error at once. Connections are kept open and
//! reused by the agent for the life of the store. Ranges asked for together
//! go out on up to [`PARALLEL`] connections at a time.

use kex_data::{Error, Result, Store};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, TlsProvider, parse_pem};

/// Largest response the client reads, in bytes: a chunk file is far smaller.
const MAX_BODY: u64 = 256 * 1024 * 1024;

/// How many times one request is sent before the store gives up.
const ATTEMPTS: u32 = 3;

/// Pause before the second attempt. Each later pause is twice as long.
const PAUSE: Duration = Duration::from_millis(200);

/// How many requests [`Store::ranges`] keeps in flight: what a browser
/// opens to one origin.
const PARALLEL: usize = 6;

/// The parts of a response the store looks at.
struct Answer {
    status: u16,
    /// The `Content-Range` header, when the origin sent one.
    content_range: Option<String>,
    body: Vec<u8>,
}

/// Whether `value` is the `Content-Range` of bytes `first..=last`.
/// The total after the slash may be a number or `*`.
fn labels(value: &str, first: u64, last: u64) -> bool {
    let number = |s: &str| s.parse().ok().filter(|n: &u64| n.to_string() == s);
    value
        .trim()
        .strip_prefix("bytes ")
        .and_then(|rest| rest.split_once('/'))
        .and_then(|(range, total)| {
            let (a, b) = range.split_once('-')?;
            let fits = total == "*" || number(total)? > last;
            Some(fits && number(a)? == first && number(b)? == last)
        })
        .unwrap_or(false)
}

/// A data root served at a URL. Ranges use the `Range` header. A server
/// that ignores it sends the whole object, which is kept for the ranges
/// that follow, since consecutive reads tend to hit the same chunk.
pub struct Http {
    /// The data root, ending in `/`.
    base: String,
    agent: ureq::Agent,
    whole: Mutex<Option<(String, Vec<u8>)>>,
}

/// The certificates in the PEM file at `path`, as the only trusted roots.
fn roots(path: &str) -> Result<RootCerts> {
    let wrong = |what: String| Error::Data(format!("SSL_CERT_FILE {path}: {what}"));
    let pem = std::fs::read(path).map_err(|e| wrong(e.to_string()))?;
    let mut certs: Vec<Certificate<'static>> = Vec::new();
    for item in parse_pem(&pem) {
        if let PemItem::Certificate(cert) = item.map_err(|e| wrong(e.to_string()))? {
            certs.push(cert);
        }
    }
    if certs.is_empty() {
        return Err(wrong("no certificates".into()));
    }
    Ok(RootCerts::Specific(Arc::new(certs)))
}

impl Http {
    /// A store for the data root at `base`, an `http://` or `https://` URL.
    /// `cert_file` is `$SSL_CERT_FILE`.
    pub fn new(base: &str, cert_file: Option<&str>) -> Result<Self> {
        // rustls deprecates the ring provider because it has no post-quantum
        // key exchange. That protects secrecy against later decryption, and
        // everything read here is public. The alternative, aws-lc-rs, needs
        // cmake and far more C to build.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(Arc::new(provider))
            .root_certs(match cert_file {
                Some(path) if !path.is_empty() => roots(path)?,
                _ => RootCerts::WebPki,
            })
            .build();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .user_agent(concat!("kex/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build();
        Ok(Self {
            base: format!("{}/", base.trim_end_matches('/')),
            agent: config.into(),
            whole: Mutex::new(None),
        })
    }

    /// The answer to a GET with an optional `Range` header, after retries.
    fn fetch(&self, key: &str, range: Option<&str>) -> Result<Answer> {
        if key.split('/').any(|c| matches!(c, "" | "." | "..")) {
            return Err(Error::Data(format!("unsafe key {key}")));
        }
        let url = format!("{}{key}", self.base);
        let mut attempt = 1;
        loop {
            let failure = match self.once(&url, range) {
                Ok(answer) if answer.status != 429 && answer.status < 500 => return Ok(answer),
                Ok(answer) => format!("HTTP {}", answer.status),
                Err(e) => e.to_string(),
            };
            if attempt == ATTEMPTS {
                return Err(Error::Data(format!(
                    "{url}: {failure} ({ATTEMPTS} attempts)"
                )));
            }
            std::thread::sleep(PAUSE * 2u32.pow(attempt - 1));
            attempt += 1;
        }
    }

    fn once(&self, url: &str, range: Option<&str>) -> std::result::Result<Answer, ureq::Error> {
        let mut request = self.agent.get(url);
        if let Some(range) = range {
            request = request.header("Range", range);
        }
        let mut response = request.call()?;
        let content_range = response
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()?;
        Ok(Answer {
            status: response.status().as_u16(),
            content_range,
            body,
        })
    }
}

fn slice(key: &str, object: &[u8], offset: u64, len: u64) -> Result<Vec<u8>> {
    usize::try_from(offset)
        .ok()
        .zip(usize::try_from(len).ok())
        .and_then(|(offset, len)| object.get(offset..offset.checked_add(len)?))
        .map(<[u8]>::to_vec)
        .ok_or_else(|| Error::Data(format!("{key} at {offset}+{len}: out of range")))
}

impl Store for Http {
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        let answer = self.fetch(key, None)?;
        match answer.status {
            200 => Ok(answer.body),
            status => Err(Error::Data(format!("{}{key}: HTTP {status}", self.base))),
        }
    }

    fn range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        if let Some((kept, object)) = &*self.whole.lock().expect("no reader panics")
            && kept == key
        {
            return slice(key, object, offset, len);
        }
        let last = offset
            .checked_add(len - 1)
            .ok_or_else(|| Error::Data(format!("{key} at {offset}+{len}: out of range")))?;
        let answer = self.fetch(key, Some(&format!("bytes={offset}-{last}")))?;
        let wrong = |what: String| {
            Err(Error::Data(format!(
                "{}{key} at {offset}+{len}: {what}",
                self.base
            )))
        };
        match (answer.status, answer.content_range) {
            (206, Some(label)) if !labels(&label, offset, last) => {
                wrong(format!("Content-Range is {label}"))
            }
            (206, None) => wrong("206 without Content-Range".into()),
            (206, _) if answer.body.len() as u64 != len => {
                wrong(format!("{} bytes received", answer.body.len()))
            }
            (206, _) => Ok(answer.body),
            (200, _) => {
                let part = slice(key, &answer.body, offset, len);
                *self.whole.lock().expect("no reader panics") = Some((key.into(), answer.body));
                part
            }
            (status, _) => wrong(format!("HTTP {status}")),
        }
    }

    fn ranges(&self, ranges: &[(String, u64, u64)]) -> Vec<Result<Vec<u8>>> {
        let read = |(key, offset, len): &(String, u64, u64)| self.range(key, *offset, *len);
        if ranges.len() < 2 {
            return ranges.iter().map(read).collect();
        }
        let answers: Vec<OnceLock<Result<Vec<u8>>>> =
            ranges.iter().map(|_| OnceLock::new()).collect();
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..PARALLEL.min(ranges.len()) {
                scope.spawn(|| {
                    while let Some((i, range)) = Some(next.fetch_add(1, Ordering::Relaxed))
                        .and_then(|i| Some((i, ranges.get(i)?)))
                    {
                        let _ = answers[i].set(read(range));
                    }
                });
            }
        });
        answers
            .into_iter()
            .map(|answer| answer.into_inner().expect("every range was read"))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::labels;

    #[test]
    fn content_range_must_name_the_bytes_asked_for() {
        assert!(labels("bytes 5-9/100", 5, 9));
        assert!(labels("bytes 5-9/10", 5, 9));
        assert!(labels("bytes 5-9/*", 5, 9));
        assert!(labels(" bytes 0-0/1 ", 0, 0));
        for bad in [
            "bytes 6-10/100",
            "bytes 5-8/100",
            "bytes 5-9/9",
            "bytes 5-9",
            "bytes */100",
            "bytes 05-9/100",
            "bytes +5-9/100",
            "items 5-9/100",
            "",
        ] {
            assert!(!labels(bad, 5, 9), "{bad}");
        }
    }
}
