//! What the UCGovernor requests share: the version the client declares, and plists
//! sent and received over HTTP.

use crate::error::CloudSyncError;
use plist::Value;
use std::io::Cursor;

/// Client version declared in `itunes-version` (a string,
/// `MusicDesktopWin_Final-1.7.3.57`).
pub const PROTOCOL_VERSION: &str = "1.7.3.57";

/// Platform declared in `itunes-platform`.
pub const CLIENT_PLATFORM: &str = "Windows";

/// Serializes a plist value as XML, the format of UCGovernor requests.
pub fn to_xml(value: &Value) -> Result<Vec<u8>, CloudSyncError> {
    let mut body = Vec::new();
    value
        .to_writer_xml(&mut body)
        .map_err(|e| CloudSyncError::Plist(format!("serializing the body: {e}")))?;
    Ok(body)
}

/// POST plist → plist answer, with the common HTTP errors handled.
pub async fn post_plist(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    body: &Value,
) -> Result<Value, CloudSyncError> {
    post_plist_ct(http, url, headers, body, None).await
}

/// Like `post_plist` with an explicit Content-Type: UCGovernor endpoints (genius-3) want
/// `text/xml`, MZFinance ones none.
pub async fn post_plist_ct(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    body: &Value,
    content_type: Option<&str>,
) -> Result<Value, CloudSyncError> {
    let mut serialized = to_xml(body)?;
    let mut request = http.post(url).body(std::mem::take(&mut serialized));
    if let Some(ct) = content_type {
        request = request.header("Content-Type", ct);
    }
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = request
        .send()
        .await
        .map_err(|e| CloudSyncError::transport(&e))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| CloudSyncError::transport(&e))?;
    if !status.is_success() {
        return Err(CloudSyncError::Unexpected {
            status: status.as_u16(),
            body: String::from_utf8_lossy(&bytes).chars().take(400).collect(),
        });
    }
    Value::from_reader(Cursor::new(&bytes[..]))
        .map_err(|e| CloudSyncError::Plist(format!("the answer can't be parsed: {e}")))
}
