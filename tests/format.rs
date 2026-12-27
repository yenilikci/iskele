//! Every error has the same format, wherever it comes from.

use std::time::Duration;

use iskele::axum;
use iskele::axum::body::{Body, to_bytes};
use iskele::axum::http::{HeaderMap, Request, StatusCode};
use iskele::axum::response::IntoResponse;
use iskele::prelude::*;
use serde_json::{Value, json};
use tower::ServiceExt;

const SECRET: &str = "password=hunter2";

#[derive(Debug, thiserror::Error, Problem)]
enum StorageError {
    #[error("cannot connect with {SECRET}")]
    #[problem(status = 500, code = "storage")]
    Offline,
}

#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase")]
struct SignUp {
    #[validate(must_match(other = "repeat_password", message = "the passwords differ"))]
    new_password: String,
    repeat_password: String,
    #[validate(nested)]
    home_address: Option<Address>,
    #[validate(nested)]
    #[serde(default)]
    past_addresses: Vec<Address>,
}

#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase")]
struct Address {
    #[validate(length(equal = 5))]
    post_code: String,
}

#[derive(Deserialize, JsonSchema)]
struct Names(Vec<String>);

impl Validate for Names {
    fn validate(&self) -> Result<(), validator::ValidationErrors> {
        Ok(())
    }
}

async fn storage() -> Result<String, StorageError> {
    Err(StorageError::Offline)
}

async fn sign_up(Json(form): Json<SignUp>) -> String {
    let addresses = form.past_addresses.len() + usize::from(form.home_address.is_some());
    format!("{} {addresses}", form.repeat_password.len())
}

async fn names(Json(names): Json<Names>) -> String {
    names.0.len().to_string()
}

async fn crash() -> String {
    panic!("{SECRET}")
}

async fn slow() -> String {
    tokio::time::sleep(Duration::from_secs(60)).await;
    String::new()
}

async fn file(Path((user, _)): Path<(u64, String)>) -> String {
    user.to_string()
}

fn app() -> App {
    // Plain axum routes, which iskele does not document.
    let raw = axum::Router::new()
        .route(
            "/raw/json",
            axum::routing::post(|_: axum::Json<Value>| async {}),
        )
        .route(
            "/raw/secret",
            axum::routing::get(|| async { (StatusCode::BAD_GATEWAY, SECRET) }),
        )
        .route(
            "/raw/own",
            axum::routing::get(|| async {
                (StatusCode::CONFLICT, axum::Json(json!({ "own": true }))).into_response()
            }),
        );
    let router = Router::new()
        .route("/storage", get(storage))
        .route("/sign-up", post(sign_up))
        .route("/names", post(names))
        .route("/crash", get(crash))
        .route("/slow", get(slow))
        .route("/users/{user}/{*file}", get(file))
        .merge(raw);
    App::new("Test", "1", router).timeout(Duration::from_millis(50))
}

async fn send(app: axum::Router, request: Request<Body>) -> (StatusCode, HeaderMap, String) {
    let (parts, body) = app.oneshot(request).await.unwrap().into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    let body = String::from_utf8(body.into()).unwrap();
    (parts.status, parts.headers, body)
}

async fn get_path(path: &str) -> (StatusCode, HeaderMap, String) {
    let request = Request::get(path).body(Body::empty()).unwrap();
    send(app().into_router(), request).await
}

async fn post_json(path: &str, body: &impl ToString) -> (StatusCode, HeaderMap, String) {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .body(body.to_string().into())
        .unwrap();
    send(app().into_router(), request).await
}

fn problem((status, headers, body): (StatusCode, HeaderMap, String)) -> Value {
    assert_eq!(headers["content-type"], "application/problem+json");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["status"], status.as_u16());
    assert_eq!(
        body["request_id"],
        headers["x-request-id"].to_str().unwrap()
    );
    body
}

#[tokio::test]
async fn errors_that_iskele_did_not_make_get_the_format_too() {
    let cases = [
        (get_path("/nowhere").await, "not_found"),
        (get_path("/sign-up").await, "method_not_allowed"),
        (get_path("/crash").await, "internal_server_error"),
        (get_path("/slow").await, "service_unavailable"),
        (get_path("/raw/secret").await, "bad_gateway"),
        (post_json("/raw/json", &"{").await, "bad_request"),
    ];
    for (response, code) in cases {
        assert_eq!(problem(response)["code"], code);
    }
}

