//! HTTP plumbing for the sign-in calls.

use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE, ORIGIN, REFERER, USER_AGENT};

use crate::AuthError;

#[allow(dead_code)]
pub const SIGNIN_INIT: &str = "https://idmsa.apple.com/appleauth/auth/signin/init";
#[allow(dead_code)]
pub const SIGNIN_COMPLETE: &str = "https://idmsa.apple.com/appleauth/auth/signin/complete";
#[allow(dead_code)]
pub const VERIFY_CODE: &str =
    "https://idmsa.apple.com/appleauth/auth/verify/trusteddevice/securitycode";

/// Public client id of the Apple Music web player.
const OAUTH_CLIENT: &str = "d0e2e4b7-9d1f-4f1d-9a3a-1f8d0c4b9e11";
/// Widget key the music.apple.com player sends with auth calls.
const WIDGET_KEY: &str = "d39ba9916b7251055b22c7f910e2ea796ee65e98b2ddecea8f5dde8d9d1a815d";

const USER_AGENT_VALUE: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

/// Device fingerprint Apple expects in `X-Apple-I-FD-Client-Info`.
fn client_info() -> String {
    let fingerprint = format!(
        "{USER_AGENT_VALUE}|{}$$$|{}$$$|{}$$$|{}$$$|{}$$$|{}$$$|{}         |",
        "it-IT", "1920x1080", "Europe/Rome", "1.1", "false", "false", "true"
    );
    serde_json::json!({
        "U": USER_AGENT_VALUE,
        "L": "it-IT",
        "Z": "GMT+01:00",
        "V": "1.1",
        "F": fingerprint,
    })
    .to_string()
}

/// The roots of Apple's own servers, which the public bundles leave out: the first is
/// for `gsa.apple.com`, G3 for `gsd.apple.com`, which registers a new computer. Their
/// fingerprints are the ones Apple publishes, see the test.
const APPLE_ROOTS: [&[u8]; 2] = [
    include_bytes!("apple-root-ca.pem"),
    include_bytes!("apple-root-ca-g3.pem"),
];

/// A client that also trusts Apple's own roots. Certificates are always checked:
/// passwords and sessions go through here.
pub fn builder() -> reqwest::ClientBuilder {
    APPLE_ROOTS
        .iter()
        .fold(reqwest::Client::builder(), |client, root| {
            let root = reqwest::Certificate::from_pem(root).expect("Apple's root certificate");
            client.add_root_certificate(root)
        })
}

#[allow(dead_code)]
/// The auth client together with its cookie jar, so the store exchange can read it.
pub fn client_with_jar(
) -> Result<(reqwest::Client, std::sync::Arc<reqwest::cookie::Jar>), AuthError> {
    let jar = std::sync::Arc::new(reqwest::cookie::Jar::default());
    let client = builder()
        .user_agent(USER_AGENT_VALUE)
        .cookie_provider(jar.clone())
        .build()
        .map_err(|e| AuthError::Transport(e.to_string()))?;
    Ok((client, jar))
}

#[allow(dead_code)]
pub fn client() -> Result<reqwest::Client, AuthError> {
    // Cookies matter: the SAP setup hands out session cookies that the signed retry has
    // to carry back.
    let jar = std::sync::Arc::new(reqwest::cookie::Jar::default());
    builder()
        .user_agent(USER_AGENT_VALUE)
        .cookie_provider(jar)
        .build()
        .map_err(|e| AuthError::Transport(e.to_string()))
}

#[allow(dead_code)]
pub fn headers() -> Result<HeaderMap, AuthError> {
    let mut headers = HeaderMap::new();
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/json, text/javascript, */*; q=0.01"),
    );
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(USER_AGENT, HeaderValue::from_static(USER_AGENT_VALUE));
    headers.insert(ORIGIN, HeaderValue::from_static("https://music.apple.com"));
    headers.insert(
        REFERER,
        HeaderValue::from_static("https://music.apple.com/"),
    );
    headers.insert(
        "X-Requested-With",
        HeaderValue::from_static("XMLHttpRequest"),
    );
    headers.insert(
        "X-Apple-OAuth-Client-Id",
        HeaderValue::from_static(OAUTH_CLIENT),
    );
    headers.insert(
        "X-Apple-OAuth-Client-Type",
        HeaderValue::from_static("firstPartyAuth"),
    );
    headers.insert("X-Apple-Widget-Key", HeaderValue::from_static(WIDGET_KEY));
    headers.insert(
        "X-Apple-OAuth-Redirect-URI",
        HeaderValue::from_static("https://music.apple.com"),
    );
    headers.insert(
        "X-Apple-OAuth-Response-Type",
        HeaderValue::from_static("code"),
    );
    headers.insert(
        "X-Apple-OAuth-Response-Mode",
        HeaderValue::from_static("web_message"),
    );
    headers.insert(
        "X-Apple-I-FD-Client-Info",
        HeaderValue::from_str(&client_info()).map_err(|e| AuthError::Transport(e.to_string()))?,
    );
    headers.insert("X-Apple-Locale", HeaderValue::from_static("it_IT"));
    Ok(headers)
}

#[cfg(test)]
mod trust {
    use super::*;

    #[test]
    fn the_roots_are_the_ones_apple_publishes() {
        use base64::Engine;
        use sha2::Digest;
        let prints = APPLE_ROOTS.map(|root| {
            let text = std::str::from_utf8(root).expect("text");
            let body: String = text.lines().filter(|line| !line.starts_with('-')).collect();
            let der = base64::engine::general_purpose::STANDARD.decode(body);
            let print = sha2::Sha256::digest(der.expect("base64"));
            print
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        });
        assert_eq!(
            prints,
            [
                "b0b1730ecbc7ff4505142c49f1295e6eda6bcaed7e2c68c5be91b5a11001f024",
                "63343abfb89a6a03ebb57e9b3f5fa7be7c4f5c756f3017b3a8c488c3653e9179",
            ]
        );
    }

    /// Every server is reached with its certificate checked, and a false one is
    /// refused. It sends no account data.
    #[tokio::test]
    #[ignore = "requires the network"]
    async fn apple_is_reached_with_certificates_checked() {
        let client = builder().build().expect("client");
        for host in [
            "gsa.apple.com",
            "gsd.apple.com",
            "idmsa.apple.com",
            "auth.itunes.apple.com",
            "buy.itunes.apple.com",
            "fpinit.itunes.apple.com",
            "genius-3.itunes.apple.com",
            "init.itunes.apple.com",
            "librarydaap.itunes.apple.com",
            "play.itunes.apple.com",
            "radio.itunes.apple.com",
            "store-033.blobstore.apple.com",
            "universal-activity-service.itunes.apple.com",
            "amp-api.music.apple.com",
            "s.mzstatic.com",
        ] {
            let answer = client.get(format!("https://{host}/")).send().await;
            println!(
                "{host}: {:?}",
                answer.as_ref().map(|answer| answer.status())
            );
            assert!(answer.is_ok(), "{host}: {answer:?}");
        }
        let false_one = client.get("https://self-signed.badssl.com/").send().await;
        assert!(false_one.is_err());
    }
}
