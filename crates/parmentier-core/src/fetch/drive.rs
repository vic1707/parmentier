// SPDX-License-Identifier: 0BSD
//! Files shared on Google Drive. Drive answers a download with the file, or
//! with a page: a virus-scan warning, which `confirm=t` skips, or a notice
//! that the file was downloaded too often lately. Only the file comes as an
//! attachment.
use std::io::{self, Read, Write};

use reqwest::{StatusCode, header::CONTENT_DISPOSITION};

use super::{
    http::{Failure, Http},
    progress::{Counted, Progress},
};
use crate::recipe::source::{DriveId, HttpsUrl};

/// How much of a page is read to name it.
const PAGE_LIMIT: u64 = 64 * 1024;

/// Where the file downloads from.
pub(crate) fn url(http: &Http, id: &DriveId) -> Result<HttpsUrl, Failure> {
    http.transport()
        .google_drive
        .join(&format!("download?id={id}&export=download&confirm=t"))
}

/// Streams the file into `sink`, or says what Drive answered instead.
pub(crate) fn download(
    http: &Http,
    url: &HttpsUrl,
    sink: &mut dyn Write,
    progress: &Progress<'_>,
) -> Result<u64, Failure> {
    let mut response = http.send(url)?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::NOT_FOUND => {
            return Err(
                "HTTP 404: no file has this id, or it is not shared with anyone who has the link"
                    .into(),
            );
        }
        status => return Err(format!("HTTP {}", status.as_u16())),
    }
    let attachment = response
        .headers()
        .get(CONTENT_DISPOSITION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .trim_start()
                .get(..10)
                .is_some_and(|start| start.eq_ignore_ascii_case("attachment"))
        });
    if attachment {
        progress.announced(response.content_length());
        let mut counted = Counted {
            inner: sink,
            progress,
        };
        return io::copy(&mut response, &mut counted)
            .map_err(|error| format!("incomplete download: {error}"));
    }
    let mut page = Vec::new();
    // The page only names the failure: a failure to read it leaves it unnamed.
    let _ = response.take(PAGE_LIMIT).read_to_end(&mut page);
    Err(page_failure(&page))
}

/// What a page Drive answered with says.
fn page_failure(page: &[u8]) -> Failure {
    let text = String::from_utf8_lossy(page);
    let title = text
        .split_once("<title>")
        .and_then(|(_, rest)| rest.split_once("</title>"))
        .map(|(title, _)| title.trim().trim_start_matches("Google Drive - ").trim());
    match title {
        Some(title) if title.contains("Quota exceeded") => {
            "Google Drive refuses the download for now: the file was downloaded too often lately. \
             Try again in a day, or download it by hand and use `path`"
                .into()
        }
        Some(title) if !title.is_empty() => {
            format!("Google Drive answered with a page, {title:?}, instead of the file")
        }
        _ => "Google Drive answered with a page instead of the file".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_named_by_their_title() {
        let quota = page_failure(b"<html><head><title>Google Drive - Quota exceeded</title>");
        assert!(quota.contains("downloaded too often"), "{quota}");
        let other = page_failure(b"<title>Google Drive - Virus scan warning</title>");
        assert!(other.contains("\"Virus scan warning\""), "{other}");
        let bare = page_failure(b"<p>nothing</p>");
        assert_eq!(
            bare,
            "Google Drive answered with a page instead of the file"
        );
    }
}
