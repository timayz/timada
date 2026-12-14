//! The stand-in for Google the tests of this crate and of the crates above
//! it speak to.

use std::sync::{Arc, Mutex};

use timada_google::{Command, Connect, ConnectionState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::config::GoogleConfig;

pub const SHOP: &str = "tenant-shop";

/// One request as the stand-in read it.
#[derive(Debug, Clone)]
pub struct Request {
    /// `POST /token HTTP/1.1`.
    pub line: String,
    pub authorization: String,
    /// The request line and the headers, as sent.
    pub head: String,
    pub body: String,
}

/// A stand-in for Google: `answer` says what each request gets, and what
/// was asked is kept.
pub struct StandIn {
    pub url: String,
    pub requests: Arc<Mutex<Vec<Request>>>,
}

impl StandIn {
    pub async fn start(answer: impl Fn(&Request) -> (u16, String) + Send + Sync + 'static) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        tokio::spawn({
            let requests = requests.clone();
            async move {
                loop {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut read = Vec::new();
                    let mut chunk = [0; 4096];
                    // The head, then as much body as it announces.
                    let (head, body) = loop {
                        let n = socket.read(&mut chunk).await.unwrap();
                        read.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&read).into_owned();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length = head
                                .lines()
                                .find_map(|line| {
                                    line.to_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap())
                                })
                                .unwrap_or(0);
                            if body.len() >= length {
                                break (head.to_owned(), body.to_owned());
                            }
                        }
                        if n == 0 {
                            break (text, String::new());
                        }
                    };
                    let request = Request {
                        line: head.lines().next().unwrap_or_default().to_owned(),
                        authorization: head
                            .lines()
                            .find_map(|line| {
                                line.to_lowercase()
                                    .starts_with("authorization:")
                                    .then(|| line[14..].trim().to_owned())
                            })
                            .unwrap_or_default(),
                        head: head.clone(),
                        body,
                    };
                    let (status, body) = answer(&request);
                    requests.lock().unwrap().push(request);
                    let response = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
            }
        });
        Self { url, requests }
    }

    /// The request lines so far.
    pub fn lines(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| request.line.clone())
            .collect()
    }

    /// How many requests went to the token address.
    pub fn renewals(&self) -> usize {
        self.lines()
            .iter()
            .filter(|line| line.starts_with("POST /token"))
            .count()
    }

    /// Google pointed at the stand-in.
    pub fn google(&self) -> Google {
        Google::new(
            Some(Sealer::new(
                "google",
                "a-test-secret-of-at-least-32-characters",
            )),
            &GoogleConfig {
                client_id: Some("client-id".into()),
                client_secret: Some("client-s3cret".into()),
                authorize_url: Some(format!("{}/o/oauth2/v2/auth", self.url)),
                token_url: Some(format!("{}/token", self.url)),
                userinfo_url: Some(format!("{}/v1/userinfo", self.url)),
                search_console_url: Some(format!("{}/webmasters/v3", self.url)),
                ads_url: Some(format!("{}/ads/v26", self.url)),
                merchant_url: Some(format!("{}/merchant", self.url)),
                ..GoogleConfig::default()
            },
        )
    }
}

/// What the token address answers a good request with.
pub fn token_answer(access: &str) -> (u16, String) {
    (
        200,
        format!(
            r#"{{"access_token":"{access}","expires_in":3599,"token_type":"Bearer","scope":"openid https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/webmasters.readonly"}}"#
        ),
    )
}

/// A shop connected in `store` under a grant sealed by `google`.
pub async fn connected(
    store: &evento::Turso,
    google: &Google,
    tenant_id: &str,
    refresh_token: &str,
) -> ConnectionState {
    let command = Command(store.clone());
    command
        .connect(
            "user-alice",
            tenant_id,
            Connect {
                refresh_token_sealed: google.seal(tenant_id, refresh_token).unwrap(),
                account: "alice@example.com".into(),
                accesses: timada_google::ACCESSES.map(str::to_owned).to_vec(),
            },
        )
        .await
        .unwrap();
    command.load_connection(tenant_id).await.unwrap().unwrap()
}
