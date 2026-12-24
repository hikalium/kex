//! Reading published data over plain HTTP. Everything published is public,
//! so the client carries no TLS.

use kex_data::{Error, Result, Store};
use std::cell::RefCell;
use std::time::Duration;

/// Largest response the client reads, in bytes: a chunk file is far smaller.
const MAX_BODY: u64 = 256 * 1024 * 1024;

/// A data root served at a URL. Ranges use the `Range` header. A server
/// that ignores it sends the whole object, which is kept for the ranges
/// that follow, since consecutive reads tend to hit the same chunk.
pub struct Http {
    /// The data root, ending in `/`.
    base: String,
    agent: ureq::Agent,
    whole: RefCell<Option<(String, Vec<u8>)>>,
}

impl Http {
    pub fn new(base: &str) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .user_agent(concat!("kex/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            base: format!("{}/", base.trim_end_matches('/')),
            agent: config.into(),
            whole: RefCell::new(None),
        }
    }

    /// Status and body of a GET, with an optional `Range` header.
    fn fetch(&self, key: &str, range: Option<&str>) -> Result<(u16, Vec<u8>)> {
        if key.split('/').any(|c| matches!(c, "" | "." | "..")) {
            return Err(Error::Data(format!("unsafe key {key}")));
        }
        let url = format!("{}{key}", self.base);
        let mut request = self.agent.get(&url);
        if let Some(range) = range {
            request = request.header("Range", range);
        }
        let mut response = request
            .call()
            .map_err(|e| Error::Data(format!("{url}: {e}")))?;
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(|e| Error::Data(format!("{url}: {e}")))?;
        Ok((response.status().as_u16(), body))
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
        match self.fetch(key, None)? {
            (200, body) => Ok(body),
            (status, _) => Err(Error::Data(format!("{}{key}: HTTP {status}", self.base))),
        }
    }

    fn range(&self, key: &str, offset: u64, len: u64) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        if let Some((kept, object)) = &*self.whole.borrow()
            && kept == key
        {
            return slice(key, object, offset, len);
        }
        let last = offset
            .checked_add(len - 1)
            .ok_or_else(|| Error::Data(format!("{key} at {offset}+{len}: out of range")))?;
        match self.fetch(key, Some(&format!("bytes={offset}-{last}")))? {
            (206, body) if body.len() as u64 == len => Ok(body),
            (206, body) => Err(Error::Data(format!(
                "{}{key} at {offset}+{len}: {} bytes received",
                self.base,
                body.len()
            ))),
            (200, body) => {
                let part = slice(key, &body, offset, len);
                *self.whole.borrow_mut() = Some((key.into(), body));
                part
            }
            (status, _) => Err(Error::Data(format!("{}{key}: HTTP {status}", self.base))),
        }
    }
}
