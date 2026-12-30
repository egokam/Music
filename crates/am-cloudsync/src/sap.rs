//! SAP/Mescal session that signs the UCGovernor requests.
//!
//! In the desktop client signing starts only after the Mescal setup; without it the flow
//! goes on with unsigned requests. Here the setup goes through
//! `am-auth::sap::open_platform` with `Platform::Windows`.
//!
//! The names of the signature headers (`X-Apple-MD-Data`, `X-Apple-MD-Action`) come from
//! observing Mescal; the `signature-generation-capable` flag in the
//! `requestLibraryUpdate` body turns them on at the server.

use crate::bag::LibraryBag;
use crate::error::CloudSyncError;
use am_auth::sap;

/// Static certificate of the SAP setup (fallback if the bag doesn't declare it).
pub const DEFAULT_SETUP_CERT_URL: &str = "https://s.mzstatic.com/content/sign-sap-setup-cert.plist";

/// Legacy endpoint that signs the setup (fallback of the bag).
pub const DEFAULT_SETUP_URL: &str = "https://fpinit.itunes.apple.com/v1/signSapSetup/legacy";

/// SAP version used by the desktop client.
pub const SAP_VERSION: u32 = 200;

/// Open SAP session, ready to sign the bodies of requests.
pub struct SapContext {
    session: sap::Session,
}

impl SapContext {
    /// Opens the session with the cert and setup URLs of the bag, or the known ones.
    pub async fn open(
        http: &reqwest::Client,
        bag: &LibraryBag,
        headers: &[(String, String)],
    ) -> Result<Self, CloudSyncError> {
        let certificate_url = bag
            .url("sign-sap-setup-cert")
            .unwrap_or(DEFAULT_SETUP_CERT_URL);
        let setup_url = bag.url("sign-sap-setup").unwrap_or(DEFAULT_SETUP_URL);
        let session = sap::open_platform(
            http,
            certificate_url,
            setup_url,
            sap::Platform::Windows,
            headers,
        )
        .await?;
        Ok(Self { session })
    }

    /// Direct constructor for sessions already open (reused from am-auth, for example).
    pub fn from_session(session: sap::Session) -> Self {
        Self { session }
    }

    /// Signs the body of a request and returns the headers to attach.
    ///
    /// The Windows client signs Store requests with the
    /// `X-Apple-AMD-Action`/`X-Apple-AMD-Data` pair (SAP on the exact payload sent) on
    /// the `amd-domains`, and `X-Apple-MD-Action`/`X-Apple-MD-Data` elsewhere. The
    /// action (`SP`, `message`, ...) is the one the client uses.
    pub fn signature_headers(&self, body: &[u8]) -> Result<Vec<(String, String)>, CloudSyncError> {
        self.signature_headers_for(body, "SP", true)
    }

    /// The same with an explicit family (`X-Apple-AMD-*` if `amd`) and action.
    pub fn signature_headers_for(
        &self,
        body: &[u8],
        action: &str,
        amd: bool,
    ) -> Result<Vec<(String, String)>, CloudSyncError> {
        use base64::Engine as _;
        let signature = self.session.sign(body).map_err(CloudSyncError::from)?;
        let prefix = if amd { "X-Apple-AMD" } else { "X-Apple-MD" };
        Ok(vec![
            (format!("{prefix}-Action"), action.to_string()),
            (
                format!("{prefix}-Data"),
                base64::engine::general_purpose::STANDARD.encode(signature),
            ),
        ])
    }

    /// DAAP/SGCourier signature, for `X-Apple-ActionSignature`.
    ///
    /// The Windows client adds a 9-byte tail to the SAP envelope; without it the server
    /// doesn't recognise the signature of DAAP requests.
    pub fn action_signature(&self, body: &[u8]) -> Result<String, CloudSyncError> {
        use base64::Engine as _;

        const ACTION_TAIL: [u8; 9] = [0x01, 0x04, 0x04, 0x02, 0x01, 0x00, 0x0d, 0xab, 0x5e];
        let mut envelope = self.session.sign(body).map_err(CloudSyncError::from)?;
        envelope.extend_from_slice(&ACTION_TAIL);
        Ok(base64::engine::general_purpose::STANDARD.encode(envelope))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_re_findings() {
        assert!(DEFAULT_SETUP_URL.ends_with("/signSapSetup/legacy"));
        assert_eq!(SAP_VERSION, 200);
        assert!(DEFAULT_SETUP_CERT_URL.ends_with("sign-sap-setup-cert.plist"));
    }
}
