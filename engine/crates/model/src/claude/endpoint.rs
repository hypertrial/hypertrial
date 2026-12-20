//! Parsing of the API base URL. Only the scheme, host and port are kept. Anything that could hide the real destination
//! (userinfo, a path, a query, a fragment, a backslash, a percent escape, a space or a control character) is refused.

use std::net::ToSocketAddrs;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

/// The outcome of the name lookup before a send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lookup {
    /// The name has at least one address.
    Found,
    /// The name has no address, or the lookup failed.
    NotFound,
    /// The lookup did not finish within its limit.
    TimedOut,
}

/// Whether a host and port have at least one address. The production provider uses the operating system's lookup, which
/// `system_resolve` gives, and a test may give another. It is shared with the lookup thread, hence the `Arc`.
pub(crate) type Resolve = Arc<dyn Fn(&str, u16) -> bool + Send + Sync>;

/// The operating system's lookup, the one `ToSocketAddrs` makes.
pub(crate) fn system_resolve() -> Resolve {
    Arc::new(|host: &str, port: u16| {
        (host, port)
            .to_socket_addrs()
            .is_ok_and(|mut addrs| addrs.next().is_some())
    })
}

/// The scheme of an endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    Https,
    Http,
}

/// A parsed origin: `scheme://host[:port]`. The host is lowercased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub(crate) scheme: Scheme,
    pub(crate) host: String,
    pub(crate) port: Option<u16>,
    bracketed: bool,
}

