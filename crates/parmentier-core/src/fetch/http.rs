// SPDX-License-Identifier: 0BSD
//! Downloads: HTTPS, or plain HTTP for a `url` that asks for it, at most five
//! redirects, never from HTTPS to HTTP, and only the connection time-limited,
//! since a large download may take as long as it takes.
use std::{
    io::{self, Read, Write},
    sync::Arc,
    time::Duration,
};

use reqwest::{
    StatusCode,
    blocking::{Client, Response},
    header::{ACCEPT, AUTHORIZATION, HeaderValue},
    redirect::Policy,
};
use rustls::{ClientConfig, RootCertStore, pki_types::CertificateDer};

use nnn::{NNNewType as _, nnn};

use super::progress::{Counted, Progress};
use url::Url;

use crate::recipe::source::{DownloadUrl, HttpsUrl};

/// The certificates a connection trusts.
#[derive(Clone, Debug, Default)]
pub enum Roots {
    /// The operating system's.
    #[default]
    Platform,
    /// Only these DER certificates. Tests use it with a local server.
    Only(Vec<Vec<u8>>),
}

/// An HTTPS URL ending with `/`, which relative paths extend. Without the
/// `/`, joining would replace its last part instead.
#[nnn(
    derive(Clone, Debug, PartialEq, Eq, derive_more::Display),
    nnn_derive(TryFrom, Deref),
    validators(
        predicate(with = |url: &HttpsUrl| url.path().ends_with('/') && url.query().is_none(), error_name = NotABase)
            => "a base URL ends with / and has no query",
    ),
)]
pub struct BaseUrl(HttpsUrl);

impl BaseUrl {
    pub fn parse(text: &str) -> Result<Self, String> {
        let url: HttpsUrl = text.parse().map_err(|error| format!("{text}: {error}"))?;
        Self::try_new(url).map_err(|error| format!("{text}: {error}"))
    }

    /// `path` below this URL. The result is still below it, whatever `path` holds.
    pub(crate) fn join(&self, path: &str) -> Result<HttpsUrl, Failure> {
        let joined = Url::join(self, path)
            .map_err(|error| format!("cannot make a URL of {self} and {path}: {error}"))?;
        let joined = HttpsUrl::try_new(joined).map_err(|error| format!("{path}: {error}"))?;
        if self.holds(&joined) {
            Ok(joined)
        } else {
            Err(format!("{path} leads outside {self}"))
        }
    }

    /// Whether `url` is below this URL.
    fn holds(&self, url: &Url) -> bool {
        url.as_str().starts_with(self.as_str())
    }
}

/// Where downloads go, and what they trust.
#[derive(Clone, Debug)]
pub struct Transport {
    pub roots: Roots,
    /// GitHub's API, such as `https://api.github.com/`.
    pub github_api: BaseUrl,
    /// Where release assets download from, such as `https://github.com/`.
    pub github_download: BaseUrl,
    /// Where files of commits download from, such as `https://raw.githubusercontent.com/`.
    pub github_raw: BaseUrl,
    /// A token for GitHub's API, which raises its rate limit. Sent only to `github_api`.
    pub github_token: Option<String>,
    /// Where Google Drive files download from, such as `https://drive.usercontent.google.com/`.
    pub google_drive: BaseUrl,
}

impl Default for Transport {
    fn default() -> Self {
        // These literals are valid base URLs: a test checks it.
        let url = |text| BaseUrl::parse(text).unwrap_or_else(|_| unreachable!());
        Self {
            roots: Roots::Platform,
            github_api: url("https://api.github.com/"),
            github_download: url("https://github.com/"),
            github_raw: url("https://raw.githubusercontent.com/"),
            google_drive: url("https://drive.usercontent.google.com/"),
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
            .connect_timeout(Duration::from_secs(30))
            .timeout(None)
            .user_agent(concat!("parmentier/", env!("CARGO_PKG_VERSION")))
            .referer(false)
            .redirect(Policy::custom(|attempt| {
                let was_https = attempt.previous().iter().any(|url| url.scheme() == "https");
                if attempt.previous().len() > 5 {
                    attempt.error("more than five redirects")
                } else if HttpsUrl::try_new(attempt.url().clone()).is_ok() {
                    attempt.follow()
                } else if was_https {
                    attempt.error("redirected to a URL that is not plain HTTPS")
                } else if DownloadUrl::try_new(attempt.url().clone()).is_ok() {
                    attempt.follow()
                } else {
                    attempt.error("redirected to a URL that is not plain HTTP or HTTPS")
                }
            }))
            .build()
            .map_err(|error| format!("cannot set up HTTPS: {error}"))?;
        Ok(Self { client, transport })
    }

    pub(crate) fn transport(&self) -> &Transport {
        &self.transport
    }

    /// The response, whatever its status. `url` is a checked `HttpsUrl` or
    /// `DownloadUrl`.
    pub(crate) fn send(&self, url: &Url) -> Result<Response, Failure> {
        let mut request = self.client.get(Url::clone(url));
        // Only URLs under the API's own URL are the API's: the token goes nowhere else.
        let is_api = self.transport.github_api.holds(url);
        if is_api {
            request = request.header(
                ACCEPT,
                HeaderValue::from_static("application/vnd.github+json"),
            );
            if let Some(token) = &self.transport.github_token {
                let value = HeaderValue::from_str(&format!("Bearer {token}"))
                    .map_err(|_| "GITHUB_TOKEN holds characters a header cannot")?;
                request = request.header(AUTHORIZATION, value);
            }
        }
        request
            .send()
            .map_err(|error| describe(&error.without_url()))
    }

    /// The response, when its status is 200.
    fn response(&self, url: &Url) -> Result<Response, Failure> {
        let is_api = self.transport.github_api.holds(url);
        let response = self.send(url)?;
        match response.status() {
            StatusCode::OK => Ok(response),
            status @ (StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS) if is_api => {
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

    /// Streams a file of any size into `sink`, telling `progress` its
    /// size and each byte received.
    pub(crate) fn download(
        &self,
        url: &Url,
        sink: &mut dyn Write,
        progress: &Progress<'_>,
    ) -> Result<u64, Failure> {
        let mut response = self.response(url)?;
        progress.announced(response.content_length());
        let mut counted = Counted {
            inner: sink,
            progress,
        };
        io::copy(&mut response, &mut counted)
            .map_err(|error| format!("incomplete download: {error}"))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_defaults_are_base_urls() {
        let transport = Transport::default();
        assert_eq!(transport.github_api.to_string(), "https://api.github.com/");
        assert_eq!(
            transport.github_raw.to_string(),
            "https://raw.githubusercontent.com/"
        );
        assert_eq!(
            transport.google_drive.to_string(),
            "https://drive.usercontent.google.com/"
        );
    }

    #[test]
    fn a_base_url_keeps_what_it_joins_below_it() {
        assert!(BaseUrl::parse("https://example.org/api").is_err());
        assert!(BaseUrl::parse("http://example.org/").is_err());
        let base = BaseUrl::parse("https://example.org/api/").unwrap();
        assert_eq!(
            base.join("repos/o/r").unwrap().as_str(),
            "https://example.org/api/repos/o/r"
        );
        for outside in ["../x", "/x", "https://other.org/", "//other.org/x"] {
            assert!(base.join(outside).is_err(), "{outside}");
        }
    }
}
