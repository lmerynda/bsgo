//! An HTTP/1.0 server with the request handling of Python's `ThreadingHTTPServer` +
//! `BaseHTTPRequestHandler` (3.12): one thread per connection, one request per
//! connection, the same request-line and header parsing, the same error pages and the
//! same status lines. Only the `Server:` header names this app.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

pub const SERVER_VERSION: &str = "bsgo-dashboard/0.1";
const MAX_LINE: usize = 65536;
const MAX_HEADERS: usize = 100;

/// Python's `BaseHTTPRequestHandler.responses` for the codes this server sends.
pub fn reason_phrase(code: u16) -> (&'static str, &'static str) {
    match code {
        100 => ("Continue", "Request received, please continue"),
        200 => ("OK", "Request fulfilled, document follows"),
        202 => ("Accepted", "Request accepted, processing continues off-line"),
        400 => ("Bad Request", "Bad request syntax or unsupported method"),
        403 => ("Forbidden", "Request forbidden -- authorization will not help"),
        404 => ("Not Found", "Nothing matches the given URI"),
        409 => ("Conflict", "Request conflict"),
        413 => ("Request Entity Too Large", "Entity is too large"),
        414 => ("Request-URI Too Long", "URI is too long"),
        415 => ("Unsupported Media Type", "Entity body in unsupported format"),
        431 => ("Request Header Fields Too Large",
                "The server is unwilling to process the request because its header fields are too large"),
        500 => ("Internal Server Error", "Server got itself in trouble"),
        501 => ("Not Implemented", "Server does not support this operation"),
        503 => ("Service Unavailable", "The server cannot process the request due to a high load"),
        505 => ("HTTP Version Not Supported", "Cannot fulfill request"),
        _ => ("", ""),
    }
}

