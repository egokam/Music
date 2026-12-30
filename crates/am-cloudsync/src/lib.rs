//! Syncs the library with Apple Music's servers: uploads of the user's own songs and
//! updates of the cloud library.
//!
//! Implements the **Genius Fiber / UCGovernor** flow seen in the official Windows client
//! (AMPLibraryAgent):
//!
//! 1. versioned bag (`bag.xml?ix=6`) → URLs of the services;
//! 2. SAP/Mescal session (signing is optional, with a native fallback);
//! 3. `requestCloudLibraryUpdate` → the scheduler opens a cloud session;
//! 4. download and upload loop of the library payload, with retries.
//!
//! Credentials and cryptography (ADI anisette, SAP) come from `am-auth`.

pub mod account;
pub mod anisette;
pub mod bag;
pub mod daap;
pub mod error;
pub mod genius;
pub mod sap;
pub mod session;
pub mod sgcourier;
pub mod track_assets;
pub mod track_tags;
pub mod upload;
pub use session::refresh_saved_session;

pub use error::CloudSyncError;

/// HTTP client for Apple's services: a cookie jar (the SAP session needs it) and Apple's
/// root among the trusted ones, as in `am-auth`.
pub fn http_client() -> Result<reqwest::Client, CloudSyncError> {
    let (client, _) = http_client_with_jar()?;
    Ok(client)
}

/// HTTP client with access to its cookie jar, for flows that must load the saved session
/// and then keep the cookies of the answers.
pub fn http_client_with_jar(
) -> Result<(reqwest::Client, std::sync::Arc<reqwest::cookie::Jar>), CloudSyncError> {
    let jar = std::sync::Arc::new(reqwest::cookie::Jar::default());
    let client = am_auth::http::builder()
        .cookie_provider(jar.clone())
        .build()
        .map_err(|e| CloudSyncError::Transport(format!("client HTTP: {e}")))?;
    Ok((client, jar))
}

#[cfg(test)]
mod tests {
    use super::http_client_with_jar;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn cookie_jar_keeps_saved_and_response_cookies() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let address = listener.local_addr().expect("server address");
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for set_cookie in [true, false] {
                let (mut socket, _) = listener.accept().await.expect("connection");
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let read = socket.read(&mut buffer).await.expect("request");
                    assert!(read > 0, "request ended before headers");
                    request.extend_from_slice(&buffer[..read]);
                }
                requests.push(String::from_utf8_lossy(&request).to_string());
                let set_cookie = if set_cookie {
                    "Set-Cookie: dcloc=response; Path=/\r\n"
                } else {
                    ""
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\n{set_cookie}Content-Length: 0\r\nConnection: close\r\n\r\n"
                );
                socket
                    .write_all(response.as_bytes())
                    .await
                    .expect("response");
            }
            requests
        });

        let (client, jar) = http_client_with_jar().expect("HTTP client");
        let url = reqwest::Url::parse(&format!("http://{address}/")).expect("test URL");
        jar.add_cookie_str("saved=present; Path=/", &url);

        client.get(url.clone()).send().await.expect("first request");
        client.get(url).send().await.expect("second request");

        let requests = server.await.expect("server task");
        assert!(requests[0]
            .to_ascii_lowercase()
            .contains("cookie: saved=present"));
        let second = requests[1].to_ascii_lowercase();
        assert!(
            second.contains("saved=present"),
            "saved cookie missing: {second}"
        );
        assert!(
            second.contains("dcloc=response"),
            "response cookie missing: {second}"
        );
    }
}
