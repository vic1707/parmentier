// SPDX-License-Identifier: 0BSD
//! HTTPS downloads: HTTPS only, at most five redirects, and only the
//! connection time-limited, since a large download may take as long as it takes.
use std::{
    io::{self, Read, Write},
    sync::Arc,
    time::Duration,
};

use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    header::{ACCEPT, AUTHORIZATION, HeaderValue},
    redirect::Policy,
};
use rustls::{ClientConfig, RootCertStore, pki_types::CertificateDer};

use crate::recipe::source::HttpsUrl;

/// The certificates a connection trusts.
#[derive(Clone, Debug, Default)]
pub enum Roots {
    /// The operating system's.
    #[default]
    Platform,
    /// Only these DER certificates. Tests use it with a local server.
    Only(Vec<Vec<u8>>),
}

/// Where downloads go, and what they trust.
#[derive(Clone, Debug)]
pub struct Transport {
    pub roots: Roots,
    /// GitHub's API, such as `https://api.github.com/`.
    pub github_api: Url,
    /// Where release assets download from, such as `https://github.com/`.
    pub github_download: Url,
    /// Where files of commits download from, such as `https://raw.githubusercontent.com/`.
    pub github_raw: Url,
    /// A token for GitHub's API, which raises its rate limit. Sent only to `github_api`.
    pub github_token: Option<String>,
}

impl Default for Transport {
    fn default() -> Self {
        let url = |text| Url::parse(text).unwrap_or_else(|_| unreachable!());
        Self {
            roots: Roots::Platform,
            github_api: url("https://api.github.com/"),
            github_download: url("https://github.com/"),
            github_raw: url("https://raw.githubusercontent.com/"),
            github_token: None,
        }
    }
}

/// The HTTPS client of one build.
pub(crate) struct Http {
    client: Client,
    transport: Transport,
}

/// Why a request failed, without the URL, which the caller names.
pub(crate) type Failure = String;

impl Http {
    pub(crate) fn new(transport: Transport) -> Result<Self, Failure> {
        // ring, as decided (N7). rustls deprecates it for lacking post-quantum key
        // exchange; its replacement, aws-lc-rs, is outside the license allow list.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .map_err(|error| format!("cannot set up TLS: {error}"))?;
        let tls = match &transport.roots {
            Roots::Platform => {
                let verifier = rustls_platform_verifier::Verifier::new(provider)
                    .map_err(|error| format!("cannot read the system's certificates: {error}"))?;
                builder
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(verifier))
                    .with_no_client_auth()
            }
            Roots::Only(certificates) => {
                let mut roots = RootCertStore::empty();
                for der in certificates {
                    roots
                        .add(CertificateDer::from(der.clone()))
                        .map_err(|error| format!("invalid root certificate: {error}"))?;
                }
                builder.with_root_certificates(roots).with_no_client_auth()
            }
        };
        let client = Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(true)
            .connect_timeout(Duration::from_secs(30))
            .timeout(None)
            .user_agent(concat!("parmentier/", env!("CARGO_PKG_VERSION")))
            .referer(false)
            .redirect(Policy::custom(|attempt| {
                if attempt.previous().len() > 5 {
                    attempt.error("more than five redirects")
                } else if HttpsUrl::allowed(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.error("redirected to a URL that is not plain HTTPS")
                }
            }))
            .build()
            .map_err(|error| format!("cannot set up HTTPS: {error}"))?;
        Ok(Self { client, transport })
    }

    pub(crate) fn transport(&self) -> &Transport {
        &self.transport
    }

    fn response(&self, url: &Url) -> Result<Response, Failure> {
        if !HttpsUrl::allowed(url) {
            return Err("a download must use HTTPS, with no user, password or fragment".into());
        }
        let mut request = self.client.get(url.clone());
        // Only URLs under the API's own URL are the API's: the token goes nowhere else.
        let is_api = url.as_str().starts_with(self.transport.github_api.as_str());
        if is_api {
            request = request.header(ACCEPT, HeaderValue::from_static("application/vnd.github+json"));
            if let Some(token) = &self.transport.github_token {
                let value = HeaderValue::from_str(&format!("Bearer {token}"))
                    .map_err(|_| "GITHUB_TOKEN holds characters a header cannot")?;
                request = request.header(AUTHORIZATION, value);
            }
        }
        let response = request
            .send()
            .map_err(|error| describe(&error.without_url()))?;
        match response.status() {
            StatusCode::OK => Ok(response),
            status @ (StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS)
                if is_api =>
            {
                Err(format!(
                    "HTTP {}: GitHub may be limiting requests; set GITHUB_TOKEN to raise the limit",
                    status.as_u16()
                ))
            }
            status => Err(format!("HTTP {}", status.as_u16())),
        }
    }

    /// Downloads a small file into memory, up to `limit` bytes.
    pub(crate) fn fetch(&self, url: &Url, limit: u64) -> Result<Vec<u8>, Failure> {
        let mut bytes = Vec::new();
        self.response(url)?
            .take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| format!("incomplete download: {error}"))?;
        if bytes.len() as u64 > limit {
            return Err(format!("larger than the {limit}-byte limit"));
        }
        Ok(bytes)
    }

    /// Streams a file of any size into `sink`.
    pub(crate) fn download(&self, url: &Url, sink: &mut dyn Write) -> Result<u64, Failure> {
        io::copy(&mut self.response(url)?, sink).map_err(|error| format!("incomplete download: {error}"))
    }
}

/// The error and its causes, on one line.
fn describe(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}