/// `email.utils.formatdate(usegmt=True)`.
pub fn http_date() -> String {
    chrono::Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

pub struct Request {
    pub command: String,
    /// The request target as sent (Python's `self.path`), not percent-decoded.
    pub path: String,
    pub version: String,
    headers: Vec<(String, String)>,
    reader: BufReader<TcpStream>,
}

impl Request {
    /// `self.headers.get(name)`: the first value, case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// `self.headers.get_all(name)`: every value in order, `None` when absent.
    pub fn header_all(&self, name: &str) -> Option<Vec<&str>> {
        let values: Vec<&str> = self.headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect();
        if values.is_empty() { None } else { Some(values) }
    }

    /// `self.rfile.read(size)`.
    pub fn read_body(&mut self, size: usize) -> io::Result<Vec<u8>> {
        let mut body = vec![0; size];
        let mut filled = 0;
        while filled < size {
            let n = self.reader.read(&mut body[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        body.truncate(filled);
        Ok(body)
    }
}

pub struct Responder {
    stream: TcpStream,
    http09: bool,
    head: bool,
}

/// socketserver's `shutdown_request`: the write side is shut before the socket closes, so the
/// client reads the whole response and an end of stream, never a reset.
impl Drop for Responder {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Write);
    }
}

impl Responder {
    /// `send_response(code)` + the given headers + `end_headers()` + body.
    pub fn send(&mut self, code: u16, headers: &[(&str, String)], body: &[u8]) -> io::Result<()> {
        self.send_with_message(code, reason_phrase(code).0, headers, body)
    }

    fn send_with_message(&mut self, code: u16, message: &str, headers: &[(&str, String)], body: &[u8]) -> io::Result<()> {
        let mut out = Vec::new();
        if !self.http09 {
            out.extend_from_slice(format!("HTTP/1.0 {code} {message}\r\n").as_bytes());
            out.extend_from_slice(format!("Server: {SERVER_VERSION}\r\n").as_bytes());
            out.extend_from_slice(format!("Date: {}\r\n", http_date()).as_bytes());
            for (name, value) in headers {
                out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
            }
            out.extend_from_slice(b"\r\n");
        }
        if !self.head {
            out.extend_from_slice(body);
        }
        self.stream.write_all(&out)?;
        self.stream.flush()
    }

    /// `send_error(code, message)`: Python's HTML error page.
    pub fn send_error(&mut self, code: u16, message: Option<&str>) -> io::Result<()> {
        self.send_error_explained(code, message, None)
    }

    pub fn send_error_explained(&mut self, code: u16, message: Option<&str>, explain: Option<&str>) -> io::Result<()> {
        let (short, default_explain) = reason_phrase(code);
        let explain = explain.unwrap_or(default_explain);
        let message = message.unwrap_or(short);
        let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let body = format!(
            "<!DOCTYPE HTML>\n<html lang=\"en\">\n    <head>\n        <meta charset=\"utf-8\">\n        <title>Error response</title>\n    </head>\n    <body>\n        <h1>Error response</h1>\n        <p>Error code: {code}</p>\n        <p>Message: {}.</p>\n        <p>Error code explanation: {code} - {}.</p>\n    </body>\n</html>\n",
            escape(message), escape(explain));
        let headers = [("Connection", "close".to_string()), ("Content-Type", "text/html;charset=utf-8".to_string()),
                       ("Content-Length", body.len().to_string())];
        self.send_with_message(code, message, &headers, body.as_bytes())
    }
}

/// Python's `repr()` of a request line fragment (as `%r` in its error messages).
fn repr(text: &str) -> String {
    crate::pyjson::str_repr(text)
}

fn read_line(reader: &mut BufReader<TcpStream>, limit: usize) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut taken = reader.by_ref().take(limit as u64 + 1);
    taken.read_until(b'\n', &mut line)?;
    Ok(line)
}

pub type Handler = dyn Fn(&mut Request, &mut Responder) + Send + Sync;

/// Parse one request and dispatch `do_GET`/`do_POST` to the handler.
fn handle_connection(stream: TcpStream, methods: &[&str], handler: &Handler) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut responder = Responder { stream, http09: true, head: false };
    let raw = read_line(&mut reader, MAX_LINE)?;
    if raw.len() > MAX_LINE {
        return responder.send_error(414, None);
    }
    if raw.is_empty() {
        return Ok(());
    }
    let requestline: String = raw.iter().map(|&b| b as char).collect::<String>().trim_end_matches(['\r', '\n']).to_string();
    let words: Vec<&str> = requestline.split_whitespace().collect();
    if words.is_empty() {
        return Ok(());
    }
    let mut version = "HTTP/0.9".to_string();
    if words.len() >= 3 {
        version = words[words.len() - 1].to_string();
        let parsed = version.strip_prefix("HTTP/").and_then(|v| {
            let (major, minor) = v.split_once('.')?;
            let ok = |s: &str| !s.is_empty() && s.len() <= 10 && s.bytes().all(|b| b.is_ascii_digit());
            if v.split('.').count() != 2 || !ok(major) || !ok(minor) { return None; }
            Some((major.parse::<u64>().ok()?, minor.parse::<u64>().ok()?))
        });
        match parsed {
            None => return responder.send_error(400, Some(&format!("Bad request version ({})", repr(&version)))),
            Some((major, _)) if major >= 2 => {
                return responder.send_error(505, Some(&format!("Invalid HTTP version ({})", &version[5..])));
            }
            Some(_) => responder.http09 = false,
        }
    }
    if !(2..=3).contains(&words.len()) {
        return responder.send_error(400, Some(&format!("Bad request syntax ({})", repr(&requestline))));
    }
    let command = words[0].to_string();
    let mut path = words[1].to_string();
    if words.len() == 2 {
        if command != "GET" {
            return responder.send_error(400, Some(&format!("Bad HTTP/0.9 request type ({})", repr(&command))));
        }
    }
    if path.starts_with("//") {
        path = format!("/{}", path.trim_start_matches('/'));
    }
    let headers: Vec<(String, String)>;
    {
        let mut lines: Vec<String> = Vec::new();
        loop {
            let line = read_line(&mut reader, MAX_LINE)?;
            if line.len() > MAX_LINE {
                return responder.send_error_explained(431, Some("Line too long"), Some("got more than 65536 bytes when reading header line"));
            }
            lines.push(line.iter().map(|&b| b as char).collect());
            if lines.len() > MAX_HEADERS {
                return responder.send_error_explained(431, Some("Too many headers"), Some("got more than 100 headers"));
            }
            if line.is_empty() || line == b"\r\n" || line == b"\n" {
                break;
            }
        }
        // email.parser with the compat32 policy: "Name: value", leading blanks of the
        // value dropped, continuation lines appended, the line end stripped.
        let mut sources: Vec<(String, String)> = Vec::new();
        for line in lines {
            if line == "\r\n" || line == "\n" || line.is_empty() {
                break;
            }
            if (line.starts_with(' ') || line.starts_with('\t')) && let Some(last) = sources.last_mut() {
                last.1.push_str(&line);
                continue;
            }
            if let Some((name, value)) = line.split_once(':') {
                sources.push((name.to_string(), value.trim_start_matches([' ', '\t']).to_string()));
            }
        }
        headers = sources.into_iter().map(|(n, v)| (n, v.trim_end_matches(['\r', '\n']).to_string())).collect();
    }
    responder.head = command == "HEAD";
    if !methods.contains(&command.as_str()) {
        return responder.send_error(501, Some(&format!("Unsupported method ({})", repr(&command))));
    }
    let mut request = Request { command, path, version, headers, reader };
    handler(&mut request, &mut responder);
    Ok(())
}

