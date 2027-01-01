//! Every error has the same format, wherever it comes from.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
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
    #[error("the disk is full")]
    #[problem(status = 507, code = "full", show_detail)]
    Full,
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

#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase")]
struct Folder {
    #[validate(length(min = 1))]
    short_name: String,
    #[validate(nested)]
    next_up: Option<Box<Folder>>,
    #[validate(nested)]
    #[serde(default)]
    all_inside: Vec<Folder>,
}

#[derive(Deserialize, JsonSchema, Validate)]
struct Parcel {
    #[validate(length(min = 1))]
    name: String,
    #[validate(nested)]
    #[serde(rename = "shipTo")]
    address: Option<Receiver>,
    #[validate(nested)]
    #[serde(flatten)]
    weight: Weight,
}

#[derive(Deserialize, JsonSchema, Validate)]
struct Receiver {
    #[validate(length(min = 1))]
    name: String,
}

#[derive(Deserialize, JsonSchema, Validate)]
struct Weight {
    #[validate(range(min = 1))]
    weight: u8,
    #[validate(nested)]
    #[serde(flatten)]
    size: Size,
}

#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase")]
struct Size {
    #[validate(range(min = 1))]
    max_width: u8,
    #[validate(range(min = 1))]
    #[serde(rename = "tall")]
    height: u8,
}

#[derive(Deserialize, JsonSchema)]
struct Names(Vec<String>);

impl Validate for Names {
    fn validate(&self) -> Result<(), validator::ValidationErrors> {
        Ok(())
    }
}

#[derive(Deserialize, JsonSchema, Validate)]
struct Shelf {
    #[validate(length(min = 1))]
    r#type: String,
    #[validate(nested)]
    #[serde(default)]
    rooms: HashMap<String, Address>,
}

async fn storage() -> Result<String, StorageError> {
    Err(StorageError::Offline)
}

async fn full() -> Result<String, StorageError> {
    Err(StorageError::Full)
}

async fn sign_up(Json(form): Json<SignUp>) -> String {
    let addresses = form.past_addresses.len() + usize::from(form.home_address.is_some());
    format!("{} {addresses}", form.repeat_password.len())
}

async fn names(Json(names): Json<Names>) -> String {
    names.0.len().to_string()
}

async fn shelves(Json(shelves): Json<Vec<Shelf>>) -> String {
    let rooms = shelves.iter().map(|shelf| shelf.rooms.len());
    format!("{} {}", shelves.len(), rooms.sum::<usize>())
}

async fn folder(Json(folder): Json<Folder>) -> String {
    let next = folder.next_up.map(|next| next.short_name);
    format!("{next:?} {}", folder.all_inside.len())
}

async fn parcel(Json(parcel): Json<Parcel>) -> String {
    let Weight { weight, size } = parcel.weight;
    let to = parcel.address.map(|to| to.name);
    let size = u16::from(size.max_width) * u16::from(size.height);
    format!("{} {to:?} {weight} {size}", parcel.name)
}

