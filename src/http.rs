//! GET requests, their retries and errors.

use dbdcx::Error;
use dbdcx::functions::HostContext;
use dbdcx::runtime::http::{Request, ResponseStream};
use dbdcx::runtime::logging::{self, Level};
use serde_json::json;

/// How often a request is sent if the server fails. There is no pause between them: extensions have no timer.
const ATTEMPTS: usize = 3;
const REDIRECTS: usize = 5;
/// The characters of a response that an error shows
const EXCERPT: usize = 300;

/// Adds an event to the log of the host, for those who run it.
pub fn log(level: Level, topic: &str, json: serde_json::Value) {
    logging::log(level, topic, &json.to_string());
}

/// The scheme and the host of a URL.
fn origin(url: &str) -> &str {
    let host = url.find("://").map_or(0, |at| at + 3);
    let end = url[host..].find(['/', '?', '#']).map_or(url.len(), |at| host + at);
    &url[..end]
}

/// The start of a text for an error.
pub fn excerpt(bytes: &[u8]) -> String {
    let start = &bytes[..bytes.len().min(EXCERPT * 4)];
    String::from_utf8_lossy(start).chars().take(EXCERPT).collect()
}

/// Sends a request and returns when the body of a successful response begins.
async fn send(host: HostContext, url: &str) -> Result<ResponseStream, Error> {
    let mut target = url.to_owned();
    let mut redirects = 0;
    let mut attempts = 1;
    loop {
        let url = target.as_str();
        let request = Request { ..Request::get(url) };
        let mut response = match host.http_stream(request).await {
            Ok(response) => response,
            Err(error) if error.0.ends_with("denied") => {
                let origin = origin(url);
                return Err(Error::new(format!(
                    "{}: grant the origin {origin} to the function",
                    error.0
                )));
            }
            Err(_) if attempts < ATTEMPTS => {
                attempts += 1;
                continue;
            }
            Err(error) => return Err(Error::new(format!("{}: {url}", error.0))),
        };
        let status = response.status;
        if (200..300).contains(&status) {
            return Ok(response);
        }
        if matches!(status, 500 | 502 | 503 | 504) && attempts < ATTEMPTS {
            attempts += 1;
            log(Level::Trace, "retry", json!({"url": url, "status": status}));
            continue;
        }
        // The host has to grant the origin of the location as well, and browsers refuse redirects
        if matches!(status, 301 | 302 | 303 | 307 | 308) && redirects < REDIRECTS {
            let mut headers = response.headers.iter();
            let location = headers.find(|(name, _)| name.eq_ignore_ascii_case("location"));
            let next = match location.map(|(_, location)| location.as_str()) {
                Some(location) if location.contains("://") => location.to_owned(),
                Some(location) if location.starts_with('/') => format!("{}{location}", origin(url)),
                _ => {
                    return Err(Error::new(format!(
                        "HTTP {status} without a usable location from {url}"
                    )));
                }
            };
            target = next;
            redirects += 1;
            continue;
        }
        let body = response.next().await.ok().flatten().unwrap_or_default();
        return Err(Error::new(format!("HTTP {status} from {url}: {}", excerpt(&body))));
    }
}

/// The body of a successful response.
pub async fn get(host: HostContext, url: &str) -> Result<Vec<u8>, Error> {
    let mut response = send(host, url).await?;
    let mut body = Vec::new();
    while let Some(piece) = response.next().await? {
        body.extend_from_slice(&piece);
    }
    Ok(body)
}

/// Encodes a text for a URL.
fn percent_encode(value: &str) -> String {
    let encode = |byte: u8| match byte {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(byte).to_string(),
        _ => format!("%{byte:02X}"),
    };
    value.bytes().map(encode).collect()
}

/// A URL with its parameters.
#[derive(Clone)]
pub struct Url(pub String);

impl Url {
    pub fn new(url: impl Into<String>) -> Self {
        Self(url.into())
    }

    pub fn with(mut self, name: &str, value: impl ToString) -> Self {
        self.0.push(if self.0.contains('?') { '&' } else { '?' });
        let value = percent_encode(&value.to_string());
        self.0.push_str(&format!("{}={value}", percent_encode(name)));
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(origin("https://a.example:8080/b?c"), "https://a.example:8080");
        assert_eq!(origin("https://a.example?c=/"), "https://a.example");
        assert_eq!(excerpt("ü".repeat(500).as_bytes()), "ü".repeat(300));
        let url = Url::new("https://a.example/b")
            .with("regions[]", 1)
            .with("where", "A = 'ü'");
        assert_eq!(
            url.0,
            "https://a.example/b?regions%5B%5D=1&where=A%20%3D%20%27%C3%BC%27"
        );
    }
}