pub struct Server {
    pub listener: TcpListener,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

/// Python's `server.shutdown()`: ends `serve` after the connection in hand; the listener
/// closes when `serve` returns (`server_close`).
#[derive(Clone)]
pub struct Shutdown {
    stop: Arc<std::sync::atomic::AtomicBool>,
    port: u16,
}

impl Shutdown {
    pub fn shutdown(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // Wake the blocked accept; a refused connection means the listener is already gone.
        let _ = TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_secs(1));
    }
}

impl Server {
    /// Bind `127.0.0.1:port` with exclusive address use (no second listener can share it).
    pub fn bind(port: u16) -> io::Result<Server> {
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        Ok(Server { listener: bind_exclusive(addr)?, stop: Arc::default() })
    }

    pub fn port(&self) -> u16 {
        self.listener.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    pub fn shutdown_handle(&self) -> Shutdown {
        Shutdown { stop: self.stop.clone(), port: self.port() }
    }

    /// Serve until `Shutdown::shutdown`: one thread per connection, handling `methods` (e.g. GET, POST).
    pub fn serve(self, methods: &'static [&'static str], handler: Arc<Handler>) {
        for stream in self.listener.incoming() {
            if self.stop.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            let Ok(stream) = stream else { continue };
            let handler = handler.clone();
            std::thread::spawn(move || {
                let _ = handle_connection(stream, methods, &*handler);
            });
        }
    }
}

