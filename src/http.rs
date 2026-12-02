// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Minimal HTTP/1.1 client for the GoPro camera API.
//!
//! The camera exposes a plain-HTTP API on the local GoPro access point (or on
//! the LAN). Pulling a TLS stack into a 320x170 handheld for `http://10.5.5.9`
//! would be dead weight, so this module implements exactly what the API needs:
//! GET, Content-Length / chunked responses, strict timeouts and streaming
//! downloads.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const MAX_JSON_BYTES: u64 = 32 * 1024 * 1024;
const USER_AGENT: &str = concat!("ZeroGoPro/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone)]
pub struct HttpError(pub String);

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HttpError {}

impl From<std::io::Error> for HttpError {
    fn from(value: std::io::Error) -> Self {
        HttpError(value.to_string())
    }
}

fn err<T>(message: impl Into<String>) -> Result<T, HttpError> {
    Err(HttpError(message.into()))
}

#[derive(Debug, Clone)]
pub struct ResponseHead {
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

impl ResponseHead {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn content_length(&self) -> Option<u64> {
        self.header("content-length")
            .and_then(|value| value.trim().parse().ok())
    }

    pub fn is_chunked(&self) -> bool {
        self.header("transfer-encoding")
            .map(|value| value.to_ascii_lowercase().contains("chunked"))
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub head: ResponseHead,
    pub body: Vec<u8>,
}

#[derive(Clone)]
pub struct HttpClient {
    host: String,
    port: u16,
    base_path: String,
    connect_timeout: Duration,
    read_timeout: Duration,
    download_read_timeout: Duration,
}

impl fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpClient")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("base_path", &self.base_path)
            .finish()
    }
}

impl HttpClient {
    /// Parse `http://host[:port][/base]` into a client. HTTPS is rejected on
    /// purpose: the GoPro API is plain HTTP and this binary has no TLS stack.
    pub fn new(base: &str) -> Result<Self, HttpError> {
        let base = base.trim();
        let rest = match base.strip_prefix("http://") {
            Some(rest) => rest,
            None => {
                if base.starts_with("https://") {
                    return err("camera URL must use http:// (the GoPro API is plain HTTP)");
                }
                return err("camera URL must start with http://");
            }
        };
        let rest = rest.trim_end_matches('/');
        let (authority, base_path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, format!("/{path}")),
            None => (rest, String::new()),
        };
        if authority.is_empty() {
            return err("camera URL has no host");
        }
        let (host, port) = split_authority(authority)?;
        if host.is_empty() {
            return err("camera URL has no host");
        }
        Ok(Self {
            host,
            port,
            base_path,
            connect_timeout: Duration::from_secs(2),
            read_timeout: Duration::from_secs(4),
            download_read_timeout: Duration::from_secs(30),
        })
    }

    pub fn with_timeouts(
        mut self,
        connect_timeout: Duration,
        read_timeout: Duration,
        download_read_timeout: Duration,
    ) -> Self {
        self.connect_timeout = connect_timeout;
        self.read_timeout = read_timeout;
        self.download_read_timeout = download_read_timeout;
        self
    }

    /// True when `candidate` names the same host, port and base path, even if
    /// it omits the default port or a trailing slash.
    pub fn same_endpoint(&self, candidate: &str) -> bool {
        match HttpClient::new(candidate) {
            Ok(other) => {
                self.host == other.host
                    && self.port == other.port
                    && self.base_path == other.base_path
            }
            Err(_) => false,
        }
    }

    pub fn base(&self) -> String {
        if self.base_path.is_empty() {
            format!("http://{}:{}", self.host, self.port)
        } else {
            format!("http://{}:{}{}", self.host, self.port, self.base_path)
        }
    }

    pub fn get(&self, path: &str) -> Result<Response, HttpError> {
        let (head, mut stream) = self.open(path, self.read_timeout)?;
        if !(200..300).contains(&head.status) {
            let mut body = Vec::new();
            let _ = read_body(&head, &mut stream, &mut body, 4096);
            let snippet = String::from_utf8_lossy(&body);
            return err(format!(
                "HTTP {} from {}: {}",
                head.status,
                path,
                snippet.trim().chars().take(120).collect::<String>()
            ));
        }
        let mut body = Vec::new();
        read_body(&head, &mut stream, &mut body, MAX_JSON_BYTES)?;
        Ok(Response { head, body })
    }

    pub fn get_json(&self, path: &str) -> Result<serde_json::Value, HttpError> {
        let response = self.get(path)?;
        serde_json::from_slice(&response.body)
            .map_err(|e| HttpError(format!("invalid JSON from {path}: {e}")))
    }

    /// Download a media file into `writer`, reporting bytes written. Returning
    /// `false` from `progress` cancels the transfer. `cancel` is also polled so
    /// a background download can stop when the user presses Esc.
    pub fn download<W: Write>(
        &self,
        path: &str,
        writer: &mut W,
        cancel: &AtomicBool,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64, HttpError> {
        let (head, mut stream) = self.open(path, self.download_read_timeout)?;
        if !(200..300).contains(&head.status) {
            return err(format!("HTTP {} from {path}", head.status));
        }
        let total = head.content_length();
        let mut written = 0u64;
        progress(0, total);
        if head.is_chunked() {
            let mut reader = BufReader::new(stream);
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return err("download cancelled");
                }
                let size = read_chunk_size(&mut reader)?;
                if size == 0 {
                    drain_trailers(&mut reader)?;
                    break;
                }
                let mut chunk = (&mut reader).take(size as u64);
                let copied = std::io::copy(&mut chunk, writer)?;
                if copied != size as u64 {
                    return err("short chunk in download");
                }
                reader.read_exact(&mut [0u8; 2])?;
                written += copied;
                progress(written, total);
            }
        } else {
            let mut remaining = total;
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return err("download cancelled");
                }
                let want = remaining
                    .map(|left| left.min(buffer.len() as u64) as usize)
                    .unwrap_or(buffer.len());
                if want == 0 {
                    break;
                }
                let n = stream.read(&mut buffer[..want])?;
                if n == 0 {
                    if remaining.unwrap_or(0) > 0 {
                        return err("camera closed the download early");
                    }
                    break;
                }
                writer.write_all(&buffer[..n])?;
                written += n as u64;
                if let Some(left) = remaining.as_mut() {
                    *left = left.saturating_sub(n as u64);
                }
                progress(written, total);
            }
        }
        writer.flush()?;
        Ok(written)
    }

    fn open(
        &self,
        path: &str,
        read_timeout: Duration,
    ) -> Result<(ResponseHead, BufReader<TcpStream>), HttpError> {
        use std::net::ToSocketAddrs;
        let addr = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|e| HttpError(format!("resolve {}: {e}", self.host)))?
            .next()
            .ok_or_else(|| HttpError(format!("no address found for {}", self.host)))?;
        let stream = TcpStream::connect_timeout(&addr, self.connect_timeout)?;
        stream.set_read_timeout(Some(read_timeout))?;
        stream.set_write_timeout(Some(self.connect_timeout))?;
        stream.set_nodelay(true).ok();

        let full_path = if path.starts_with('/') {
            format!("{}{}", self.base_path, path)
        } else {
            format!("{}/{}", self.base_path, path)
        };
        let request = format!(
            "GET {full_path} HTTP/1.1\r\nHost: {}:{}\r\nUser-Agent: {USER_AGENT}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            self.host, self.port
        );
        let mut writer = stream.try_clone()?;
        writer.write_all(request.as_bytes())?;
        writer.flush()?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim().is_empty() {
            return err("empty HTTP response (is the camera reachable?)");
        }
        let mut parts = line.split_whitespace();
        let _version = parts.next().unwrap_or("");
        let status: u16 = parts
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| HttpError(format!("bad HTTP status line: {}", line.trim())))?;
        let mut headers = Vec::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((key, value)) = line.split_once(':') {
                headers.push((key.trim().to_string(), value.trim().to_string()));
            }
        }
        Ok((ResponseHead { status, headers }, reader))
    }
}

