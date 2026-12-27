//! Who may sign in: the admin and the addresses in `ALLOWED_EMAILS`.
//!
//! One test in a file of its own, because the environment variable counts for the
//! whole process.

use evatorrent::web::app::{build_router, AppState};
use reqwest::StatusCode;
use serde_json::json;
use tempfile::tempdir;

#[tokio::test]
async fn allowed_people_may_sign_in_but_only_the_admin_manages_api_tokens() {
    let dir = tempdir().unwrap();
    let state = AppState::new(
        Some(dir.path().join("data")),
        Some(dir.path().join("downloads")),
    )
    .unwrap();
    let auth = state.auth_config.clone();
    let sessions = state.session_manager.clone();
    std::env::set_var("ALLOWED_EMAILS", " Guest@Example.com, second@example.com,");

    // Before the first-time setup nobody gets in, not even somebody on the list.
    assert!(!auth.may_sign_in("guest@example.com"));
    auth.set_admin_email("admin@example.com");

    for email in [
        "admin@example.com",
        "guest@example.com",
        "SECOND@example.com",
    ] {
        assert!(auth.may_sign_in(email), "{email} should get in");
    }
    for email in [
        "",
        " ",
        ",",
        "stranger@example.com",
        "guest@example.com.evil.example",
    ] {
        assert!(!auth.may_sign_in(email), "{email:?} should not get in");
    }
    assert!(auth.is_admin("Admin@example.com"));
    assert!(!auth.is_admin("guest@example.com"));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, build_router(state)).await });
    let http = reqwest::Client::new();
    let get = |path: &'static str, email: &str| {
        http.get(format!("{base}{path}"))
            .bearer_auth(sessions.create_token(email, 60))
            .send()
    };
    let status = |path, email| async move { get(path, email).await.unwrap().status() };

    // The app itself is open to both, the API tokens only to the admin.
    assert_eq!(
        status("/api/torrents", "admin@example.com").await,
        StatusCode::OK
    );
    assert_eq!(
        status("/api/torrents", "guest@example.com").await,
        StatusCode::OK
    );
    assert_eq!(
        status("/api/torrents", "stranger@example.com").await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status("/api/tokens", "admin@example.com").await,
        StatusCode::OK
    );
    assert_eq!(
        status("/api/tokens", "guest@example.com").await,
        StatusCode::FORBIDDEN
    );

    // The page uses this to hide the API button from everybody but the admin.
    for (email, expected) in [("admin@example.com", true), ("guest@example.com", false)] {
        let seen: serde_json::Value = get("/api/auth/status", email)
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(seen["is_authenticated"], json!(true), "{email}");
        assert_eq!(seen["is_admin"], json!(expected), "{email}");
    }

    // Sign-in codes by email.
    for (email, expected) in [
        ("stranger@example.com", StatusCode::FORBIDDEN),
        ("guest@example.com", StatusCode::OK),
    ] {
        let res = http
            .post(format!("{base}/api/auth/otp/request"))
            .json(&json!({ "email": email }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), expected, "code for {email}");
    }

    // Taken off the list: an open session ends too.
    let token = sessions.create_token("guest@example.com", 60);
    assert_eq!(
        sessions.verify_token(&token).as_deref(),
        Some("guest@example.com")
    );
    std::env::remove_var("ALLOWED_EMAILS");
    assert_eq!(sessions.verify_token(&token), None);
}