#[cfg(windows)]
fn bind_exclusive(addr: SocketAddr) -> io::Result<TcpListener> {
    use std::os::windows::io::FromRawSocket;
    use windows::Win32::Networking::WinSock::{
        AF_INET, INVALID_SOCKET, IPPROTO_TCP, SO_EXCLUSIVEADDRUSE, SOCK_STREAM, SOCKADDR, SOCKADDR_IN, SOL_SOCKET,
        WSAGetLastError, WSASocketW, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED, bind, closesocket, listen, setsockopt,
        SOMAXCONN, IN_ADDR, IN_ADDR_0,
    };
    // Make sure WinSock is initialised (std does it on first use).
    drop(std::net::UdpSocket::bind("127.0.0.1:0"));
    let SocketAddr::V4(v4) = addr else { return Err(io::Error::other("ipv4 only")) };
    unsafe {
        // Not inheritable, as std and Python sockets are: a child process (the side panel, node)
        // holding a copy of the listener resets connections it never serves.
        let sock = WSASocketW(AF_INET.0 as i32, SOCK_STREAM.0, IPPROTO_TCP.0, None, 0,
                              WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT)?;
        if sock == INVALID_SOCKET {
            return Err(io::Error::from_raw_os_error(WSAGetLastError().0));
        }
        let fail = |sock| {
            let err = io::Error::from_raw_os_error(WSAGetLastError().0);
            let _ = closesocket(sock);
            Err(err)
        };
        let one: i32 = 1;
        if setsockopt(sock, SOL_SOCKET, SO_EXCLUSIVEADDRUSE, Some(&one.to_ne_bytes())) != 0 {
            return fail(sock);
        }
        let sa = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_port: v4.port().to_be(),
            sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: u32::from_ne_bytes(v4.ip().octets()) } },
            sin_zero: [0; 8],
        };
        if bind(sock, &sa as *const SOCKADDR_IN as *const SOCKADDR, std::mem::size_of::<SOCKADDR_IN>() as i32) != 0 {
            return fail(sock);
        }
        if listen(sock, SOMAXCONN as i32) != 0 {
            return fail(sock);
        }
        Ok(TcpListener::from_raw_socket(sock.0 as u64))
    }
}

#[cfg(not(windows))]
fn bind_exclusive(addr: SocketAddr) -> io::Result<TcpListener> {
    TcpListener::bind(addr)
}

/// `urllib.parse.parse_qs(query)` (3.12): `&`-separated pairs, blank values and pairs
/// without `=` dropped, `+` as space, then `unquote`.
pub fn parse_qs(query: &str) -> indexmap::IndexMap<String, Vec<String>> {
    let mut out: indexmap::IndexMap<String, Vec<String>> = indexmap::IndexMap::new();
    for pair in query.split('&') {
        let Some((name, value)) = pair.split_once('=') else { continue };
        if value.is_empty() {
            continue;
        }
        out.entry(unquote_plus(name)).or_default().push(unquote_plus(value));
    }
    out
}

/// `urllib.parse.unquote_plus`: `+` as space, then `unquote`.
pub fn unquote_plus(text: &str) -> String {
    unquote(&text.replace('+', " "))
}