#[tokio::test]
async fn other_headers_and_json_errors_stay() {
    let (_, headers, _) = get_path("/sign-up").await;
    assert_eq!(headers["allow"], "POST");

    let (status, _, body) = get_path("/raw/own").await;
    assert_eq!((status.as_u16(), body.as_str()), (409, r#"{"own":true}"#));
}

#[tokio::test]
async fn server_errors_do_not_leak() {
    for path in ["/storage", "/crash", "/raw/secret"] {
        let body = problem(get_path(path).await);
        assert!(!body.to_string().contains("hunter2"), "{path}: {body}");
        assert_eq!(body.get("detail"), None);
    }
    assert_eq!(problem(get_path("/storage").await)["code"], "storage");
}

#[tokio::test]
async fn validation_errors_use_the_names_of_the_client() {
    let form = json!({
        "newPassword": "hunter2",
        "repeatPassword": "hunter3",
        "homeAddress": { "postCode": "1" },
        "pastAddresses": [{ "postCode": "12345" }, { "postCode": "12" }],
    });
    let body = problem(post_json("/sign-up", &form).await);
    assert_eq!(
        body["errors"],
        json!([
            { "pointer": "/homeAddress/postCode", "code": "length", "params": { "equal": 5 } },
            { "pointer": "/newPassword", "code": "must_match", "detail": "the passwords differ" },
            { "pointer": "/pastAddresses/1/postCode", "code": "length", "params": { "equal": 5 } },
        ])
    );
    assert!(!body.to_string().contains("hunter"), "{body}");
}

#[tokio::test]
async fn an_array_does_not_fill_the_fields_by_position() {
    let as_object = json!({ "newPassword": "a", "repeatPassword": "a" });
    assert_eq!(post_json("/sign-up", &as_object).await.0, 200);
    let nested = json!({ "newPassword": "a", "repeatPassword": "a", "homeAddress": ["12345"] });
    for body in [json!(["a", "a", null, []]), json!([]), nested] {
        let problem = problem(post_json("/sign-up", &body).await);
        assert_eq!(
            (&problem["status"], &problem["code"]),
            (&json!(422), &json!("invalid_body"))
        );
    }
    // A handler can still ask for an array.
    assert_eq!(post_json("/names", &json!(["a", "b"])).await.2, "2");
}

#[tokio::test]
async fn the_request_id_of_the_client_is_kept() {
    let request = Request::get("/nowhere")
        .header("x-request-id", "abc")
        .body(Body::empty())
        .unwrap();
    let body = problem(send(app().into_router(), request).await);
    assert_eq!(body["request_id"], "abc");
}

#[tokio::test]
async fn the_app_nests_in_an_axum_project() {
    let outer = axum::Router::new()
        .route("/", axum::routing::get(|| async { "old" }))
        .nest("/v2", app().into_router());
    for (path, text) in [("/", "old"), ("/v2/health", "ok")] {
        let request = Request::get(path).body(Body::empty()).unwrap();
        assert_eq!(send(outer.clone(), request).await.2, text);
    }
}

#[tokio::test]
async fn path_parameters_get_the_names_of_the_route() {
    let (_, _, body) = get_path("/openapi.json").await;
    let document: Value = serde_json::from_str(&body).unwrap();
    let parameters = &document["paths"]["/users/{user}/{file}"]["get"]["parameters"];
    assert_eq!(
        (&parameters[0]["name"], &parameters[0]["schema"]["type"]),
        (&json!("user"), &json!("integer"))
    );
    assert_eq!(
        (&parameters[1]["name"], &parameters[1]["schema"]["type"]),
        (&json!("file"), &json!("string"))
    );
    assert_eq!(document["paths"].get("/raw/json"), None);
}

#[tokio::test]
async fn the_docs_can_be_left_out() {
    let router = app().no_docs().into_router();
    for path in ["/docs", "/openapi.json"] {
        let request = Request::get(path).body(Body::empty()).unwrap();
        assert_eq!(send(router.clone(), request).await.0, 404);
    }
}
