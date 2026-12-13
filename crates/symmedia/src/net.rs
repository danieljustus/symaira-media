//! Plain HTTP for adapters (indexers, download clients). One trait, so tests replace the network
//! with a fake and production uses ureq. Redirects are not followed: indexers redirect grabs to
//! `magnet:` links, which the caller handles itself.

use std::time::Duration;

/// Largest body read from an adapter (an NZB of a long series pack stays far below).
pub const MAX_BODY: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Empty,
    Form(Vec<(String, String)>),
    Bytes { content_type: String, data: Vec<u8> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: "GET",
            url: url.into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Body::Empty,
        }
    }

    pub fn post(url: impl Into<String>, body: Body) -> Self {
        Self {
            method: "POST",
            body,
            ..Self::get(url)
        }
    }

    pub fn query(mut self, key: &str, value: impl Into<String>) -> Self {
        self.query.push((key.to_owned(), value.into()));
        self
    }

    pub fn header(mut self, key: &str, value: impl Into<String>) -> Self {
        self.headers.push((key.to_owned(), value.into()));
        self
    }

    /// The query value for `key`, for fakes and logs.
    pub fn param(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Seconds from `Retry-After` (only the delta form; dates are rare and treated as absent).
    pub fn retry_after(&self) -> Option<i64> {
        self.header("retry-after")?.trim().parse().ok()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("connection failed: {0}")]
    Connect(String),
}

pub trait Net: Send + Sync {
    fn send(&self, request: Request) -> Result<Reply, NetError>;
}

pub struct UreqNet {
    agent: ureq::Agent,
    /// Notes the answers of metadata and picture sources (D103).
    recorder: Option<std::sync::Arc<crate::services::Recorder>>,
}

impl UreqNet {
    pub fn recording(mut self, recorder: std::sync::Arc<crate::services::Recorder>) -> Self {
        self.recorder = Some(recorder);
        self
    }
}

impl Default for UreqNet {
    fn default() -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(60)))
            .user_agent(crate::metadata::USER_AGENT)
            .build()
            .new_agent();
        Self {
            agent,
            recorder: None,
        }
    }
}

impl Net for UreqNet {
    fn send(&self, r: Request) -> Result<Reply, NetError> {
        let url = self.recorder.as_ref().map(|_| r.url.clone());
        let reply = self.exchange(r);
        if let (Some(recorder), Some(url)) = (&self.recorder, url) {
            recorder.record(&url, reply.as_ref().ok().map(|r| r.status));
        }
        reply
    }
}

impl UreqNet {
    fn exchange(&self, r: Request) -> Result<Reply, NetError> {
        let err = |e: ureq::Error| NetError::Connect(e.to_string());
        let mut response = match (r.method, r.body) {
            ("GET", _) => {
                let mut req = self.agent.get(&r.url);
                for (k, v) in &r.query {
                    req = req.query(k, v);
                }
                for (k, v) in &r.headers {
                    req = req.header(k, v);
                }
                req.call().map_err(err)?
            }
            (_, body) => {
                let mut req = self.agent.post(&r.url);
                for (k, v) in &r.query {
                    req = req.query(k, v);
                }
                for (k, v) in &r.headers {
                    req = req.header(k, v);
                }
                match body {
                    Body::Empty => req.send_empty().map_err(err)?,
                    Body::Form(fields) => req
                        .send_form(fields.iter().map(|(k, v)| (k.as_str(), v.as_str())))
                        .map_err(err)?,
                    Body::Bytes { content_type, data } => req
                        .content_type(content_type)
                        .send(&data[..])
                        .map_err(err)?,
                }
            }
        };
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(err)?;
        Ok(Reply {
            status,
            headers,
            body,
        })
    }
}

/// Standard base64 with padding (Basic auth, NZBGet uploads).
pub fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(ABC[((n >> shift) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A `multipart/form-data` body from text fields and files `(field, filename, type, data)`.
pub fn multipart(fields: &[(&str, &str)], files: &[(&str, &str, &str, &[u8])]) -> Body {
    let boundary = format!(
        "symmedia-{}",
        crate::auth::new_token().unwrap_or_else(|_| "boundary0123456789".into())
    );
    let mut data = Vec::new();
    for (name, value) in fields {
        data.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    for (name, filename, content_type, bytes) in files {
        let filename = filename.replace(['"', '\r', '\n'], "_");
        data.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
            )
            .as_bytes(),
        );
        data.extend_from_slice(bytes);
        data.extend_from_slice(b"\r\n");
    }
    data.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Body::Bytes {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        data,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_rfc_examples() {
        for (input, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(super::base64(input.as_bytes()), expected);
        }
    }
}
