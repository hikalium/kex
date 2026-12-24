//! A small HTTP/1.1 origin for tests: static objects, byte ranges,
//! persistent connections, and the ways a real origin can misbehave.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// How the origin answers. `Honest` is what a static host does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// 200 for whole objects, 206 with `Content-Range` for ranges, 404, 416.
    Honest,
    /// Ignores `Range` and always sends the whole object with 200.
    NoRanges,
    /// 206 whose `Content-Range` starts one byte after the range asked for.
    ShiftedRange,
    /// 206 without a `Content-Range` header.
    UnlabelledRange,
    /// 206 that claims the right range but sends one byte too few.
    ShortRange,
    /// The given status with a small body, for every request.
    Status(u16),
    /// 503 for the first `n` requests, then `Honest`.
    BusyFor(usize),
    /// Closes the connection without answering the first `n` requests.
    DropFor(usize),
    /// 302 to the same path on another origin.
    Redirect,
}

struct State {
    objects: BTreeMap<String, Vec<u8>>,
    mode: Mutex<Mode>,
    connections: AtomicUsize,
    requests: Mutex<Vec<Request>>,
}

/// One request as the origin saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub path: String,
    pub range: Option<String>,
}

pub struct Origin {
    state: Arc<State>,
    /// `http://127.0.0.1:<port>`, without a trailing slash.
    pub url: String,
}

impl Origin {
    pub fn start(objects: BTreeMap<String, Vec<u8>>, mode: Mode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(State {
            objects,
            mode: Mutex::new(mode),
            connections: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
        });
        let shared = state.clone();
        // The listener thread ends with the test process.
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                shared.connections.fetch_add(1, Ordering::SeqCst);
                let state = shared.clone();
                std::thread::spawn(move || serve(stream, &state));
            }
        });
        Self { state, url }
    }

    /// TCP connections accepted so far.
    pub fn connections(&self) -> usize {
        self.state.connections.load(Ordering::SeqCst)
    }

    /// Requests received so far, in order.
    pub fn requests(&self) -> Vec<Request> {
        self.state.requests.lock().unwrap().clone()
    }
}

fn head(status: &str, extra: &str, len: usize) -> String {
    format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\n{extra}\r\n")
}

/// The inclusive byte range of `bytes=<first>-<last>`.
fn parse_range(value: &str) -> Option<(usize, usize)> {
    let (first, last) = value.strip_prefix("bytes=")?.split_once('-')?;
    Some((first.parse().ok()?, last.parse().ok()?))
}

fn serve(stream: TcpStream, state: &State) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut stream = stream;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let path = line.split(' ').nth(1).unwrap_or("").to_string();
        let mut range = None;
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 {
                return;
            }
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':')
                && name.eq_ignore_ascii_case("range")
            {
                range = Some(value.trim().to_string());
            }
        }
        let served = {
            let mut requests = state.requests.lock().unwrap();
            requests.push(Request {
                path: path.clone(),
                range: range.clone(),
            });
            requests.len()
        };
        let mode = match *state.mode.lock().unwrap() {
            Mode::BusyFor(n) if served > n => Mode::Honest,
            Mode::DropFor(n) if served > n => Mode::Honest,
            mode => mode,
        };
        let key = path.trim_start_matches('/');
        let (head, body): (String, &[u8]) = match (mode, state.objects.get(key)) {
            (Mode::DropFor(_), _) => return,
            (Mode::BusyFor(_), _) => (head("503 Service Unavailable", "", 5), b"busy\n"),
            (Mode::Status(code), _) => (head(&format!("{code} Test"), "", 5), b"test\n"),
            (Mode::Redirect, _) => (
                head(
                    "302 Found",
                    &format!("Location: http://127.0.0.1:1{path}\r\n"),
                    0,
                ),
                b"",
            ),
            (_, None) => (head("404 Not Found", "", 10), b"not found\n"),
            (mode, Some(object)) => match range.as_deref().map(parse_range) {
                Some(_) if mode == Mode::NoRanges => (head("200 OK", "", object.len()), object),
                None => (head("200 OK", "", object.len()), object),
                Some(Some((first, last))) if first <= last && last < object.len() => {
                    let total = object.len();
                    let label = match mode {
                        Mode::ShiftedRange => {
                            format!(
                                "Content-Range: bytes {}-{}/{total}\r\n",
                                first + 1,
                                last + 1
                            )
                        }
                        Mode::UnlabelledRange => String::new(),
                        _ => format!("Content-Range: bytes {first}-{last}/{total}\r\n"),
                    };
                    let end = if mode == Mode::ShortRange {
                        last
                    } else {
                        last + 1
                    };
                    let body = &object[first..end];
                    (head("206 Partial Content", &label, body.len()), body)
                }
                Some(_) => (
                    head(
                        "416 Range Not Satisfiable",
                        &format!("Content-Range: bytes */{}\r\n", object.len()),
                        0,
                    ),
                    b"",
                ),
            },
        };
        if stream.write_all(head.as_bytes()).is_err() || stream.write_all(body).is_err() {
            return;
        }
    }
}
