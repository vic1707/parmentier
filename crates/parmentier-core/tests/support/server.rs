// SPDX-License-Identifier: 0BSD
//! A local HTTPS server, with a certificate made for the test, or a plain
//! HTTP one: no test reaches the real network.
#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
};

use parmentier_core::{BaseUrl, Roots, Transport};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::{ServerConfig, ServerConnection, StreamOwned, pki_types::PrivateKeyDer};

/// What the server answers at a path.
#[derive(Clone)]
pub enum Reply {
    Ok(Vec<u8>),
    /// A file sent as an attachment, as Google Drive sends one.
    Attachment(Vec<u8>),
    /// A redirect to a path of this server.
    Redirect(String),
    /// A redirect to any URL.
    RedirectTo(String),
    Status(u16),
}

/// One request: its path (with the query) and its `authorization` header.
#[derive(Clone, Debug)]
pub struct Request {
    pub path: String,
    pub authorization: Option<String>,
}

pub struct Server {
    pub base: String,
    root: Vec<u8>,
    routes: Arc<Mutex<BTreeMap<String, Reply>>>,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    /// An HTTPS server.
    pub fn start() -> Self {
        Self::listen(true)
    }

    /// A plain HTTP server.
    pub fn start_plain() -> Self {
        Self::listen(false)
    }

    fn listen(tls: bool) -> Self {
        let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["127.0.0.1".to_owned()])
            .unwrap()
            .signed_by(&key, &ca)
            .unwrap();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            )
            .unwrap();
        let config = tls.then(|| Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!(
            "{}://127.0.0.1:{}/",
            if tls { "https" } else { "http" },
            listener.local_addr().unwrap().port()
        );
        let routes: Arc<Mutex<BTreeMap<String, Reply>>> = Arc::default();
        let requests: Arc<Mutex<Vec<Request>>> = Arc::default();
        {
            let (routes, requests, base) =
                (Arc::clone(&routes), Arc::clone(&requests), base.clone());
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let (config, routes, requests, base) = (
                        config.clone(),
                        Arc::clone(&routes),
                        Arc::clone(&requests),
                        base.clone(),
                    );
                    thread::spawn(move || {
                        let _ = match config {
                            Some(config) => serve_tls(stream, &config, &routes, &requests, &base),
                            None => serve(stream, &routes, &requests, &base),
                        };
                    });
                }
            });
        }
        Self {
            base,
            root: ca.der().to_vec(),
            routes,
            requests,
        }
    }

    /// Answers `reply` at `path`, which starts with `/`.
    pub fn route(&self, path: &str, reply: Reply) {
        self.routes.lock().unwrap().insert(path.to_owned(), reply);
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path.trim_start_matches('/'))
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    /// A transport trusting only this server, with GitHub's three hosts and
    /// Google Drive on it.
    pub fn transport(&self) -> Transport {
        Transport {
            roots: Roots::Only(vec![self.root.clone()]),
            github_api: BaseUrl::parse(&self.url("/api/")).unwrap(),
            github_download: BaseUrl::parse(&self.url("/dl/")).unwrap(),
            github_raw: BaseUrl::parse(&self.url("/raw/")).unwrap(),
            github_token: None,
            google_drive: BaseUrl::parse(&self.url("/drive/")).unwrap(),
        }
    }
}

fn serve_tls(
    stream: TcpStream,
    config: &Arc<ServerConfig>,
    routes: &Mutex<BTreeMap<String, Reply>>,
    requests: &Mutex<Vec<Request>>,
    base: &str,
) -> std::io::Result<()> {
    let connection = ServerConnection::new(Arc::clone(config)).map_err(std::io::Error::other)?;
    let mut tls = StreamOwned::new(connection, stream);
    serve(&mut tls, routes, requests, base)?;
    tls.conn.send_close_notify();
    tls.flush()
}

fn serve(
    mut stream: impl Read + Write,
    routes: &Mutex<BTreeMap<String, Reply>>,
    requests: &Mutex<Vec<Request>>,
    base: &str,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let mut authorization = None;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header)?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("authorization")
        {
            authorization = Some(value.trim().to_owned());
        }
    }
    drop(reader);
    requests.lock().unwrap().push(Request {
        path: path.clone(),
        authorization,
    });
    let reply = routes.lock().unwrap().get(&path).cloned();
    let mut attachment = false;
    let (status, location, body) = match reply {
        Some(Reply::Ok(body)) => ("200 OK".to_owned(), None, body),
        Some(Reply::Attachment(body)) => {
            attachment = true;
            ("200 OK".to_owned(), None, body)
        }
        Some(Reply::Redirect(to)) => (
            "302 Found".to_owned(),
            Some(format!("{base}{}", to.trim_start_matches('/'))),
            Vec::new(),
        ),
        Some(Reply::RedirectTo(to)) => ("302 Found".to_owned(), Some(to), Vec::new()),
        Some(Reply::Status(code)) => (format!("{code} Status"), None, Vec::new()),
        None => ("404 Not Found".to_owned(), None, Vec::new()),
    };
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if attachment {
        head.push_str("Content-Disposition: attachment; filename=\"f.bin\"\r\n");
    }
    if let Some(location) = location {
        head.push_str(&format!("Location: {location}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}