/// `urllib.parse.unquote(text)`: each run of ASCII characters is percent-decoded (`%`
/// and two hex digits) and read as UTF-8 with invalid bytes replaced; other characters
/// are kept as they are.
pub fn unquote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        let bytes = run.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() && bytes[i + 1].is_ascii_hexdigit() && bytes[i + 2].is_ascii_hexdigit() {
                decoded.push(u8::from_str_radix(&run[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                decoded.push(bytes[i]);
                i += 1;
            }
        }
        out.push_str(&String::from_utf8_lossy(&decoded));
        run.clear();
    };
    for ch in text.chars() {
        if ch.is_ascii() {
            run.push(ch);
        } else {
            flush(&mut run, &mut out);
            out.push(ch);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// `urllib.parse.urlsplit(target)` (3.12): the (path, query) of a request target. A
/// `scheme:` prefix and a `//netloc` are taken off; a netloc with unbalanced or invalid
/// brackets is Python's `ValueError`. Python also NFKC-checks a non-ASCII netloc; that
/// check is not made here.
pub fn urlsplit(target: &str) -> Result<(String, String), crate::exception::Exception> {
    let invalid = |message: &str| Err(crate::exception::Exception::value(message));
    let mut url: String = target.trim_start_matches(|c: char| c <= ' ').chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    if let Some(i) = url.find(':')
        && i > 0
        && url.as_bytes()[0].is_ascii_alphabetic()
        && url[..i].bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)) {
        url = url[i + 1..].to_string();
    }
    if let Some(rest) = url.strip_prefix("//") {
        let delim = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let netloc = &rest[..delim];
        let (open, close) = (netloc.contains('['), netloc.contains(']'));
        if open != close {
            return invalid("Invalid IPv6 URL");
        }
        if open {
            let host_and_port = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
            if let Some((before, bracketed)) = host_and_port.split_once('[') {
                if !before.is_empty() {
                    return invalid("Invalid IPv6 URL");
                }
                let (hostname, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
                if !port.is_empty() && !port.starts_with(':') {
                    return invalid("Invalid IPv6 URL");
                }
                if let Some(future) = hostname.strip_prefix('v') {
                    let valid = future.split_once('.').is_some_and(|(hex, tail)|
                        !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) && !tail.is_empty());
                    if !valid {
                        return invalid("IPvFuture address is invalid");
                    }
                } else {
                    let (address, scope) = match hostname.split_once('%') {
                        Some((a, s)) => (a, Some(s)),
                        None => (hostname, None),
                    };
                    if hostname.parse::<std::net::Ipv4Addr>().is_ok() {
                        return invalid("An IPv4 address cannot be in brackets");
                    }
                    if scope.is_some_and(|s| s.is_empty() || s.contains('%')) || address.parse::<std::net::Ipv6Addr>().is_err() {
                        return invalid("does not appear to be an IPv4 or IPv6 address");
                    }
                }
            }
        }
        url = rest[delim..].to_string();
    }
    if let Some((before, _)) = url.split_once('#') {
        url = before.to_string();
    }
    Ok(match url.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (url, String::new()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn qs(query: &str) -> Vec<(String, Vec<String>)> {
        parse_qs(query).into_iter().collect()
    }

    fn pairs(rows: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        rows.iter().map(|(k, vs)| (k.to_string(), vs.iter().map(|v| v.to_string()).collect())).collect()
    }

    // Expected values printed by Python 3.12's urllib.parse.
    #[test]
    fn parse_qs_matches_python() {
        assert_eq!(qs("a=1&a=2&b="), pairs(&[("a", &["1", "2"])]));
        assert_eq!(qs("x=1;y=2"), pairs(&[("x", &["1;y=2"])]));
        assert_eq!(qs("%+1=%2b+%zz&k=%41%42%4"), pairs(&[("% 1", &["+ %zz"]), ("k", &["AB%4"])]));
        assert_eq!(qs("n=%C3%A9&m=%C3&o=\u{e9}%41"), pairs(&[("n", &["\u{e9}"]), ("m", &["\u{fffd}"]), ("o", &["\u{e9}A"])]));
        assert_eq!(qs("=v&k&&k2=v2=v3"), pairs(&[("", &["v"]), ("k2", &["v2=v3"])]));
        assert_eq!(qs("a=%e9\u{e9}"), pairs(&[("a", &["\u{fffd}\u{e9}"])]));
        assert_eq!(qs("a=%C3\u{a9}"), pairs(&[("a", &["\u{fffd}\u{a9}"])]));
        assert_eq!(qs(""), pairs(&[]));
    }

    #[test]
    fn urlsplit_matches_python() {
        let ok = |target: &str, path: &str, query: &str| {
            assert_eq!(urlsplit(target).unwrap(), (path.to_string(), query.to_string()), "{target:?}");
        };
        ok("/a?b#c", "/a", "b");
        ok("http://h/x?q", "/x", "q");
        ok("api:x", "x", "");
        ok("HTTP://h", "", "");
        ok("//x", "", "");
        ok("/x#a?b", "/x", "");
        ok("a1+.-:z", "z", "");
        ok("1a:z", "1a:z", "");
        ok("\u{1} /p?q", "/p", "q");
        ok("/p\t?q", "/p", "q");
        ok("http://[::1]/x", "/x", "");
        ok("http://[v1.x]/y", "/y", "");
        ok("http://u[@[::1]:80/z", "/z", "");
        ok("http://[fe80::1%eth0]/s", "/s", "");
        for bad in ["http://[::1:/x", "http://h]/x", "http://[1.2.3.4]/x", "http://[::1]x/", "http://[fe80::1%]/s"] {
            assert_eq!(urlsplit(bad).unwrap_err().kind, "ValueError", "{bad:?}");
        }
    }
}
