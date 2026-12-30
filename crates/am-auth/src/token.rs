//! Exchanges the account session (PET) for an Apple Music `media-user-token`.

use crate::AuthError;

use reqwest::cookie::CookieStore as _;

use crate::store::StoreSession;

const FAST: &str = "https://auth.itunes.apple.com/auth/v1/native";
const FAST_NATIVE: &str = "https://auth.itunes.apple.com/auth/v1/native/fast";
pub(crate) const WINDOWS_AGENT: &str = "AMPLibraryAgent/1.7 (Windows 10.0.26300 x64; x64) \
Chromium/158.0.4370.45 build/156 (dt:2)";
const ANDROID_AGENT: &str = "Music/6.0 Android/14 model/Pixel 8 Pro build/UQ1A.240205.004 (dt:66)";

fn store_agent(store: &crate::adi::State) -> String {
    store
        .user_agent
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| ANDROID_AGENT.to_string())
}

fn brief(value: Option<String>) -> String {
    let value = value.unwrap_or_default();
    let value = value.trim();
    if value.is_empty() {
        "-".to_string()
    } else {
        value.chars().take(80).collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StoreAuthMode {
    /// Account password, the classic Android store login.
    Password,
    /// GrandSlam PET, still on the Android store channel.
    AndroidPet,
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// What the store handed back.
pub struct StoreToken {
    pub token: String,
    pub storefront: Option<String>,
}

/// The store login payload used by the Store channel itself.
///
/// It differs from the app login: `attempt`/`why` select the store session, and the
/// password goes in clear because the request is signed with SAP.
fn body(email: &str, password: &str, guid: &str) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n<dict>\n",
    );
    fn entry(out: &mut String, key: &str, value: &str, tag: &str) {
        out.push_str(&format!("\t<key>{key}</key>\n\t<{tag}>{value}</{tag}>\n"));
    }
    entry(&mut out, "attempt", "1", "string");
    entry(&mut out, "appleId", &escape(email), "string");
    entry(&mut out, "createSession", "true", "string");
    entry(&mut out, "guid", &escape(guid), "string");
    entry(&mut out, "password", &escape(password), "string");
    entry(&mut out, "rmp", "0", "string");
    entry(&mut out, "why", "signIn", "string");
    out.push_str("</dict>\n</plist>\n");
    out
}

/// Android store login carrying a GrandSlam PET instead of the account password.
///
/// The PET is already two-factor verified. Apple still returns the store
/// `passwordToken` that `createMusicToken` and FairPlay need.
fn pet_body(email: &str, pet: &str, guid: &str) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n<dict>\n",
    );
    out.push_str("\t<key>attempt</key>\n\t<string>1</string>\n");
    out.push_str(&format!(
        "\t<key>appleId</key>\n\t<string>{}</string>\n",
        escape(email)
    ));
    out.push_str("\t<key>createSession</key>\n\t<string>true</string>\n");
    out.push_str("\t<key>credentialSource</key>\n\t<integer>5</integer>\n");
    out.push_str(&format!(
        "\t<key>guid</key>\n\t<string>{}</string>\n",
        escape(guid)
    ));
    out.push_str("\t<key>isSilentAuthentication</key>\n\t<false/>\n");
    out.push_str(&format!(
        "\t<key>password</key>\n\t<string>{}</string>\n",
        escape(pet)
    ));
    out.push_str("\t<key>rmp</key>\n\t<string>0</string>\n");
    out.push_str("\t<key>why</key>\n\t<string>signIn</string>\n");
    out.push_str("</dict>\n</plist>\n");
    out
}