fn split_authority(authority: &str) -> Result<(String, u16), HttpError> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest
            .split_once(']')
            .ok_or_else(|| HttpError("bad IPv6 camera URL".into()))?;
        let port = match tail.strip_prefix(':') {
            Some(port) => port
                .parse()
                .map_err(|_| HttpError("bad port in camera URL".into()))?,
            None => 80,
        };
        return Ok((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => Ok((
            host.to_string(),
            port.parse()
                .map_err(|_| HttpError("bad port in camera URL".into()))?,
        )),
        _ => Ok((authority.to_string(), 80)),
    }
}

fn read_body<R: BufRead>(
    head: &ResponseHead,
    reader: &mut R,
    out: &mut Vec<u8>,
    limit: u64,
) -> Result<u64, HttpError> {
    let mut written = 0u64;
    if head.is_chunked() {
        loop {
            let size = read_chunk_size(reader)?;
            if size == 0 {
                drain_trailers(reader)?;
                break;
            }
            if written + size as u64 > limit {
                return err("HTTP response is too large");
            }
            let start = out.len();
            out.resize(start + size, 0);
            reader.read_exact(&mut out[start..])?;
            reader.read_exact(&mut [0u8; 2])?;
            written += size as u64;
        }
        return Ok(written);
    }

    match head.content_length() {
        Some(length) => {
            if length > limit {
                return err("HTTP response is too large");
            }
            out.reserve(length as usize);
            let copied = reader.take(length).read_to_end(out)?;
            if copied != length as usize {
                return err("short HTTP response");
            }
            Ok(copied as u64)
        }
        None => {
            let copied = reader.take(limit + 1).read_to_end(out)?;
            if copied as u64 > limit {
                return err("HTTP response is too large");
            }
            Ok(copied as u64)
        }
    }
}

