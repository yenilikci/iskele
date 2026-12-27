//! `Auth` lets only valid tokens through, and documents how the check fails.

use iskele::axum;
use iskele::axum::body::{Body, to_bytes};
use iskele::axum::extract::FromRef;
use iskele::axum::http::{HeaderMap, Request};
use iskele::prelude::*;
use serde_json::{Value, json};
use tower::ServiceExt;

/// The check only needs a part of the state.
#[derive(Clone)]
struct AppState {
    tokens: Tokens,
}

#[derive(Clone)]
struct Tokens(&'static str);

impl FromRef<AppState> for Tokens {
    fn from_ref(state: &AppState) -> Self {
        state.tokens.clone()
    }
}

struct User(String);

#[derive(Debug, thiserror::Error, Problem)]
enum CheckError {
    /// The account is closed.
    #[error("the account is closed")]
    #[problem(status = 403, code = "account_closed")]
    Closed,
    #[error("the token store at 10.0.0.1 is down")]
    #[problem(status = 500, code = "token_store")]
    Store,
}

impl Authenticate for User {
    type State = Tokens;
    type Error = CheckError;

    async fn authenticate(token: &str, tokens: &Tokens) -> Result<Option<Self>, CheckError> {
        match token {
            "closed" => Err(CheckError::Closed),
            "broken" => Err(CheckError::Store),
            _ => Ok((token == tokens.0).then(|| Self("Ada".to_owned()))),
        }
    }
}

async fn hello(Auth(User(name)): Auth<User>) -> String {
    name
}

fn app() -> axum::Router {
    let tokens = Tokens("valid");
    let router = Router::new()
        .route("/hello", get(hello))
        .route("/open", get(|| async { "open" }))
        .with_state(AppState { tokens });
    App::new("Test", "1.0.0", router).into_router()
}

async fn send(path: &str, authorization: Option<&str>) -> (u16, HeaderMap, String) {
    let mut request = Request::get(path);
    if let Some(value) = authorization {
        request = request.header("authorization", value);
    }
    let request = request.body(Body::empty()).unwrap();
    let response = app().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    (parts.status.as_u16(), parts.headers, body)
}

#[tokio::test]
async fn only_a_valid_token_reaches_the_handler() {
    for header in ["Bearer valid", "bearer valid", "BEARER  valid"] {
        let (status, _, body) = send("/hello", Some(header)).await;
        assert_eq!((status, body.as_str()), (200, "Ada"), "{header}");
    }
    for header in [
        None,
        Some(""),
        Some("valid"),
        Some("Bearer"),
        Some("Bearer "),
        Some("Bearer wrong"),
        Some("Basic valid"),
    ] {
        let (status, headers, body) = send("/hello", header).await;
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!((status, &body["code"]), (401, &json!("unauthorized")));
        assert_eq!(headers["www-authenticate"], "Bearer");
        assert_eq!(headers["content-type"], "application/problem+json");
    }
}

#[tokio::test]
async fn a_check_that_fails_is_not_a_wrong_token() {
    let (status, _, body) = send("/hello", Some("Bearer closed")).await;
    assert_eq!(status, 403);
    assert!(body.contains("account_closed"));

    let (status, _, body) = send("/hello", Some("Bearer broken")).await;
    assert_eq!(status, 500);
    assert!(body.contains("token_store") && !body.contains("10.0.0.1"));
}

#[tokio::test]
async fn the_document_says_which_endpoints_need_a_token() {
    let (_, _, document) = send("/openapi.json", None).await;
    let document: Value = serde_json::from_str(&document).unwrap();
    let hello = &document["paths"]["/hello"]["get"];
    assert_eq!(hello["security"], json!([{ "bearer": [] }]));
    for status in ["401", "403", "500"] {
        assert!(hello["responses"][status].is_object(), "{status}");
    }
    let open = &document["paths"]["/open"]["get"];
    assert!(open.get("security").is_none());
    assert!(open["responses"].get("401").is_none());
}