/// Store fast-login payload: the PET token replaces the account password.
fn fast_body(email: &str, pet: &str, guid: &str) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n<dict>\n",
    );
    out.push_str(&format!(
        "\t<key>appleId</key>\n\t<string>{}</string>\n",
        escape(email)
    ));
    out.push_str("\t<key>createSession</key>\n\t<true/>\n");
    out.push_str("\t<key>credentialSource</key>\n\t<integer>5</integer>\n");
    out.push_str("\t<key>deviceOffersCheck</key>\n\t<string>true</string>\n");
    out.push_str(&format!(
        "\t<key>guid</key>\n\t<string>{}</string>\n",
        escape(guid)
    ));
    out.push_str("\t<key>isSilentAuthentication</key>\n\t<false/>\n");
    out.push_str(&format!(
        "\t<key>password</key>\n\t<string>{}</string>\n",
        escape(pet)
    ));
    out.push_str(
        "\t<key>passwordSettings</key>\n\t<dict>\n\
\t\t<key>free</key>\n\t\t<string>always</string>\n\
\t\t<key>paid</key>\n\t\t<string>always</string>\n\
\t</dict>\n",
    );
    out.push_str("\t<key>rmp</key>\n\t<string>0</string>\n");
    out.push_str("</dict>\n</plist>\n");
    out
}

