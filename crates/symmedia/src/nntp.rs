//! NNTP client of the built-in Usenet engine (M2b; RFC 3977, AUTHINFO from RFC 4643). Blocking,
//! one connection per worker thread. TLS over rustls with the Mozilla roots (webpki-roots), the
//! same trust the HTTP client uses. Passwords never appear in errors.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Longest line we accept from a server; yEnc lines are 128 to 256 bytes.
const MAX_LINE: usize = 16 * 1024;
/// Most bytes of one article; usual ones have well under 1 MiB.
pub(crate) const MAX_BODY: usize = 16 << 20;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum NntpError {
    #[error("cannot connect: {0}")]
    Connect(String),
    #[error("TLS: {0}")]
    Tls(String),
    #[error("connection lost: {0}")]
    Io(String),
    #[error("login rejected ({0})")]
    Auth(String),
    /// 400 or 502 at the greeting, or a 502 to the login that names too many connections:
    /// busy or at the connection limit of the account.
    #[error("server refuses the connection ({0})")]
    Refused(String),
    /// 430 (or 423): the article is not on this server.
    #[error("no such article")]
    Missing,
    #[error("unexpected answer: {0}")]
    Protocol(String),
}

impl From<std::io::Error> for NntpError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            Arc::new(
                rustls::ClientConfig::builder_with_provider(provider)
                    .with_safe_default_protocol_versions()
                    .expect("aws-lc-rs supports the default TLS versions")
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            )
        })
        .clone()
}

pub struct Conn {
    io: BufReader<Stream>,
    pub greeting: String,
}

impl Conn {
    /// Connects, reads the greeting (200 or 201).
    pub fn open(host: &str, port: u16, tls: bool, timeout: Duration) -> Result<Self, NntpError> {
        Self::open_with(host, port, tls.then(tls_config), timeout)
    }