/// The error of this extractor is not in the document.
async fn plain(body: axum::Json<Value>) -> String {
    body.to_string()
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
        .route("/full", get(full))
        .route("/sign-up", post(sign_up))
        .route("/names", post(names))
        .route("/shelves", post(shelves))
        .route("/folders", post(folder))
        .route("/parcels", post(parcel))
        .route("/plain/{id}", post(plain))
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
    // Another variant of the same enum shows its text on purpose.
    let shown = problem(get_path("/full").await);
    assert_eq!(shown["detail"], "the disk is full");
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
async fn an_error_points_into_a_list_and_at_a_map() {
    let shelves = json!([
        { "type": "a" },
        { "type": "", "rooms": { "x": { "postCode": "1" }, "y": { "postCode": "2" } } },
    ]);
    let body = problem(post_json("/shelves", &shelves).await);
    assert_eq!(
        body["errors"],
        json!([
            { "pointer": "/1/rooms", "code": "length", "params": { "equal": 5 } },
            { "pointer": "/1/type", "code": "length", "params": { "min": 1 } },
        ])
    );
}

async fn pointers(path: &str, body: &Value) -> Vec<String> {
    let body = problem(post_json(path, body).await);
    let errors = body["errors"].as_array().unwrap().iter();
    errors
        .map(|error| error["pointer"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn an_error_points_into_types_that_contain_themselves() {
    let folder = json!({
        "shortName": "a",
        "nextUp": { "shortName": "", "nextUp": { "shortName": "" } },
        "allInside": [{ "shortName": "b", "allInside": [{ "shortName": "" }] }],
    });
    assert_eq!(
        pointers("/folders", &folder).await,
        [
            "/allInside/0/allInside/0/shortName",
            "/nextUp/nextUp/shortName",
            "/nextUp/shortName",
        ]
    );
}

#[tokio::test]
async fn an_error_in_a_flat_struct_points_next_to_it() {
    // `height` is renamed to another word, which does not harm the others.
    let parcel = json!({ "name": "a", "weight": 0, "maxWidth": 0, "tall": 0 });
    assert_eq!(
        pointers("/parcels", &parcel).await,
        ["/height", "/maxWidth", "/weight"]
    );
}

#[tokio::test]
async fn an_error_never_points_at_another_field() {
    // `shipTo` is not found, but `/name` is fine.
    let parcel = json!({
        "name": "a", "weight": 1, "maxWidth": 1, "tall": 1, "shipTo": { "name": "" },
    });
    assert_eq!(pointers("/parcels", &parcel).await, ["/address/name"]);
}

/// Collects what the app logs.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(text)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn an_error_that_is_not_in_the_document_is_logged() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let nested = axum::Router::new().nest("/v2", app().into_router());
    for (app, prefix) in [(app().into_router(), ""), (nested, "/v2")] {
        for (method, path) in [
            ("POST", "/plain/7"), // no content type
            // These are in the document, or have no endpoint.
            ("POST", "/sign-up"),
            ("GET", "/plain/7"),
            ("GET", "/nowhere"),
            ("POST", "/raw/json"),
            ("GET", "/slow"),
            ("GET", "/crash"),
            ("GET", "/storage"),
        ] {
            let request = Request::builder().method(method);
            let request = request.uri(format!("{prefix}{path}"));
            let request = request.body(Body::empty()).unwrap();
            let (status, ..) = send(app.clone(), request).await;
            assert!(!status.is_success(), "{path}: {status}");
        }
    }
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let missing = "the document does not list this answer: \
        POST /plain/{id}: 415 unsupported_media_type";
    assert_eq!(log.matches("does not list").count(), 2, "{log}");
    assert_eq!(log.matches(missing).count(), 2, "{log}");
}

#[test]
fn two_apps_have_their_own_schemas() {
    let old = Router::new().route("/shelves", post(shelves));
    let new = Router::new().route("/sign-up", post(sign_up));
    for (router, names) in [
        (old, ["Address", "ProblemDetails", "Shelf"]),
        (new, ["Address", "ProblemDetails", "SignUp"]),
    ] {
        let app = App::new("Test", "1", router);
        let document = serde_json::to_value(app.openapi()).unwrap();
        let schemas = document["components"]["schemas"].as_object().unwrap();
        let mut found: Vec<_> = schemas.keys().collect();
        found.sort();
        assert_eq!(found, names);
    }
}

#[tokio::test]
async fn a_nested_document_says_where_its_paths_start() {
    let api = axum::Router::new().nest("/v2/{tenant}", app().into_router());
    let request = Request::get("/v2/acme/openapi.json").body(Body::empty());
    let response = api.oneshot(request.unwrap()).await.unwrap();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
    let document: Value = serde_json::from_slice(&body.unwrap()).unwrap();
    assert_eq!(document["servers"], json!([{ "url": "/v2/acme" }]));
}

#[tokio::test]
async fn the_document_is_there_without_a_server() {
    let document = serde_json::to_value(app().openapi()).unwrap();
    let served: Value = serde_json::from_str(&get_path("/openapi.json").await.2).unwrap();
    assert_eq!(document, served);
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

#[test]
fn every_operation_has_an_id_of_its_own() {
    async fn show() -> String {
        String::new()
    }
    let router = Router::new()
        .route("/books/{id}", get(show).post(show))
        .route("/books/id", get(show))
        .route("/books-id", get(show));
    let app = App::new("Test", "1", router);
    let document = serde_json::to_value(app.openapi()).unwrap();
    let paths = document["paths"].as_object().unwrap().values();
    let mut ids: Vec<_> = paths
        .flat_map(|path| path.as_object().unwrap().values())
        .map(|operation| operation["operationId"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    let expected = [
        "get_books_id",
        "get_books_id_2",
        "get_books_id_3",
        "post_books_id",
    ];
    assert_eq!(ids, expected);
}

#[tokio::test]
async fn the_docs_can_be_left_out() {
    let router = app().no_docs().into_router();
    for path in ["/docs", "/openapi.json"] {
        let request = Request::get(path).body(Body::empty()).unwrap();
        assert_eq!(send(router.clone(), request).await.0, 404);
    }
}