/// Reads a `<key>name</key>` string out of a plist answer.
fn field(text: &str, key: &str) -> Option<String> {
    let marker = format!("<key>{key}</key>");
    let rest = text.split(&marker).nth(1)?;
    let start = rest.find("<string>")? + 8;
    let end = rest[start..].find("</string>")? + start;
    let value = rest[start..end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// Reads a value from the store bag, which arrives as JSON.
fn bag_value(text: &str, key: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let bag = value.get("urlBag").unwrap_or(&value);
    let found = bag.get(key)?;
    match found {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// The `X-Apple-Store-Front` string, built from the store URL bag.
async fn storefront_of(http: &reqwest::Client, store: &crate::adi::State) -> Option<String> {
    let response = http
        .get("https://init.itunes.apple.com/bag.xml?ix=6&format=json&locale=it-IT")
        .header("User-Agent", store_agent(store))
        .send()
        .await
        .ok()?;
    let text = response.text().await.ok()?;
    let id = bag_value(&text, "storeFrontId")?;
    let suffix = bag_value(&text, "storefront-header-suffix").unwrap_or_default();
    Some(format!("{id}{suffix}"))
}

/// Reads a value out of either a JSON or a plist answer.
fn any_field(text: &str, key: &str) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        fn walk(value: &serde_json::Value, key: &str) -> Option<String> {
            match value {
                serde_json::Value::Object(map) => {
                    if let Some(found) = map.get(key) {
                        if let Some(text) = found.as_str() {
                            return Some(text.to_string());
                        }
                        if let Some(number) = found.as_i64() {
                            return Some(number.to_string());
                        }
                    }
                    map.values().find_map(|child| walk(child, key))
                }
                serde_json::Value::Array(items) => items.iter().find_map(|child| walk(child, key)),
                _ => None,
            }
        }
        if let Some(found) = walk(&value, key) {
            return Some(found);
        }
    }
    field(text, key)
}

/// Performs the store login and pulls the media token out of the answer.
#[allow(clippy::too_many_arguments)]
pub async fn exchange(
    http: &reqwest::Client,
    email: &str,
    guid: &str,
    pet: &str,
    dsid: &str,
    assertion: &str,
    state: &crate::adi::State,
    store: &crate::adi::State,
    now: u64,
) -> Result<StoreLogin, AuthError> {
    exchange_inner(
        http,
        None,
        email,
        guid,
        pet,
        dsid,
        assertion,
        state,
        store,
        now,
        StoreAuthMode::Password,
    )
    .await
}

/// Android store login using the two-factor-verified GrandSlam PET.
#[allow(clippy::too_many_arguments)]
pub async fn pet_android_exchange_with_jar(
    http: &reqwest::Client,
    jar: &reqwest::cookie::Jar,
    email: &str,
    guid: &str,
    pet: &str,
    dsid: &str,
    assertion: &str,
    state: &crate::adi::State,
    store: &crate::adi::State,
    now: u64,
) -> Result<StoreLogin, AuthError> {
    exchange_inner(
        http,
        Some(jar),
        email,
        guid,
        pet,
        dsid,
        assertion,
        state,
        store,
        now,
        StoreAuthMode::AndroidPet,
    )
    .await
}

/// Media token plus the store credentials needed for FairPlay.
pub struct StoreLogin {
    pub token: StoreToken,
    pub store: StoreSession,
}

fn put_header(headers: &mut reqwest::header::HeaderMap, name: &'static str, value: String) {
    if let Ok(value) = reqwest::header::HeaderValue::from_str(&value) {
        headers.insert(name, value);
    }
}

/// Store login with the GrandSlam PET through Apple's fast endpoint.
///
/// This is the flow the Windows client uses after the SRP sign-in. The store
/// answers with `passwordToken`, which is the credential the FairPlay key endpoint
/// (and `createMusicToken`) expects.
#[allow(clippy::too_many_arguments)]
pub async fn fast_exchange_with_jar(
    http: &reqwest::Client,
    jar: &reqwest::cookie::Jar,
    email: &str,
    guid: &str,
    pet: &str,
    dsid: &str,
    assertion: &str,
    device: &crate::adi::State,
    store: &crate::adi::State,
    now: u64,
) -> Result<StoreLogin, AuthError> {
    let mut session =
        windows_store_login(http, jar, email, guid, pet, dsid, device, store, now).await?;
    let media = media_token(
        http,
        Some(jar),
        guid,
        &session.password_token,
        &session.dsid,
        assertion,
        Some(&session.storefront),
        device,
        store,
        now,
        true,
    )
    .await?;
    // Update the cookies after the play channel: createMusicToken sets its own.
    if let Ok(url) = reqwest::Url::parse("https://play.itunes.apple.com/") {
        session.cookie = jar
            .cookies(&url)
            .and_then(|value| value.to_str().ok().map(|text| text.to_string()));
    }
    Ok(StoreLogin {
        token: StoreToken {
            token: media,
            storefront: Some(session.storefront.clone()),
        },
        store: session,
    })
}

/// Only the Windows Store login (fast endpoint with the PET): no media token.
///
/// Makes a fresh `StoreSession` (`passwordToken` of the Windows channel, Store cookies,
/// PET and Apple ID kept for the next renewals). It is the piece that renews the Store
/// session without signing in again.
#[allow(clippy::too_many_arguments)]
pub async fn windows_store_login(
    http: &reqwest::Client,
    jar: &reqwest::cookie::Jar,
    email: &str,
    guid: &str,
    pet: &str,
    dsid: &str,
    device: &crate::adi::State,
    store: &crate::adi::State,
    now: u64,
) -> Result<crate::store::StoreSession, AuthError> {
    let payload = fast_body(email, pet, guid);
    let mut headers = reqwest::header::HeaderMap::new();
    put_header(
        &mut headers,
        "Content-Type",
        "application/x-apple-plist".into(),
    );
    put_header(&mut headers, "Accept", "*/*".into());
    put_header(&mut headers, "Accept-Language", "en-US".into());
    put_header(&mut headers, "User-Agent", WINDOWS_AGENT.into());
    put_header(
        &mut headers,
        "X-Apple-AMD",
        crate::adi::otp_header(store, now)?,
    );
    put_header(
        &mut headers,
        "X-Apple-AMD-M",
        crate::adi::machine_header(store),
    );
    put_header(
        &mut headers,
        "X-Apple-I-MD",
        crate::adi::otp_header(device, now)?,
    );
    put_header(
        &mut headers,
        "X-Apple-I-MD-M",
        crate::adi::machine_header(device),
    );
    let routing = device
        .routing_info
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "84215040".to_string());
    put_header(&mut headers, "X-Apple-I-MD-RINFO", routing);
    if let Some(value) = device
        .local_user_hash
        .clone()
        .filter(|value| !value.is_empty())
    {
        put_header(&mut headers, "X-Apple-I-MD-LU", value);
    }
    put_header(&mut headers, "X-Apple-I-Client-Time", utc_stamp(now));
    put_header(&mut headers, "X-Apple-I-TimeZone", "UTC".into());
    put_header(&mut headers, "X-Apple-Locale", "en_US".into());
    put_header(&mut headers, "X-Apple-Tz", "28800".into());
    put_header(
        &mut headers,
        "X-Apple-Client-Application",
        "com.apple.AMPLibraryAgent".into(),
    );
    put_header(&mut headers, "X-DSID", dsid.to_string());
    if let Ok(url) = reqwest::Url::parse(FAST_NATIVE) {
        if let Some(cookie) = jar.cookies(&url) {
            headers.insert(reqwest::header::COOKIE, cookie);
        }
    }
    let sap = crate::sap::open_platform(
        http,
        "https://s.mzstatic.com/sap/setupCert.plist",
        "https://fpinit.itunes.apple.com/v1/signSapSetup/legacy",
        crate::sap::Platform::Windows,
        &[
            ("User-Agent".to_string(), WINDOWS_AGENT.to_string()),
            ("Accept-Language".to_string(), "en-US".to_string()),
        ],
    )
    .await?;
    let signature = sap.sign(payload.as_bytes())?;
    {
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&signature);
        put_header(&mut headers, "X-Apple-ActionSignature", encoded);
    }
    let response = http
        .post(FAST_NATIVE)
        .headers(headers)
        .body(payload)
        .send()
        .await?;
    let status = response.status().as_u16();
    let response_headers = response.headers().clone();
    let text = response.text().await?;
    if status != 200 {
        return Err(AuthError::Unexpected(
            status,
            format!("store fast: {}", text.chars().take(200).collect::<String>()),
        ));
    }
    let password_token = any_field(&text, "passwordToken").ok_or_else(|| {
        let reason = any_field(&text, "customerMessage")
            .or_else(|| field(&text, "message"))
            .unwrap_or_else(|| text.chars().take(200).collect::<String>());
        AuthError::Unexpected(
            200,
            format!("fast Store sign-in without passwordToken: {reason}"),
        )
    })?;
    let account_dsid = any_field(&text, "dsPersonId").unwrap_or_else(|| dsid.to_string());
    let storefront = response_headers
        .get("x-set-apple-store-front")
        .or_else(|| response_headers.get("x-apple-store-front"))
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_string())
        .or_else(|| any_field(&text, "storefront"))
        .unwrap_or_else(|| "143441".to_string());
    // The MZFinance session travels in its cookies (`mz_at_ssl-<dsid>`, `itspod`,
    // `X-Dsid`, …): without them buy.itunes answers "Sign-in required". The fast
    // endpoint puts them in the jar for the *.itunes.apple.com domains; the
    // `X-Apple-Set-User-Cookie` header can bring more.
    let jar_cookie = |url: &str| -> Option<String> {
        reqwest::Url::parse(url)
            .ok()
            .and_then(|url| jar.cookies(&url))
            .and_then(|value| value.to_str().ok().map(|text| text.to_string()))
    };
    let mut cookie = String::new();
    for host in [
        "https://buy.itunes.apple.com/",
        "https://auth.itunes.apple.com/",
        "https://play.itunes.apple.com/",
    ] {
        if let Some(part) = jar_cookie(host) {
            if !part.is_empty() {
                if !cookie.is_empty() {
                    cookie.push_str("; ");
                }
                cookie.push_str(&part);
            }
        }
    }
    if let Some(set_user) = response_headers
        .get("x-apple-set-user-cookie")
        .and_then(|value| value.to_str().ok())
    {
        if !set_user.is_empty() {
            if !cookie.is_empty() {
                cookie.push_str("; ");
            }
            cookie.push_str(set_user);
        }
    }
    Ok(
        StoreSession::new(guid, account_dsid, password_token, storefront)
            .with_cookie(cookie)
            .with_windows(true)
            .with_pet(pet)
            .with_apple_id(email),
    )
}

