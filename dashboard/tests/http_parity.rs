//! The HTTP layer answers raw requests byte for byte as Python's BaseHTTPRequestHandler
//! did (goldens from dashboard/parity/http_server.py; Server and Date lines excluded).

use bsgo::fixtures::golden;
use bsgo::http::{Request, Responder, Server};
use bsgo::pyjson;
use serde_json::{Map, Value};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;

const NAMES: [&str; 5] = ["Host", "Origin", "Content-Type", "X-Forwarded-Host", "Sec-Fetch-Site"];

fn echo(request: &mut Request, responder: &mut Responder) {
    let body = match request.header("Content-Length") {
        Some(n) if !n.is_empty() => request.read_body(n.parse().unwrap()).unwrap(),
        _ => Vec::new(),
    };
    let mut get = Map::new();
    let mut all = Map::new();
    for name in NAMES {
        get.insert(name.into(), request.header(name).map_or(Value::Null, |v| Value::String(v.into())));
        all.insert(name.into(), request.header_all(name)
            .map_or(Value::Null, |vs| Value::Array(vs.into_iter().map(|v| Value::String(v.into())).collect())));
    }
    let mut payload = Map::new();
    payload.insert("command".into(), Value::String(request.command.clone()));
    payload.insert("path".into(), Value::String(request.path.clone()));
    payload.insert("get".into(), Value::Object(get));
    payload.insert("all".into(), Value::Object(all));
    payload.insert("body".into(), Value::String(body.iter().map(|&b| b as char).collect()));
    let data = pyjson::dumps(&Value::Object(payload), pyjson::DEFAULT).unwrap().into_bytes();
    responder.send(200, &[("Content-Type", "application/json; charset=utf-8".into()),
                          ("Content-Length", data.len().to_string())], &data).unwrap();
}

#[test]
fn raw_requests_match_python() {
    let server = Server::bind(0).unwrap();
    let port = server.port();
    std::thread::spawn(move || server.serve(&["GET", "POST"], Arc::new(echo)));
    for case in golden("http.json").as_array().unwrap() {
        let request = case["request"].as_str().unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(&request.chars().map(|c| c as u8).collect::<Vec<u8>>()).unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let text: String = raw.iter().map(|&b| b as char).collect();
        let kept: String = text.split_inclusive('\n')
            .filter(|line| !line.starts_with("Server: ") && !line.starts_with("Date: ")).collect();
        assert_eq!(kept, case["response"].as_str().unwrap(), "request {request:?}");
    }
}

#[test]
fn second_listener_on_the_same_port_is_refused() {
    let first = Server::bind(0).unwrap();
    assert!(Server::bind(first.port()).is_err());
}