impl Endpoint {
    /// Parses an origin. Scheme and host are case-insensitive. A trailing slash is allowed; a path is not.
    pub(crate) fn parse(input: &str) -> Result<Self, &'static str> {
        if input
            .bytes()
            .any(|b| b <= b' ' || b == 0x7f || matches!(b, b'?' | b'#' | b'\\' | b'%'))
        {
            return Err(
                "it contains a space, control character, query, fragment, backslash or percent escape",
            );
        }
        let (scheme_text, rest) = input.split_once("://").ok_or("it has no scheme")?;
        let scheme = if scheme_text.eq_ignore_ascii_case("https") {
            Scheme::Https
        } else if scheme_text.eq_ignore_ascii_case("http") {
            Scheme::Http
        } else {
            return Err("the scheme is not http or https");
        };
        let (authority, path) = match rest.find('/') {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, ""),
        };
        if !(path.is_empty() || path == "/") {
            return Err("it has a path; give the origin only");
        }
        if authority.contains('@') {
            return Err("it contains userinfo");
        }
        let (host_text, port_text, bracketed) = if let Some(inner) = authority.strip_prefix('[') {
            let end = inner.find(']').ok_or("the IPv6 host is not closed")?;
            let after = &inner[end + 1..];
            let port = if after.is_empty() {
                None
            } else {
                Some(
                    after
                        .strip_prefix(':')
                        .ok_or("there is text after the IPv6 host")?,
                )
            };
            (&inner[..end], port, true)
        } else {
            match authority.rsplit_once(':') {
                Some((host, port)) => (host, Some(port), false),
                None => (authority, None, false),
            }
        };
        let port = match port_text {
            None => None,
            Some(text) => {
                if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("the port is not a number");
                }
                let port: u16 = text.parse().map_err(|_| "the port is out of range")?;
                if port == 0 {
                    return Err("the port is zero");
                }
                Some(port)
            }
        };
        let host = host_text.to_ascii_lowercase();
        let valid_host = if bracketed {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        } else {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        };
        if !valid_host {
            return Err("the host is empty or has unusual characters");
        }
        Ok(Self {
            scheme,
            host,
            port,
            bracketed,
        })
    }

    /// The host as written in a URL: IPv6 literals are bracketed.
    fn url_host(&self) -> String {
        if self.bracketed {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        }
    }

    /// The origin as a URL prefix, such as `https://api.anthropic.com`.
    pub(crate) fn origin(&self) -> String {
        let scheme = match self.scheme {
            Scheme::Https => "https",
            Scheme::Http => "http",
        };
        match self.port {
            Some(port) => format!("{scheme}://{}:{port}", self.url_host()),
            None => format!("{scheme}://{}", self.url_host()),
        }
    }

    /// The host and port the transfer log records, such as `api.anthropic.com` or `127.0.0.1:9000`.
    pub(crate) fn destination(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.url_host()),
            None => self.url_host(),
        }
    }

    /// A host a test may send to: a loopback host, for a local stub (`127.0.0.1`, `::1` or `localhost`, over http or
    /// https), or a name under the reserved `.invalid` domain, which should not resolve.
    #[cfg(feature = "loopback-test")]
    pub(crate) fn is_test_destination(&self) -> bool {
        matches!(self.host.as_str(), "127.0.0.1" | "::1" | "localhost")
            || self.host.ends_with(".invalid")
    }

    /// Looks up the host and port with `resolve`, and waits at most `limit` for it. The lookup sends nothing to the host.
    /// A lookup still running when the wait ends finishes on its own thread and its result is dropped, as ureq's resolver
    /// leaves one; nothing the caller holds depends on it.
    pub(crate) fn lookup(&self, limit: Duration, resolve: &Resolve) -> Lookup {
        let host = self.host.clone();
        let port = self.port.unwrap_or(match self.scheme {
            Scheme::Https => 443,
            Scheme::Http => 80,
        });
        let resolve = Arc::clone(resolve);
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(resolve(&host, port));
        });
        match receiver.recv_timeout(limit) {
            Ok(true) => Lookup::Found,
            Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => Lookup::NotFound,
            Err(mpsc::RecvTimeoutError::Timeout) => Lookup::TimedOut,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_lookup_reports_found_or_not_found_from_its_resolver() {
        let endpoint = Endpoint::parse("https://api.example.test").expect("the origin parses");
        let found: Resolve = Arc::new(|_: &str, _: u16| true);
        let missing: Resolve = Arc::new(|_: &str, _: u16| false);
        assert_eq!(
            endpoint.lookup(Duration::from_secs(5), &found),
            Lookup::Found
        );
        assert_eq!(
            endpoint.lookup(Duration::from_secs(5), &missing),
            Lookup::NotFound
        );
    }

    #[test]
    fn a_lookup_that_does_not_finish_in_time_is_timed_out() {
        // The resolver waits until the test releases it, after the limit has passed, so the outcome does not race.
        let endpoint = Endpoint::parse("https://api.example.test").expect("the origin parses");
        let (release, gate) = mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate);
        let blocked: Resolve = Arc::new(move |_: &str, _: u16| {
            let _ = gate.lock().expect("the gate").recv();
            true
        });
        assert_eq!(
            endpoint.lookup(Duration::from_millis(10), &blocked),
            Lookup::TimedOut
        );
        let _ = release.send(());
    }

    use super::*;

    fn parse(input: &str) -> Result<Endpoint, &'static str> {
        Endpoint::parse(input)
    }

    #[test]
    fn the_production_origin_is_accepted_in_any_case() {
        let endpoint = parse("HTTPS://API.Anthropic.COM/").expect("parses");
        assert_eq!(endpoint.scheme, Scheme::Https);
        assert_eq!(endpoint.destination(), "api.anthropic.com");
        assert_eq!(endpoint.origin(), "https://api.anthropic.com");
        assert_eq!(
            parse("https://api.anthropic.com:443")
                .expect("parses")
                .destination(),
            "api.anthropic.com:443"
        );
    }

    #[test]
    fn userinfo_is_refused_wherever_it_appears() {
        for input in [
            "http://localhost:8080@evil.com",
            "https://api.anthropic.com@evil.com",
            "https://user:pass@api.anthropic.com",
            "https://api.anthropic.com:443@evil.com",
        ] {
            assert!(parse(input).is_err(), "{input} should be refused");
        }
    }

    #[test]
    fn lookalike_hosts_are_different_hosts() {
        assert!(
            !(parse("http://localhost.evil.com")
                .expect("parses")
                .is_test_destination())
        );
        assert!(
            !(parse("http://127.0.0.1.evil.com")
                .expect("parses")
                .is_test_destination())
        );
        assert_eq!(
            parse("https://api.anthropic.com.evil.com")
                .expect("parses")
                .destination(),
            "api.anthropic.com.evil.com"
        );
    }

    #[test]
    fn a_trailing_dot_is_a_different_host() {
        assert_eq!(
            parse("https://api.anthropic.com.")
                .expect("parses")
                .destination(),
            "api.anthropic.com."
        );
        assert!(
            !parse("http://localhost.")
                .expect("parses")
                .is_test_destination()
        );
    }

    #[test]
    fn ipv6_loopback_is_bracketed_and_loopback() {
        let endpoint = parse("http://[::1]:9000").expect("parses");
        assert!(endpoint.is_test_destination());
        assert_eq!(endpoint.origin(), "http://[::1]:9000");
        assert_eq!(endpoint.destination(), "[::1]:9000");
        assert!(
            parse("https://[::1]")
                .expect("parses")
                .is_test_destination()
        );
        assert!(
            parse("::1").is_err(),
            "an unbracketed IPv6 address has no scheme"
        );
        assert!(
            parse("http://::1").is_err(),
            "an unbracketed IPv6 host is ambiguous"
        );
    }

    #[test]
    fn loopback_uppercase_scheme_and_host_are_accepted() {
        let endpoint = parse("HTTP://LOCALHOST:8080").expect("parses");
        assert!(endpoint.is_test_destination());
        assert_eq!(endpoint.destination(), "localhost:8080");
    }

    #[test]
    fn queries_fragments_paths_and_other_schemes_are_refused() {
        for input in [
            "https://api.anthropic.com?x=1",
            "https://api.anthropic.com#frag",
            "https://api.anthropic.com/v1",
            "https://api.anthropic.com/%2e%2e",
            "https://api.anthropic.com\\evil",
            "https://api.anthropic.com x",
            "ftp://api.anthropic.com",
            "https://",
            "https://:443",
            "https://api.anthropic.com:0",
            "https://api.anthropic.com:99999",
        ] {
            assert!(parse(input).is_err(), "{input} should be refused");
        }
    }
}