#[allow(clippy::too_many_arguments)]
async fn exchange_inner(
    http: &reqwest::Client,
    jar: Option<&reqwest::cookie::Jar>,
    email: &str,
    guid: &str,
    credential: &str,
    dsid: &str,
    assertion: &str,
    state: &crate::adi::State,
    store: &crate::adi::State,
    now: u64,
    mode: StoreAuthMode,
) -> Result<StoreLogin, AuthError> {
    // The store channel speaks only through the store device: same guid, same AMD.
    // The bag must be requested with the store client's Android user agent; Apple
    // serves a different bag to Windows agents.
    let payload = match mode {
        StoreAuthMode::Password => body(email, credential, guid),
        StoreAuthMode::AndroidPet => pet_body(email, credential, guid),
    };
    let mut storefront = storefront_of(http, store).await;
    // Apple only accepts the store login when it carries a SAP signature.
    let signature = if std::env::var_os("AM_NO_SAP").is_none() {
        let sap_headers = vec![
            ("User-Agent".to_string(), store_agent(store)),
            ("Accept-Language".to_string(), "en-US".to_string()),
        ];
        const CERT: &str = "https://s.mzstatic.com/sap/setupCert.plist";
        const SETUP: &str = "https://fpinit.itunes.apple.com/v1/signSapSetup";
        let session = crate::sap::open_platform(
            http,
            CERT,
            SETUP,
            crate::sap::Platform::Android,
            &sap_headers,
        )
        .await?;
        Some(session.sign(payload.as_bytes())?)
    } else {
        None
    };

    let mut switched_storefront = false;
    let (text, response_storefront, token) = loop {
        let mut request = reqwest::header::HeaderMap::new();
        {
            use reqwest::header::{HeaderValue, ACCEPT, CONTENT_TYPE, USER_AGENT};
            request.insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/x-apple-plist"),
            );
            request.insert(ACCEPT, HeaderValue::from_static("*/*"));
            request.insert("Accept-Language", HeaderValue::from_static("en-US"));
            let agent = store_agent(store);
            if let Ok(value) = HeaderValue::from_str(&agent) {
                request.insert(USER_AGENT, value);
            }
            let put = |map: &mut reqwest::header::HeaderMap, name: &'static str, value: String| {
                if let Ok(value) = HeaderValue::from_str(&value) {
                    map.insert(name, value);
                }
            };
            if let Some(value) = storefront.clone() {
                put(&mut request, "X-Apple-Store-Front", value);
            }
            put(
                &mut request,
                "X-Apple-AMD",
                crate::adi::otp_header(store, now)?,
            );
            put(
                &mut request,
                "X-Apple-AMD-M",
                crate::adi::machine_header(store),
            );
            if mode == StoreAuthMode::AndroidPet {
                put(&mut request, "X-DSID", dsid.to_string());
            }
        }
        if let Some(signature) = &signature {
            use base64::Engine as _;
            let encoded = base64::engine::general_purpose::STANDARD.encode(signature);
            if let Ok(value) = reqwest::header::HeaderValue::from_str(&encoded) {
                request.insert("X-Apple-ActionSignature", value);
            }
        }
        let response = http
            .post(FAST)
            .headers(request)
            .body(payload.clone())
            .send()
            .await?;
        let status = response.status().as_u16();
        let next_storefront = response
            .headers()
            .get("x-set-apple-store-front")
            .or_else(|| response.headers().get("x-apple-store-front"))
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let text = response.text().await?;
        if status != 200 {
            return Err(AuthError::Unexpected(
                status,
                format!("store: {}", text.chars().take(160).collect::<String>()),
            ));
        }
        if let Some(token) = any_field(&text, "media-user-token")
            .or_else(|| field(&text, "mediaUserToken"))
            .or_else(|| field(&text, "music-user-token"))
            .or_else(|| any_field(&text, "passwordToken"))
        {
            let response_storefront = next_storefront
                .or_else(|| any_field(&text, "storefront"))
                .or_else(|| storefront.clone());
            break (text, response_storefront, token);
        }
        let action = any_field(&text, "kind");
        let failure = any_field(&text, "failureType").unwrap_or_default();
        let error_code = any_field(&text, "errorCode").unwrap_or_default();
        // A first cross-storefront login may answer SetUserAndReset with the
        // account's real storefront and no token. Retry once with that header.
        if !switched_storefront
            && action.as_deref() == Some("SetUserAndReset")
            && failure.trim().is_empty()
            && error_code.trim().is_empty()
        {
            if let Some(next) = next_storefront {
                if storefront.as_deref().map(str::trim) != Some(next.as_str()) {
                    storefront = Some(next);
                    switched_storefront = true;
                    continue;
                }
            }
        }
        let reason = any_field(&text, "customerMessage")
            .or_else(|| any_field(&text, "message"))
            .unwrap_or_else(|| text.chars().take(160).collect::<String>());
        let details = format!(
            "failure={} errorCode={} action={} status={}",
            brief(any_field(&text, "failureType")),
            brief(any_field(&text, "errorCode")),
            brief(action),
            brief(any_field(&text, "status")),
        );
        return Err(AuthError::Unexpected(
            200,
            format!("Store without token: {reason} [{details}]"),
        ));
    };

    let account_dsid = any_field(&text, "dsPersonId");
    let resolved_dsid = account_dsid.as_deref().unwrap_or(dsid).to_string();
    // The token above is the store password token; Apple Music needs the media token.
    let media = media_token(
        http,
        jar,
        guid,
        &token,
        &resolved_dsid,
        assertion,
        response_storefront.as_deref(),
        state,
        store,
        now,
        false,
    )
    .await?;
    let cookie = jar
        .and_then(|jar| {
            reqwest::Url::parse("https://play.itunes.apple.com/")
                .ok()
                .and_then(|url| jar.cookies(&url))
        })
        .and_then(|value| value.to_str().ok().map(|text| text.to_string()));
    let store = StoreSession::new(
        guid,
        resolved_dsid,
        token,
        response_storefront
            .clone()
            .unwrap_or_else(|| "143441".to_string()),
    )
    .with_cookie(cookie.unwrap_or_default());
    Ok(StoreLogin {
        token: StoreToken {
            token: media,
            storefront: response_storefront,
        },
        store,
    })
}

