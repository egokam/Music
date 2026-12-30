//! Turns on the cloud library of the account ("AddComputer").
//!
//! Flow of `CloudLibraryManager::SendCloudAddComputerRequest`:
//!
//! 1. URL from the bag, key `cloud-add-computer`
//!    (`https://buy.itunes.apple.com/commerce/music/cloudLibrary/enable`),
//!    with the query parameter `guid=<machineGUID>`;
//! 2. a plist body with 4 keys (`CreateStoreRequestDictionary`):
//!    `protocol-version`=1, `min-compatible-version`=1, `itunes-version`,
//!    `itunes-platform`;
//! 3. answer: a dictionary with `status` (int, 0 = ok) and the `cloud-info`
//!    one, with the `cuid` (and the `troveid` if already subscribed) that the
//!    server assigns and the next update request needs.

use crate::error::CloudSyncError;
use crate::genius;
use plist::Value;

/// The `cloud-info` dictionary of the answer to enable.
#[derive(Debug, Clone)]
pub struct CloudAccountInfo {
    /// CUID assigned by the server (key `cuid`).
    pub cuid: String,
    /// Trove ID of the match subscription, if there is one (key `troveid`).
    pub troveid: Option<String>,
}

impl CloudAccountInfo {
    /// Reads the data from the `cloud-info` dictionary of the answer.
    pub fn from_response(response: &Value) -> Option<Self> {
        let cloud_info = response
            .as_dictionary()?
            .get("cloud-info")?
            .as_dictionary()?;
        let cuid = cloud_info.get("cuid")?.as_string()?.to_string();
        let troveid = cloud_info
            .get("troveid")
            .and_then(Value::as_string)
            .map(str::to_string);
        Some(Self { cuid, troveid })
    }
}

/// Body common to the Store requests (`CreateStoreRequestDictionary`).
pub fn store_request_body() -> Value {
    let mut dict = plist::Dictionary::new();
    dict.insert(
        "protocol-version".into(),
        Value::Integer(plist::Integer::from(1)),
    );
    dict.insert(
        "min-compatible-version".into(),
        Value::Integer(plist::Integer::from(1)),
    );
    dict.insert(
        "itunes-version".into(),
        Value::String(genius::PROTOCOL_VERSION.into()),
    );
    dict.insert(
        "itunes-platform".into(),
        Value::String(genius::CLIENT_PLATFORM.into()),
    );
    Value::Dictionary(dict)
}

/// Turns on the cloud library and returns the whole answer.
pub async fn enable_cloud_library(
    http: &reqwest::Client,
    bag_url: &str,
    machine_guid: &str,
    headers: &[(String, String)],
) -> Result<Value, CloudSyncError> {
    let url = format!("{bag_url}?guid={machine_guid}");
    let body = store_request_body();
    genius::post_plist(http, &url, headers, &body).await
}

/// Runs the `Goto` action of a confirmation dialog of the server.
///
/// MZFinance dialogs (`kind` = `authorization`) have in `okButtonAction` a URL with a
/// single-use `xToken`: the client opens it when the user confirms. Like every MZFinance
/// request it is a POST with the request dictionary; the final answer is the AddComputer
/// plist.
pub async fn perform_dialog_goto(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
) -> Result<Value, CloudSyncError> {
    let body = store_request_body();
    genius::post_plist(http, url, headers, &body).await
}

/// The `okButtonAction` URL of an `authorization` dialog, if there is one.
pub fn dialog_goto_url(response: &Value) -> Option<String> {
    let dialog = response.as_dictionary()?.get("dialog")?.as_dictionary()?;
    if dialog.get("kind")?.as_string()? != "authorization" {
        return None;
    }
    let action = dialog.get("okButtonAction")?.as_dictionary()?;
    if action.get("kind")?.as_string()? != "Goto" {
        return None;
    }
    Some(action.get("url")?.as_string()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_body_has_four_keys() {
        let body = store_request_body();
        let dict = body.as_dictionary().unwrap();
        assert_eq!(dict.len(), 4);
        assert_eq!(
            dict.get("protocol-version").unwrap().as_signed_integer(),
            Some(1)
        );
        assert_eq!(
            dict.get("itunes-version").unwrap().as_string(),
            Some(genius::PROTOCOL_VERSION)
        );
    }

    #[test]
    fn extracts_account_info_from_response() {
        let value = Value::from_reader(std::io::Cursor::new(
            br#"<plist version="1.0"><dict>
                <key>status</key><integer>0</integer>
                <key>cloud-info</key>
                <dict>
                    <key>cuid</key><string>CUID123</string>
                    <key>troveid</key><string>TROVE456</string>
                    <key>code</key><integer>0</integer>
                </dict>
            </dict></plist>"#,
        ))
        .unwrap();
        let info = CloudAccountInfo::from_response(&value).unwrap();
        assert_eq!(info.cuid, "CUID123");
        assert_eq!(info.troveid.as_deref(), Some("TROVE456"));
    }

    #[test]
    fn missing_cloud_info_is_none() {
        let value = Value::Boolean(false);
        assert!(CloudAccountInfo::from_response(&value).is_none());
    }
}