fn read_chunk_size<R: BufRead>(reader: &mut R) -> Result<usize, HttpError> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let value = line.split(';').next().unwrap_or("").trim();
    usize::from_str_radix(value, 16).map_err(|_| HttpError(format!("bad chunk size: {value}")))
}

fn drain_trailers<R: BufRead>(reader: &mut R) -> Result<(), HttpError> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufWriter, Write};
    use std::net::TcpListener;
    use std::thread;

    fn serve_once(response: &'static str) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            let mut line = String::new();
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                request.push_str(&line);
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let mut writer = BufWriter::new(stream);
            writer.write_all(response.as_bytes()).unwrap();
            writer.flush().unwrap();
            request
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    #[test]
    fn parses_urls() {
        let client = HttpClient::new("http://10.5.5.9:8080/").unwrap();
        assert_eq!(client.host, "10.5.5.9");
        assert_eq!(client.port, 8080);
        assert_eq!(client.base_path, "");
        assert_eq!(client.base(), "http://10.5.5.9:8080");

        let client = HttpClient::new("http://example.test/cam").unwrap();
        assert_eq!(client.port, 80);
        assert_eq!(client.base_path, "/cam");
        assert!(HttpClient::new("https://10.5.5.9").is_err());
        assert!(HttpClient::new("10.5.5.9").is_err());

        let client = HttpClient::new("http://camera.local").unwrap();
        assert!(client.same_endpoint("http://camera.local/"));
        assert!(client.same_endpoint("http://camera.local:80"));
        assert!(!client.same_endpoint("http://camera.local:8080"));
        assert!(!client.same_endpoint("http://other.local"));
    }

    #[test]
    fn gets_content_length_body() {
        let (base, request) = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}",
        );
        let value = HttpClient::new(&base).unwrap().get_json("/x").unwrap();
        assert_eq!(value["ok"], true);
        let request = request.join().unwrap();
        assert!(request.starts_with("GET /x HTTP/1.1\r\n"));
        assert!(request.contains("Host: 127.0.0.1:"));
    }

    #[test]
    fn decodes_chunked_body() {
        let (base, _request) = serve_once(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n",
        );
        let response = HttpClient::new(&base).unwrap().get("/x").unwrap();
        assert_eq!(response.body, b"{\"a\":1}");
    }

    #[test]
    fn reports_http_errors() {
        let (base, _request) =
            serve_once("HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\n\r\nboom");
        let error = HttpClient::new(&base).unwrap().get("/x").unwrap_err();
        assert!(error.0.contains("HTTP 500"));
        assert!(error.0.contains("boom"));
    }

    #[test]
    fn downloads_content_length() {
        let body = b"0123456789abcdef";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            String::from_utf8_lossy(body)
        );
        let response: &'static str = Box::leak(response.into_boxed_str());
        let (base, _request) = serve_once(response);
        let client = HttpClient::new(&base).unwrap();
        let mut out = Vec::new();
        let bytes = client
            .download("/videos/x", &mut out, &AtomicBool::new(false), |_, _| {})
            .unwrap();
        assert_eq!(bytes, 16);
        assert_eq!(out, body);
    }
}
