//! Minimal, read-only HTTP/1.1 request parser and response writer built on
//! standard library I/O (zero external web or async crates).

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};

const MAX_REQUEST_LINE_BYTES: usize = 8_192;
const MAX_HEADER_LINES: usize = 64;

/// Parsed HTTP request (GET / HEAD only for the read-only memory web UI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
}

/// HTTP response ready to write onto a loopback connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: &'static str,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn html(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "text/html; charset=utf-8",
            body: body.into(),
        }
    }

    pub fn svg(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "image/svg+xml; charset=utf-8",
            body: body.into(),
        }
    }

    pub fn json<T: serde::Serialize>(value: &T) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Self {
                status: 200,
                reason: "OK",
                content_type: "application/json; charset=utf-8",
                body,
            },
            Err(err) => Self::error(500, &format!("serialization error: {err}")),
        }
    }

    pub fn error(status: u16, message: &str) -> Self {
        let reason = status_reason(status);
        let body = serde_json::to_vec(&serde_json::json!({
            "error": message,
            "status": status,
        }))
        .unwrap_or_else(|_| b"{\"error\":\"internal error\"}".to_vec());
        Self {
            status,
            reason,
            content_type: "application/json; charset=utf-8",
            body,
        }
    }
}

pub enum ParseError {
    Empty,
    BadRequest(&'static str),
    Io(io::Error),
}

/// Reads and parses a single HTTP/1.x request head from `stream`.
pub fn read_request<R: Read>(stream: R) -> Result<HttpRequest, ParseError> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let n = reader
        .by_ref()
        .take(MAX_REQUEST_LINE_BYTES as u64)
        .read_line(&mut request_line)
        .map_err(ParseError::Io)?;
    if n == 0 {
        return Err(ParseError::Empty);
    }
    if n >= MAX_REQUEST_LINE_BYTES && !request_line.ends_with('\n') {
        return Err(ParseError::BadRequest("request line too long"));
    }

    let trimmed = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed.split_whitespace();
    let Some(method) = parts.next() else {
        return Err(ParseError::BadRequest("missing HTTP method"));
    };
    let Some(target) = parts.next() else {
        return Err(ParseError::BadRequest("missing request target"));
    };
    let Some(version) = parts.next() else {
        return Err(ParseError::BadRequest("missing HTTP version"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(ParseError::BadRequest("unsupported HTTP version"));
    }

    // Drain headers cleanly (bounded).
    let mut header_line = String::new();
    for _ in 0..MAX_HEADER_LINES {
        header_line.clear();
        let read = reader
            .by_ref()
            .take(MAX_REQUEST_LINE_BYTES as u64)
            .read_line(&mut header_line)
            .map_err(ParseError::Io)?;
        if read == 0 || header_line == "\r\n" || header_line == "\n" {
            break;
        }
    }

    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };
    let path = percent_decode(raw_path);
    let query = raw_query.map(parse_query_string).unwrap_or_default();

    Ok(HttpRequest {
        method: method.to_ascii_uppercase(),
        path,
        query,
    })
}

/// Writes an HTTP/1.1 response with strict local security headers.
pub fn write_response<W: Write>(
    mut stream: W,
    response: &HttpResponse,
    head_only: bool,
) -> io::Result<()> {
    let header = format!(
        "HTTP/1.1 {} {}\r\n\
         Content-Type: {}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Content-Security-Policy: default-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'\r\n\
         Connection: close\r\n\r\n",
        response.status,
        response.reason,
        response.content_type,
        response.body.len(),
    );
    stream.write_all(header.as_bytes())?;
    if !head_only {
        stream.write_all(&response.body)?;
    }
    stream.flush()
}

/// Parses an `application/x-www-form-urlencoded` query string into a key-value map.
pub fn parse_query_string(raw: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let key = percent_decode(k);
        let val = percent_decode(v);
        if !key.is_empty() {
            out.insert(key, val);
        }
    }
    out
}

/// Decodes `%XX` and `+` sequences into a UTF-8 string (lossy on invalid UTF-8).
pub fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

const fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        _ => "Error",
    }
}
