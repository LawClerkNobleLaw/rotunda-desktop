// The one-time pass back from the browser after "Continue with Google".
//
// Google refuses to sign anyone in inside an app window, so the app sends
// that one step to the person's own browser. When they are done there, the
// site sends the browser to http://127.0.0.1:<port>/rotunda-signin?code=<pass>,
// an address only this computer can reach, and this listener picks the pass
// up and hands it to the app. (This is how desktop apps are meant to do it:
// RFC 8252, "OAuth 2.0 for Native Apps".)
//
// It is deliberately small and suspicious, because anything on this computer
// can knock on that port:
// - it listens on 127.0.0.1 only, never on the network;
// - it answers exactly one kind of request, and only the first good one;
// - it reads with a time limit and a size limit, and a few connections at a
//   time at most, so a stuck or hostile connection can't hang or bloat it;
// - it stops by itself after ten minutes, or as soon as a newer sign-in
//   attempt starts its own listener.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

// How long the app waits for the person to finish in the browser.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(10 * 60);

// A browser's request for the page is well under 2 KB; 8 KB leaves room for
// long cookies-free headers and refuses anything bigger.
const MAX_REQUEST: usize = 8 * 1024;
// One request has this long, in all, to arrive.
const READ_LIMIT: Duration = Duration::from_secs(5);
// Browsers sometimes open a spare connection or two ahead of time; more than
// this at once is not a browser.
const MAX_CONNECTIONS: usize = 8;
// How often the waiting loop checks whether it should stop.
const TICK: Duration = Duration::from_millis(50);

const PATH: &str = "/rotunda-signin";

const SIGNED_IN_PAGE: &str = "<!doctype html>
<html lang=\"en\"><head><meta charset=\"utf-8\"><title>Signed in to Rotunda</title>
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">
<style>body{font-family:system-ui,-apple-system,'Segoe UI',sans-serif;margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#fff;color:#111}main{max-width:28rem;padding:2rem;text-align:center}h1{font-size:1.4rem;font-weight:600;margin:0 0 .75rem}p{margin:0;line-height:1.5;color:#444}</style>
</head><body><main><h1>You're signed in.</h1><p>You can close this tab and go back to Rotunda.</p></main></body></html>
";

// Which listener, if any, is waiting now. Starting a new one replaces the
// old: the number goes up, and the old one notices and stops.
pub struct Waiting {
    now: Mutex<(u64, Option<u16>)>,
}

impl Waiting {
    pub const fn new() -> Self {
        Waiting { now: Mutex::new((0, None)) }
    }

    // The port of the listener still waiting for a pass, if there is one.
    pub fn port(&self) -> Option<u16> {
        self.lock().1
    }

    fn lock(&self) -> MutexGuard<'_, (u64, Option<u16>)> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_current(&self, generation: u64) -> bool {
        self.lock().0 == generation
    }

    fn finish(&self, generation: u64) {
        let mut now = self.lock();
        if now.0 == generation {
            now.1 = None;
        }
    }
}

// A pass is what the site made it: letters, digits, '-' and '_', no more
// than 128 of them. Anything else is not from the site.
pub fn valid_code(code: &str) -> bool {
    (1..=128).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    SignedIn(String),
    NotFound,
    BadRequest,
}

// The first line of an HTTP request, e.g. "GET /rotunda-signin?code=abc HTTP/1.1".
// Only that exact shape, with a good pass and nothing else in the address,
// counts. Another path or method is "not found"; the right path with a
// missing or odd pass, or a line that isn't HTTP at all, is a bad request.
pub fn answer_for(request_line: &str) -> Answer {
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Answer::BadRequest;
    };
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1") || method.is_empty() || !target.starts_with('/') {
        return Answer::BadRequest;
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    if method != "GET" || path != PATH {
        return Answer::NotFound;
    }
    match query.and_then(|q| q.strip_prefix("code=")) {
        Some(code) if valid_code(code) => Answer::SignedIn(code.to_string()),
        _ => Answer::BadRequest,
    }
}

// Reads one request's headers, within the time and size limits, and works
// out the answer from its first line.
fn read_request(stream: &mut TcpStream) -> Answer {
    let started = Instant::now();
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = &buf[..end];
            let line_end = head.windows(2).position(|w| w == b"\r\n").unwrap_or(head.len());
            return match std::str::from_utf8(&head[..line_end]) {
                Ok(line) => answer_for(line),
                Err(_) => Answer::BadRequest,
            };
        }
        if buf.len() > MAX_REQUEST {
            return Answer::BadRequest;
        }
        let left = READ_LIMIT.saturating_sub(started.elapsed());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            return Answer::BadRequest;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Answer::BadRequest,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return Answer::BadRequest,
        }
    }
}