const CREATE_MUSIC_TOKEN: &str =
    "https://play.itunes.apple.com/WebObjects/MZPlay.woa/wa/createMusicToken";

/// Exchanges the store session for the Apple Music `media-user-token`.
#[allow(clippy::too_many_arguments)]
async fn media_token(
    http: &reqwest::Client,
    jar: Option<&reqwest::cookie::Jar>,
    guid: &str,
    password_token: &str,
    dsid: &str,
    assertion: &str,
    storefront: Option<&str>,
    _state: &crate::adi::State,
    store: &crate::adi::State,
    now: u64,
    windows: bool,
) -> Result<String, AuthError> {
    // The password token is bound to the guid used at login.
    let play_guid = guid.to_string();
    let body = format!(
        "{{\"guid\":\"{}\",\"assertion\":\"{}\",\"tcc-acceptance-date\":\"{}\"}}",
        escape(&play_guid),
        escape(assertion),
        now * 1000
    );
    let mut request = reqwest::header::HeaderMap::new();
    {
        use reqwest::header::{HeaderValue, ACCEPT, CONTENT_TYPE};
        request.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=UTF-8"),
        );
        request.insert(ACCEPT, HeaderValue::from_static("application/json"));
        request.insert(
            "X-Apple-Requesting-Bundle-Id",
            HeaderValue::from_static("com.apple.android.music"),
        );
        request.insert(
            "X-Apple-Requesting-Bundle-Version",
            HeaderValue::from_static("Music/6.0 Android/14 model/Pixel 8 build/1447 (dt:66)"),
        );
        let put = |map: &mut reqwest::header::HeaderMap, name: &'static str, value: String| {
            if let Ok(value) = HeaderValue::from_str(&value) {
                map.insert(name, value);
            }
        };
        put(&mut request, "X-Dsid", dsid.to_string());
        put(&mut request, "X-Token", password_token.to_string());
        if let Some(value) = storefront {
            put(&mut request, "X-Apple-Store-Front", value.to_string());
        }
        put(
            &mut request,
            "X-Apple-AMD",
            crate::adi::otp_header(store, now)?,
        );
        put(
            &mut request,
            "X-Apple-AMD-M",
            crate::adi::machine_header(store),
        );
        put(&mut request, "Accept-Language", "en-US".into());
        let agent = if windows {
            WINDOWS_AGENT.to_string()
        } else {
            store
                .user_agent
                .clone()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    "Music/6.0 Android/14 model/Pixel 8 Pro build/UQ1A.240205.004 (dt:66)".into()
                })
        };
        put(&mut request, "User-Agent", agent);
    }
    if let Some(jar) = jar {
        if let Ok(url) = reqwest::Url::parse(CREATE_MUSIC_TOKEN) {
            if let Some(cookie) = jar.cookies(&url) {
                request.insert(reqwest::header::COOKIE, cookie);
            }
        }
    }
    let response = http
        .post(CREATE_MUSIC_TOKEN)
        .headers(request)
        .body(body)
        .send()
        .await?;
    let status = response.status().as_u16();
    let text = response.text().await?;
    if status != 200 {
        return Err(AuthError::Unexpected(
            status,
            format!(
                "createMusicToken: {}",
                text.chars().take(160).collect::<String>()
            ),
        ));
    }
    let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    value
        .get("token")
        .and_then(|token| token.as_str())
        .map(|token| token.to_string())
        .or_else(|| {
            value
                .as_object()?
                .iter()
                .find(|(key, item)| key.ends_with("_token") && item.is_string())
                .and_then(|(_, item)| item.as_str())
                .map(|token| token.to_string())
        })
        .ok_or_else(|| {
            AuthError::Unexpected(
                200,
                format!(
                    "createMusicToken without token: {}",
                    text.chars().take(160).collect::<String>()
                ),
            )
        })
}

