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
}

impl Server {
    /// Bind `127.0.0.1:port` with exclusive address use (no second listener can share it).
    pub fn bind(port: u16) -> io::Result<Server> {
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        Ok(Server { listener: bind_exclusive(addr)? })
    }

    pub fn port(&self) -> u16 {
        self.listener.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    /// Serve forever: one thread per connection, handling `methods` (e.g. GET, POST).
    pub fn serve(self, methods: &'static [&'static str], handler: Arc<Handler>) {
        for stream in self.listener.incoming() {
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
        WSAGetLastError, bind, closesocket, listen, setsockopt, socket, SOMAXCONN, IN_ADDR, IN_ADDR_0,
    };
    // Make sure WinSock is initialised (std does it on first use).
    drop(std::net::UdpSocket::bind("127.0.0.1:0"));
    let SocketAddr::V4(v4) = addr else { return Err(io::Error::other("ipv4 only")) };
    unsafe {
        let sock = socket(AF_INET.0 as i32, SOCK_STREAM, IPPROTO_TCP.0)?;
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

/// `urllib.parse.parse_qs(query)`: blank values dropped, `+` as space, percent-decoded.
pub fn parse_qs(query: &str) -> indexmap::IndexMap<String, Vec<String>> {
    let mut out: indexmap::IndexMap<String, Vec<String>> = indexmap::IndexMap::new();
    for pair in query.split(['&', ';']) {
        if pair.is_empty() {
            continue;
        }
        let (name, value) = match pair.split_once('=') {
            Some((n, v)) => (n, v),
            None => continue,
        };
        if value.is_empty() {
            continue;
        }
        out.entry(unquote_plus(name)).or_default().push(unquote_plus(value));
    }
    out
}

/// `urllib.parse.unquote_plus` (UTF-8, invalid sequences replaced).
pub fn unquote_plus(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                        continue;
                    }
                    None => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `urllib.parse.urlsplit(path)`: (path, query) of a request target.
pub fn split_target(target: &str) -> (&str, &str) {
    let without_fragment = target.split_once('#').map_or(target, |(a, _)| a);
    match without_fragment.split_once('?') {
        Some((path, query)) => (path, query),
        None => (without_fragment, ""),
    }
}