fn reply(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.set_write_timeout(Some(READ_LIMIT));
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

type OnCode = Box<dyn FnOnce(String) + Send>;

struct Shared {
    waiting: &'static Waiting,
    generation: u64,
    done: AtomicBool,
    open: AtomicUsize,
    on_code: Mutex<Option<OnCode>>,
}

fn serve(shared: &Shared, mut stream: TcpStream) {
    let _ = stream.set_nonblocking(false);
    match read_request(&mut stream) {
        // Only the first good pass, and only while this listener is still
        // the one waiting, is taken; a late or second one is "not found".
        Answer::SignedIn(code) if shared.waiting.is_current(shared.generation) && !shared.done.swap(true, Ordering::SeqCst) => {
            shared.waiting.finish(shared.generation);
            reply(&mut stream, "200 OK", "text/html; charset=utf-8", SIGNED_IN_PAGE);
            let on_code = shared.on_code.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(on_code) = on_code {
                on_code(code);
            }
        }
        Answer::BadRequest => reply(&mut stream, "400 Bad Request", "text/plain; charset=utf-8", "Bad request\n"),
        _ => reply(&mut stream, "404 Not Found", "text/plain; charset=utf-8", "Not found\n"),
    }
}

// Starts waiting for a pass on a port the operating system picks, replacing
// any listener still waiting, and returns that port. `on_code` is called at
// most once, on a background thread, with the first good pass.
pub fn listen<F: FnOnce(String) + Send + 'static>(waiting: &'static Waiting, give_up_after: Duration, on_code: F) -> io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let generation = {
        let mut now = waiting.lock();
        now.0 += 1;
        now.1 = Some(port);
        now.0
    };
    let shared = Arc::new(Shared {
        waiting,
        generation,
        done: AtomicBool::new(false),
        open: AtomicUsize::new(0),
        on_code: Mutex::new(Some(Box::new(on_code))),
    });
    let deadline = Instant::now() + give_up_after;
    thread::spawn(move || {
        while !shared.done.load(Ordering::SeqCst) && waiting.is_current(generation) && Instant::now() < deadline {
            match listener.accept() {
                Ok((stream, _)) => {
                    if shared.open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                        shared.open.fetch_sub(1, Ordering::SeqCst);
                        continue; // dropped: closes the connection
                    }
                    let shared = shared.clone();
                    thread::spawn(move || {
                        serve(&shared, stream);
                        shared.open.fetch_sub(1, Ordering::SeqCst);
                    });
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(TICK),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => thread::sleep(TICK),
            }
        }
        waiting.finish(generation);
        // The listener is dropped here, which closes the port.
    });
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;
    use std::sync::mpsc;

    #[test]
    fn only_a_plain_pass_is_a_pass() {
        assert!(valid_code("abc-DEF_123"));
        assert!(valid_code(&"a".repeat(128)));
        for bad in ["", "a b", "a+b", "a%20b", "a&b=c", "a/b", "ab\r\n", "café", "a.b"] {
            assert!(!valid_code(bad), "{bad:?}");
        }
        assert!(!valid_code(&"a".repeat(129)));
    }

    #[test]
    fn only_get_rotunda_signin_with_a_good_pass_is_answered() {
        assert_eq!(answer_for("GET /rotunda-signin?code=abc_123-X HTTP/1.1"), Answer::SignedIn("abc_123-X".into()));
        assert_eq!(answer_for("GET /rotunda-signin?code=abc HTTP/1.0"), Answer::SignedIn("abc".into()));
        for not_found in [
            "GET / HTTP/1.1",
            "GET /favicon.ico HTTP/1.1",
            "GET /rotunda-signin/?code=abc HTTP/1.1",
            "GET /Rotunda-Signin?code=abc HTTP/1.1",
            "POST /rotunda-signin?code=abc HTTP/1.1",
            "HEAD /rotunda-signin?code=abc HTTP/1.1",
            "get /rotunda-signin?code=abc HTTP/1.1",
        ] {
            assert_eq!(answer_for(not_found), Answer::NotFound, "{not_found}");
        }
        for bad in [
            "GET /rotunda-signin HTTP/1.1",
            "GET /rotunda-signin? HTTP/1.1",
            "GET /rotunda-signin?code= HTTP/1.1",
            "GET /rotunda-signin?code=a%20b HTTP/1.1",
            "GET /rotunda-signin?code=abc&x=1 HTTP/1.1",
            "GET /rotunda-signin?x=1&code=abc HTTP/1.1",
            "GET /rotunda-signin?code=abc HTTP/2",
            "GET /rotunda-signin?code=abc",
            "GET  /rotunda-signin?code=abc HTTP/1.1",
            "GET /rotunda-signin?code=abc HTTP/1.1 extra",
            "GET http://127.0.0.1/rotunda-signin?code=abc HTTP/1.1",
            "",
            "hello",
        ] {
            assert_eq!(answer_for(bad), Answer::BadRequest, "{bad}");
        }
        let long = format!("GET /rotunda-signin?code={} HTTP/1.1", "a".repeat(129));
        assert_eq!(answer_for(&long), Answer::BadRequest);
    }

    fn ask(port: u16, request: &[u8]) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let _ = stream.write_all(request);
        let _ = stream.shutdown(Shutdown::Write);
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    fn get(port: u16, target: &str) -> String {
        ask(port, format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: test\r\n\r\n").as_bytes())
    }

    fn wait_until_closed(port: u16) -> bool {
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            if TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn the_listener_takes_one_good_pass_then_stops() {
        static WAITING: Waiting = Waiting::new();
        let (tx, rx) = mpsc::channel();
        let port = listen(&WAITING, Duration::from_secs(60), move |code| tx.send(code).unwrap()).unwrap();
        assert_ne!(port, 0);
        assert_eq!(WAITING.port(), Some(port));

        let r = get(port, "/");
        assert!(r.starts_with("HTTP/1.1 404 "), "{r}");
        let r = get(port, "/rotunda-signin?code=bad%20code");
        assert!(r.starts_with("HTTP/1.1 400 "), "{r}");
        let r = ask(port, b"POST /rotunda-signin?code=abc HTTP/1.1\r\nContent-Length: 0\r\n\r\n");
        assert!(r.starts_with("HTTP/1.1 404 "), "{r}");
        // Far more than any browser sends, and never finished.
        let r = ask(port, format!("GET /rotunda-signin?code=abc HTTP/1.1\r\nX: {}\r\n", "a".repeat(20_000)).as_bytes());
        assert!(r.is_empty() || r.starts_with("HTTP/1.1 400 "), "{r}");
        // A connection that hangs up without saying anything.
        drop(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap());
        assert!(rx.try_recv().is_err(), "nothing so far is a pass");
        assert_eq!(WAITING.port(), Some(port), "still waiting");

        let r = get(port, "/rotunda-signin?code=Good_Pass-123");
        assert!(r.starts_with("HTTP/1.1 200 OK\r\n"), "{r}");
        assert!(r.contains("\r\nCache-Control: no-store\r\n"), "{r}");
        assert!(r.contains("\r\nReferrer-Policy: no-referrer\r\n"), "{r}");
        assert!(r.contains("You can close this tab and go back to Rotunda."), "{r}");
        assert!(!r.contains("http://") && !r.contains("https://") && !r.contains("src="), "no outside resources");
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), "Good_Pass-123");

        assert!(wait_until_closed(port), "stops listening after a good pass");
        assert_eq!(WAITING.port(), None);
        assert!(rx.try_recv().is_err(), "only one pass is handed on");
    }

    #[test]
    fn a_slow_connection_does_not_hold_up_the_pass() {
        static WAITING: Waiting = Waiting::new();
        let (tx, rx) = mpsc::channel();
        let port = listen(&WAITING, Duration::from_secs(60), move |code| tx.send(code).unwrap()).unwrap();
        // Opened and left silent, like a browser's spare connection.
        let _idle = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let started = Instant::now();
        let r = get(port, "/rotunda-signin?code=abc");
        assert!(r.starts_with("HTTP/1.1 200 OK\r\n"), "{r}");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), "abc");
    }

    #[test]
    fn a_new_listener_replaces_the_old_and_each_gives_up_in_time() {
        static WAITING: Waiting = Waiting::new();
        let (tx, rx) = mpsc::channel();
        let tx2 = tx.clone();
        let first = listen(&WAITING, Duration::from_secs(60), move |code| tx.send(("first", code)).unwrap()).unwrap();
        let second = listen(&WAITING, Duration::from_millis(500), move |code| tx2.send(("second", code)).unwrap()).unwrap();
        assert_ne!(first, second);
        assert_eq!(WAITING.port(), Some(second));
        assert!(wait_until_closed(first), "the old listener stops");
        assert!(wait_until_closed(second), "the new one gives up by itself");
        assert_eq!(WAITING.port(), None);
        assert!(rx.try_recv().is_err());
    }
}
