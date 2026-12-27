//! Short-lived owner session. Static assets carry no capability. Never log HTTP
//! requests, put the secret in a query parameter, or let the client pick a store.
use super::{MAX_REQUEST, Result, Scope, handle};
use hypertrial_orchestration::ports::NonceSource;
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    time::{Duration, Instant},
};

const HEADER: usize = 8192;
const TIMEOUT: Duration = Duration::from_secs(4);
const LIFETIME: Duration = Duration::from_secs(3600);
struct Session {
    host: String,
    secret: String,
    owner: String,
}

enum Route {
    Asset(&'static str, &'static str),
    Review(Vec<u8>),
}
macro_rules! asset {
    ($name:literal, $mime:literal) => {
        Route::Asset(
            $mime,
            include_str!(concat!("../../../../../ui/public/", $name)),
        )
    };
}

fn route(mut input: impl Read, session: &Session) -> Result<Route> {
    let mut buf = [0; HEADER];
    let mut used = 0;
    loop {
        let n = input.read(&mut buf[used..])?;
        if n == 0 {
            return Err("invalid header".into());
        }
        used += n;
        if buf[used.saturating_sub(n + 3)..used]
            .windows(4)
            .any(|s| s == b"\r\n\r\n")
        {
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut req = httparse::Request::new(&mut headers);
    let httparse::Status::Complete(offset) = req.parse(&buf[..used])? else {
        return Err("missing headers".into());
    };
    let mut fields = std::collections::BTreeMap::new();
    for h in req.headers.iter() {
        if fields
            .insert(h.name.to_ascii_lowercase(), std::str::from_utf8(h.value)?)
            .is_some()
        {
            return Err("duplicate header".into());
        }
    }
    let field = |key: &str| fields.get(key).copied().unwrap_or_default();
    if req.version != Some(1)
        || field("host") != session.host
        || fields.contains_key("transfer-encoding")
        || fields.contains_key("expect")
    {
        return Err("invalid request".into());
    }
    let path = req.path.take();
    if req.method == Some("GET") {
        return Ok(match path {
            Some("/") => asset!("index.html", "text/html"),
            Some("/app.js") => asset!("app.js", "text/javascript"),
            Some("/state.js") => asset!("state.js", "text/javascript"),
            Some("/app.css") => asset!("app.css", "text/css"),
            _ => return Err("unknown path".into()),
        });
    }
    if req.method != Some("POST")
        || path != Some("/review")
        || field("origin") != format!("http://{}", session.host)
        || field("content-type") != "application/json"
        || field("x-session") != session.secret
    {
        return Err("unauthorized".into());
    }
    let length: usize = field("content-length").parse()?;
    if length > MAX_REQUEST as usize || used - offset > length {
        return Err("invalid length".into());
    }
    let mut body = vec![0; length];
    (&buf[offset..used]).chain(input).read_exact(&mut body)?;
    Ok(Route::Review(body))
}

fn respond(mut stream: TcpStream, session: &Session, scope: &Scope) -> Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let response;
    let (status, mime, text) = match route(&stream, session) {
        Err(_) => ("403 Forbidden", "text/plain", "Request denied"),
        Ok(Route::Asset(mime, text)) => ("200 OK", mime, text),
        Ok(Route::Review(body)) => match handle(scope, &body, Some(&session.owner)) {
            Ok(data) => {
                response = data.to_string();
                ("200 OK", "application/json", response.as_str())
            }
            Err(_) => (
                "409 Conflict",
                "text/plain",
                "Review unavailable or action refused",
            ),
        },
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: {mime}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\r\n{text}",
        text.len()
    )?;
    Ok(())
}

pub(super) fn serve(scope: Scope) -> Result<()> {
    scope.load(&scope.pinned()?)?;
    eprintln!(
        "Local owner review of {} at {}. Personal actions require Touch ID. Enter your name for attribution or press Return to cancel.",
        scope.target, scope.revision
    );
    let mut name = String::new();
    io::stdin().read_line(&mut name)?;
    let name = name.trim();
    if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
        return Err("owner review cancelled".into());
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let session = Session {
        host: listener.local_addr()?.to_string(),
        secret: crate::ports::OsNonce::new()?.next_nonce(),
        owner: format!("owner/{name}"),
    };
    eprintln!(
        "Private owner link, valid for one hour. Keep it private. Ctrl-C ends the session.\nhttp://{}/#{}",
        session.host, session.secret
    );
    let start = Instant::now();
    while start.elapsed() < LIFETIME {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                let _ = respond(stream, &session, &scope);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn browser_trial(scope: &Scope, finding: &str, answer: &str) -> Result<()> {
    use std::process::{Command, Stdio};
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let session = Session {
        host: listener.local_addr()?.to_string(),
        secret: crate::ports::OsNonce::new()?.next_nonce(),
        owner: "owner/synthetic-fixture".into(),
    };
    let payload = serde_json::json!({"url":format!("http://{}/#{}",session.host,session.secret),"finding":finding,"answer":answer});
    let mut child = Command::new("node")
        .arg("trial-response.mjs")
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../ui"))
        .stdin(Stdio::piped())
        .spawn()?;
    writeln!(child.stdin.take().ok_or("browser input")?, "{payload}")?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(85) {
        if let Some(result) = child.try_wait()? {
            return if result.success() {
                Ok(())
            } else {
                Err("browser trial failed".into())
            };
        }
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                let _ = respond(stream, &session, scope);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(15))
            }
            Err(e) => return Err(e.into()),
        }
    }
    let _ = child.kill();
    child.wait()?;
    Err("browser trial timed out".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loopback_rejects_cross_site_ambiguous_and_incomplete_requests() {
        let session = Session {
            host: "127.0.0.1:9090".into(),
            secret: "test".into(),
            owner: "test".into(),
        };
        let post = "POST /review HTTP/1.1\r\nHost: 127.0.0.1:9090\r\nOrigin: http://127.0.0.1:9090\r\nContent-Type: application/json\r\nX-Session: test\r\nContent-Length: 2\r\n\r\n{}";
        assert!(matches!(route(post.as_bytes(),&session),Ok(Route::Review(v)) if v == b"{}"));
        for (a, b) in [
            ("Host: 127.0.0.1", "Host: localhost"),
            ("http://127.0.0.1", "https://evil.example"),
            ("test", "other"),
            ("test", "test\r\nX-Session: test"),
            ("test", "test\r\nTransfer-Encoding: chunked"),
            ("Length: 2", "Length: 16385"),
            ("{}", "{"),
            ("/review", "/review?token=test"),
            ("application/json", "text/plain"),
        ] {
            assert!(route(post.replace(a, b).as_bytes(), &session).is_err());
        }
    }
}