    /// `open` with a given TLS setup; tests trust their own certificate this way.
    pub(crate) fn open_with(
        host: &str,
        port: u16,
        tls: Option<Arc<rustls::ClientConfig>>,
        timeout: Duration,
    ) -> Result<Self, NntpError> {
        let addr = (host, port)
            .to_socket_addrs()
            .map_err(|e| NntpError::Connect(format!("{host}: {e}")))?
            .next()
            .ok_or_else(|| NntpError::Connect(format!("{host}: no address")))?;
        let tcp = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| NntpError::Connect(format!("{host}:{port}: {e}")))?;
        tcp.set_read_timeout(Some(timeout))?;
        tcp.set_write_timeout(Some(timeout))?;
        tcp.set_nodelay(true)?;
        let stream = if let Some(config) = tls {
            let name = rustls::pki_types::ServerName::try_from(host.to_owned())
                .map_err(|e| NntpError::Tls(e.to_string()))?;
            let conn = rustls::ClientConnection::new(config, name)
                .map_err(|e| NntpError::Tls(e.to_string()))?;
            let mut s = rustls::StreamOwned::new(conn, tcp);
            // Finish the handshake now, so certificate errors read as TLS errors.
            while s.conn.is_handshaking() {
                s.conn
                    .complete_io(&mut s.sock)
                    .map_err(|e| NntpError::Tls(e.to_string()))?;
            }
            Stream::Tls(Box::new(s))
        } else {
            Stream::Plain(tcp)
        };
        let mut conn = Self {
            io: BufReader::with_capacity(256 * 1024, stream),
            greeting: String::new(),
        };
        let (code, text) = conn.status()?;
        match code {
            200 | 201 => {
                conn.greeting = text;
                Ok(conn)
            }
            400 | 502 => Err(NntpError::Refused(format!("{code} {text}"))),
            _ => Err(NntpError::Protocol(format!("{code} {text}"))),
        }
    }

    fn line(&mut self, buf: &mut Vec<u8>) -> Result<(), NntpError> {
        buf.clear();
        let n = (&mut self.io)
            .take(MAX_LINE as u64)
            .read_until(b'\n', buf)?;
        if n == 0 {
            return Err(NntpError::Io("closed by server".into()));
        }
        if buf.last() != Some(&b'\n') {
            return Err(NntpError::Protocol("line too long".into()));
        }
        while matches!(buf.last(), Some(b'\n' | b'\r')) {
            buf.pop();
        }
        Ok(())
    }

    fn status(&mut self) -> Result<(u16, String), NntpError> {
        let mut buf = Vec::new();
        self.line(&mut buf)?;
        let text = String::from_utf8_lossy(&buf).into_owned();
        let code = text
            .get(..3)
            .and_then(|c| c.parse().ok())
            .ok_or_else(|| NntpError::Protocol(text.chars().take(80).collect()))?;
        Ok((code, text.get(4..).unwrap_or("").to_owned()))
    }

    fn command(&mut self, line: &str) -> Result<(u16, String), NntpError> {
        let stream = self.io.get_mut();
        stream.write_all(line.as_bytes())?;
        stream.write_all(b"\r\n")?;
        stream.flush()?;
        self.status()
    }

    /// AUTHINFO USER/PASS. 281 is success; 481, 482 and 502 mean wrong credentials or a
    /// blocked account, except a 502 "too many connections", which is a connection limit (#34).
    pub fn login(&mut self, user: &str, password: &str) -> Result<(), NntpError> {
        let (code, text) = self.command(&format!("AUTHINFO USER {user}"))?;
        let (code, text) = match code {
            281 => return Ok(()),
            381 => self.command(&format!("AUTHINFO PASS {password}"))?,
            _ => (code, text),
        };
        match code {
            281 => Ok(()),
            502 if text.to_ascii_lowercase().contains("too many connections") => {
                Err(NntpError::Refused(format!("{code} {text}")))
            }
            481 | 482 | 502 => Err(NntpError::Auth(format!("{code} {text}"))),
            _ => Err(NntpError::Protocol(format!("{code} {text}"))),
        }
    }

    /// Server time; a cheap command to prove the session works.
    pub fn date(&mut self) -> Result<String, NntpError> {
        match self.command("DATE")? {
            (111, t) => Ok(t),
            (480, t) => Err(NntpError::Auth(format!("480 {t}"))),
            (c, t) => Err(NntpError::Protocol(format!("{c} {t}"))),
        }
    }

    /// Asks for an article with `command`; `good` is the answer of a server that has it.
    fn article(&mut self, command: &str, good: u16, message_id: &str) -> Result<(), NntpError> {
        let id = message_id
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>');
        if id.is_empty() || id.contains(['\r', '\n', ' ', '<', '>']) {
            return Err(NntpError::Protocol("invalid message id".into()));
        }
        match self.command(&format!("{command} <{id}>"))? {
            (code, _) if code == good => Ok(()),
            (430 | 423, _) => Err(NntpError::Missing),
            (480, t) => Err(NntpError::Auth(format!("480 {t}"))),
            (c, t) => Err(NntpError::Protocol(format!("{c} {t}"))),
        }
    }

    /// Whether the server has an article, without fetching it.
    pub fn stat(&mut self, message_id: &str) -> Result<(), NntpError> {
        self.article("STAT", 223, message_id)
    }

    /// The body of an article, dot-unstuffed, lines joined with `\n`.
    pub fn body(&mut self, message_id: &str) -> Result<Vec<u8>, NntpError> {
        self.article("BODY", 222, message_id)?;
        let mut out = Vec::with_capacity(800 * 1024);
        let mut buf = Vec::with_capacity(512);
        loop {
            self.line(&mut buf)?;
            if buf == b"." {
                return Ok(out);
            }
            let line = buf.strip_prefix(b".").unwrap_or(&buf);
            out.extend_from_slice(line);
            out.push(b'\n');
            if out.len() > MAX_BODY {
                return Err(NntpError::Protocol("article too long".into()));
            }
        }
    }

    pub fn quit(mut self) {
        let _ = self.command("QUIT");
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, mpsc};
    use std::thread::Thread;
    use std::time::{Duration, Instant};

    /// A tiny NNTP server for tests: greeting, AUTHINFO with one account, DATE, BODY and STAT
    /// from a map.
    pub fn serve(
        user: &'static str,
        password: &'static str,
        articles: Vec<(&'static str, Vec<u8>)>,
    ) -> u16 {
        let articles = articles
            .into_iter()
            .map(|(id, body)| (id.to_owned(), body))
            .collect();
        serve_with(user, password, articles, std::time::Duration::ZERO).0
    }

    /// Set by a measurement: waits end on time. Operating system timers are stretched for a
    /// background process (30 ms become 130 ms on macOS), so one clock thread spins and wakes
    /// whoever is due instead.
    pub static ON_TIME: AtomicBool = AtomicBool::new(false);

    /// Waits `delay`.
    pub fn wait(delay: Duration) {
        if delay.is_zero() || !ON_TIME.load(Ordering::Relaxed) {
            return std::thread::sleep(delay);
        }
        static CLOCK: OnceLock<mpsc::Sender<(Instant, Thread)>> = OnceLock::new();
        let clock = CLOCK.get_or_init(|| {
            let (send, due) = mpsc::channel::<(Instant, Thread)>();
            std::thread::spawn(move || {
                let mut waiting: Vec<(Instant, Thread)> = Vec::new();
                loop {
                    if waiting.is_empty() {
                        let Ok(next) = due.recv() else { return };
                        waiting.push(next);
                    }
                    waiting.extend(due.try_iter());
                    let now = Instant::now();
                    waiting.retain(|(at, thread)| {
                        let early = *at > now;
                        if !early {
                            thread.unpark();
                        }
                        early
                    });
                    std::hint::spin_loop();
                }
            });
            send
        });
        let at = Instant::now() + delay;
        let _ = clock.send((at, std::thread::current()));
        while Instant::now() < at {
            std::thread::park();
        }
    }

    /// `serve` with a pause before the greeting and every answer (the round trip); returns the
    /// port and the log of BODY requests (message ids, in order).
    pub fn serve_with(
        user: &'static str,
        password: &'static str,
        articles: Vec<(String, Vec<u8>)>,
        delay: std::time::Duration,
    ) -> (u16, Arc<Mutex<Vec<String>>>) {
        serve_full(user, password, articles, delay, Vec::new())
    }

    /// `serve` whose first connections answer the password with the given lines, one each,
    /// and close; later connections are served.
    pub fn serve_refusing(
        user: &'static str,
        password: &'static str,
        articles: Vec<(String, Vec<u8>)>,
        refusals: Vec<&'static str>,
    ) -> u16 {
        serve_full(
            user,
            password,
            articles,
            std::time::Duration::ZERO,
            refusals,
        )
        .0
    }

    fn serve_full(
        user: &'static str,
        password: &'static str,
        articles: Vec<(String, Vec<u8>)>,
        delay: std::time::Duration,
        refusals: Vec<&'static str>,
    ) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let articles = Arc::new(articles);
        let requests = log.clone();
        std::thread::spawn(move || {
            let mut refusals = refusals.into_iter();
            for stream in listener.incoming().flatten() {
                let refusal = refusals.next();
                let articles = articles.clone();
                let requests = requests.clone();
                std::thread::spawn(move || {
                    let mut w = stream.try_clone().unwrap();
                    let mut r = BufReader::new(stream);
                    let mut authed = user.is_empty();
                    wait(delay);
                    let _ = w.write_all(b"200 test server ready\r\n");
                    let mut line = String::new();
                    while r.read_line(&mut line).unwrap_or(0) > 0 {
                        let l = line.trim_end().to_owned();
                        line.clear();
                        let reply: Vec<u8> = if l == format!("AUTHINFO USER {user}") {
                            b"381 password required\r\n".to_vec()
                        } else if let Some(answer) = refusal
                            && l.starts_with("AUTHINFO PASS")
                        {
                            let _ = w.write_all(format!("{answer}\r\n").as_bytes());
                            return;
                        } else if l == format!("AUTHINFO PASS {password}") {
                            authed = true;
                            b"281 ok\r\n".to_vec()
                        } else if l.starts_with("AUTHINFO") {
                            b"481 rejected\r\n".to_vec()
                        } else if !authed {
                            b"480 authentication required\r\n".to_vec()
                        } else if l == "DATE" {
                            b"111 20261110120000\r\n".to_vec()
                        } else if let Some(id) =
                            l.strip_prefix("STAT <").and_then(|x| x.strip_suffix('>'))
                        {
                            if articles.iter().any(|(i, _)| i == id) {
                                b"223 0 there\r\n".to_vec()
                            } else {
                                b"430 no such article\r\n".to_vec()
                            }
                        } else if let Some(id) =
                            l.strip_prefix("BODY <").and_then(|x| x.strip_suffix('>'))
                        {
                            requests.lock().unwrap().push(id.to_owned());
                            match articles.iter().find(|(i, _)| i == id) {
                                Some((_, body)) => {
                                    let mut out = b"222 0 body\r\n".to_vec();
                                    for line in body.split(|b| *b == b'\n') {
                                        if line.starts_with(b".") {
                                            out.push(b'.');
                                        }
                                        out.extend_from_slice(line);
                                        out.extend_from_slice(b"\r\n");
                                    }
                                    out.extend_from_slice(b".\r\n");
                                    out
                                }
                                None => b"430 no such article\r\n".to_vec(),
                            }
                        } else if l == "QUIT" {
                            let _ = w.write_all(b"205 bye\r\n");
                            return;
                        } else {
                            b"500 unknown\r\n".to_vec()
                        };
                        wait(delay);
                        if w.write_all(&reply).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (port, log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_date_body_and_missing() {
        let port = testing::serve(
            "u",
            "p",
            vec![("a@b", b"line one\n.starts with a dot\nend".to_vec())],
        );
        let t = Duration::from_secs(5);
        let mut c = Conn::open("127.0.0.1", port, false, t).unwrap();
        assert_eq!(c.greeting, "test server ready");
        assert_eq!(
            c.date(),
            Err(NntpError::Auth("480 authentication required".into()))
        );
        assert_eq!(
            c.login("u", "wrong"),
            Err(NntpError::Auth("481 rejected".into()))
        );
        c.login("u", "p").unwrap();
        assert_eq!(c.date().unwrap(), "20261110120000");
        assert_eq!(
            c.body("<a@b>").unwrap(),
            b"line one\n.starts with a dot\nend\n"
        );
        assert_eq!(c.body("nope@b"), Err(NntpError::Missing));
        assert_eq!(c.stat("<a@b>"), Ok(()));
        assert_eq!(c.stat("nope@b"), Err(NntpError::Missing));
        assert!(matches!(c.body("bad id"), Err(NntpError::Protocol(_))));
        c.quit();
        assert!(matches!(
            Conn::open("127.0.0.1", 1, false, t),
            Err(NntpError::Connect(_))
        ));
    }

    /// A server that never ends an article must not fill the memory.
    #[test]
    fn an_article_without_end_is_given_up() {
        let line = [vec![b'x'; 1023], vec![b'\n']].concat();
        let long = line.repeat(MAX_BODY / 1024 + 1);
        let fits = line.repeat(MAX_BODY / 1024 - 1);
        let port = testing::serve("", "", vec![("long@b", long), ("fits@b", fits)]);
        let mut c = Conn::open("127.0.0.1", port, false, Duration::from_secs(20)).unwrap();
        assert!(c.body("fits@b").unwrap().len() >= MAX_BODY - 1024);
        assert_eq!(
            c.body("long@b"),
            Err(NntpError::Protocol("article too long".into()))
        );
    }

    /// TLS: our own certificate is accepted when trusted and refused with the public roots
    /// (fails closed); the conversation runs inside the tunnel.
    #[test]
    fn tls_trusted_and_refused() {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let cert_der = cert.der().clone();
        let key = rustls::pki_types::PrivateKeyDer::try_from(signing_key.serialize_der()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server = Arc::new(
            rustls::ServerConfig::builder_with_provider(provider.clone())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert_der.clone()], key)
                .unwrap(),
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for tcp in listener.incoming().flatten() {
                let conn = rustls::ServerConnection::new(server.clone()).unwrap();
                let mut s = rustls::StreamOwned::new(conn, tcp);
                if s.write_all(b"200 tls ready\r\n")
                    .and_then(|()| s.flush())
                    .is_err()
                {
                    continue;
                }
                let mut r = BufReader::new(s);
                let mut line = String::new();
                while r.read_line(&mut line).unwrap_or(0) > 0 {
                    let reply: &[u8] = match line.trim_end() {
                        "DATE" => b"111 20261110120000\r\n",
                        _ => b"205 bye\r\n",
                    };
                    line.clear();
                    if r.get_mut()
                        .write_all(reply)
                        .and_then(|()| r.get_mut().flush())
                        .is_err()
                    {
                        break;
                    }
                }
            }
        });
        let t = Duration::from_secs(5);
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert_der).unwrap();
        let trusted = Arc::new(
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        );
        let mut c = Conn::open_with("127.0.0.1", port, Some(trusted), t).unwrap();
        assert_eq!(c.greeting, "tls ready");
        assert_eq!(c.date().unwrap(), "20261110120000");
        c.quit();
        let refused = Conn::open("127.0.0.1", port, true, t);
        assert!(
            matches!(&refused, Err(NntpError::Tls(e)) if e.contains("certificate")),
            "{:?}",
            refused.err()
        );
        // Plain text against a TLS port is no greeting either.
        assert!(Conn::open("127.0.0.1", port, false, Duration::from_secs(2)).is_err());
    }

    #[test]
    fn a_502_naming_too_many_connections_is_a_limit_not_a_rejected_login() {
        let port = testing::serve_refusing(
            "u",
            "p",
            Vec::new(),
            vec![
                "502 Too Many Connections for this account",
                "502 access denied",
                "481 too many connections",
                "482 rejected",
            ],
        );
        let login = || {
            Conn::open("127.0.0.1", port, false, Duration::from_secs(5))
                .unwrap()
                .login("u", "p")
                .unwrap_err()
        };
        assert_eq!(
            login(),
            NntpError::Refused("502 Too Many Connections for this account".into())
        );
        assert_eq!(login(), NntpError::Auth("502 access denied".into()));
        assert_eq!(login(), NntpError::Auth("481 too many connections".into()));
        assert_eq!(login(), NntpError::Auth("482 rejected".into()));
    }

    #[test]
    fn errors_never_carry_the_password() {
        let port = testing::serve("u", "p", vec![]);
        let mut c = Conn::open("127.0.0.1", port, false, Duration::from_secs(5)).unwrap();
        let e = c.login("u", "s3cr3t-pass").unwrap_err().to_string();
        assert!(!e.contains("s3cr3t-pass"), "{e}");
    }
}
