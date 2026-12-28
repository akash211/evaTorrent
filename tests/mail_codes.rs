//! Sign-in codes by mail.
//!
//! One test in a file of its own, because the environment variables count for the
//! whole process.

use std::sync::{Arc, Mutex};

use evatorrent::web::app::{build_router, AppState};
use reqwest::StatusCode;
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// A mail server that accepts everything and keeps what it was told, line by line.
async fn mail_server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&received);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (reader, mut writer) = stream.into_split();
            let mut lines = BufReader::new(reader).lines();
            let mut in_mail = false;
            writer.write_all(b"220 test ready\r\n").await.unwrap();
            while let Ok(Some(line)) = lines.next_line().await {
                let command = line.split(' ').next().unwrap_or("").to_uppercase();
                let answer: &[u8] = match (in_mail, command.as_str()) {
                    (true, _) if line == "." => {
                        in_mail = false;
                        b"250 taken\r\n"
                    }
                    (true, _) => b"",
                    (false, "EHLO") => b"250-test\r\n250 AUTH PLAIN\r\n",
                    (false, "AUTH") => b"235 welcome\r\n",
                    (false, "DATA") => {
                        in_mail = true;
                        b"354 go on\r\n"
                    }
                    (false, "QUIT") => b"221 bye\r\n",
                    _ => b"250 ok\r\n",
                };
                log.lock().unwrap().push(line);
                if writer.write_all(answer).await.is_err() {
                    break;
                }
            }
        }
    });
    (port, received)
}

#[tokio::test]
async fn a_sign_in_code_arrives_by_mail_and_a_failure_is_not_hidden() {
    let dir = tempdir().unwrap();
    let state = AppState::new(
        Some(dir.path().join("data")),
        Some(dir.path().join("downloads")),
    )
    .unwrap();
    state.auth_config.set_admin_email("admin@example.com");
    std::env::set_var("ALLOWED_EMAILS", "guest@example.com");

    let (mail_port, received) = mail_server().await;
    std::env::set_var("SMTP_HOST", "127.0.0.1");
    std::env::set_var("SMTP_PORT", mail_port.to_string());
    std::env::set_var("SMTP_USER", "sender@example.com");
    std::env::set_var("SMTP_PASSWORD", "secret");
    std::env::set_var("SMTP_FROM", "sender@example.com");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, build_router(state)).await });
    let http = reqwest::Client::new();
    let post = |path: &str, body: Value| http.post(format!("{base}{path}")).json(&body).send();

    // The mail goes to the person who asked, and its code opens the door.
    let answer = post(
        "/api/auth/otp/request",
        json!({"email": "guest@example.com"}),
    )
    .await
    .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let mail = received.lock().unwrap().clone();
    assert!(
        mail.contains(&"RCPT TO:<guest@example.com>".to_string()),
        "no mail to the guest: {mail:?}"
    );
    let code = mail
        .iter()
        .flat_map(|line| line.split_whitespace())
        .find(|word| word.len() == 6 && word.chars().all(|c| c.is_ascii_digit()))
        .expect("a code with six digits in the mail")
        .to_string();
    let answer = post(
        "/api/auth/otp/verify",
        json!({"email": "guest@example.com", "otp": code}),
    )
    .await
    .unwrap();
    assert_eq!(answer.status(), StatusCode::OK, "the mailed code must work");

    // The mail server is gone: nobody may be told to look into the inbox. (Not 502 or 504:
    // Cloudflare replaces those answers with a page of its own.)
    let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::env::set_var("SMTP_PORT", nobody.local_addr().unwrap().port().to_string());
    drop(nobody);
    let answer = post(
        "/api/auth/otp/request",
        json!({"email": "admin@example.com"}),
    )
    .await
    .unwrap();
    assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
}