pub(crate) fn utc_stamp(seconds: u64) -> String {
    let days = seconds / 86_400;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

#[allow(dead_code)]
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// Gets a media token using an already saved store session, as a fallback when the
/// store channel refuses to mint a fresh password token.
#[allow(clippy::too_many_arguments)]
pub async fn media_from_store_credentials(
    http: &reqwest::Client,
    jar: &reqwest::cookie::Jar,
    session: &crate::store::StoreSession,
    assertion: &str,
    state: &crate::adi::State,
    store: &crate::adi::State,
    now: u64,
) -> Result<StoreToken, AuthError> {
    if let Some(cookie) = session.cookie.as_deref() {
        if let Ok(url) = reqwest::Url::parse("https://play.itunes.apple.com/") {
            for pair in cookie.split(';') {
                let pair = pair.trim();
                if pair.is_empty() || !pair.contains('=') {
                    continue;
                }
                jar.add_cookie_str(&format!("{pair}; Path=/; Domain=.apple.com"), &url);
            }
        }
    }
    let media = media_token(
        http,
        Some(jar),
        &session.guid,
        &session.password_token,
        &session.dsid,
        assertion,
        Some(&session.storefront),
        state,
        store,
        now,
        session.windows,
    )
    .await?;
    Ok(StoreToken {
        token: media,
        storefront: Some(session.storefront.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pet_login_payload_is_android_style() {
        let body = pet_body("user@example.invalid", "PET-TOKEN", "STORE-GUID");
        assert!(body.contains("<key>credentialSource</key>\n\t<integer>5</integer>"));
        assert!(body.contains("<key>isSilentAuthentication</key>\n\t<false/>"));
        assert!(body.contains("<key>password</key>\n\t<string>PET-TOKEN</string>"));
        assert!(body.contains("<key>appleId</key>"));
        assert!(body.contains("<key>why</key>\n\t<string>signIn</string>"));
    }
}
