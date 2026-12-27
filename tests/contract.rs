//! The promise of the crate: the document of an endpoint lists exactly the
//! errors that the endpoint returns.

use std::collections::BTreeSet;

use iskele::axum::body::{Body, to_bytes};
use iskele::axum::http::Request;
use iskele::axum::{self, response::Response};
use serde_json::{Value, json};
use tower::ServiceExt;

#[path = "../examples/books/api.rs"]
mod api;

/// Method, path, status and code.
type Failure = (String, String, u16, String);

struct Client(axum::Router);

impl Client {
    async fn send(&self, request: Request<Body>) -> Response {
        self.0.clone().oneshot(request).await.unwrap()
    }

    /// Sends a request that must fail, and returns how it failed.
    async fn fail(&self, method: &str, route: &str, uri: &str, call: Call) -> Failure {
        let mut request = Request::builder().method(method).uri(uri);
        if call.token {
            request = request.header("authorization", "Bearer demo");
        }
        if let Some(content_type) = call.content_type {
            request = request.header("content-type", content_type);
        }
        let response = self.send(request.body(call.body.into()).unwrap()).await;

        let status = response.status().as_u16();
        assert_eq!(
            response.headers()["content-type"],
            "application/problem+json"
        );
        let body = body(response).await;
        assert_eq!(body["status"], status);
        let code = body["code"].as_str().unwrap().to_owned();
        (method.to_lowercase(), route.to_owned(), status, code)
    }
}

struct Call {
    token: bool,
    content_type: Option<&'static str>,
    body: String,
}

fn json_call(body: &impl ToString) -> Call {
    Call {
        token: true,
        content_type: Some("application/json"),
        body: body.to_string(),
    }
}

fn empty(token: bool) -> Call {
    Call {
        token,
        content_type: None,
        body: String::new(),
    }
}

async fn body(response: Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn documented(document: &Value) -> BTreeSet<Failure> {
    let mut failures = BTreeSet::new();
    for (path, item) in document["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            for (status, response) in operation["responses"].as_object().unwrap() {
                let codes = &response["content"]["application/problem+json"]["schema"]["allOf"][1]
                    ["properties"]["code"]["enum"];
                for code in codes.as_array().into_iter().flatten() {
                    // A crash and the time limit, which every endpoint has.
                    if ["internal_server_error", "service_unavailable"]
                        .iter()
                        .any(|own| code == own)
                    {
                        continue;
                    }
                    failures.insert((
                        method.clone(),
                        path.clone(),
                        status.parse().unwrap(),
                        code.as_str().unwrap().to_owned(),
                    ));
                }
            }
        }
    }
    failures
}

#[tokio::test]
async fn the_document_lists_exactly_the_errors_that_happen() {
    let client = Client(api::app().into_router());
    let books = "/books";
    let book = "/books/{id}";
    let new = |title: &str| json_call(&json!({ "title": title, "pageCount": 100 }));

    let mut seen = BTreeSet::from([
        client
            .fail("GET", books, "/books?limit=x", empty(false))
            .await,
        client
            .fail("GET", books, "/books?limit=0", empty(false))
            .await,
        client.fail("GET", book, "/books/x", empty(false)).await,
        client.fail("GET", book, "/books/7", empty(false)).await,
        client.fail("DELETE", book, "/books/1", empty(false)).await,
        client.fail("DELETE", book, "/books/x", empty(true)).await,
        client.fail("DELETE", book, "/books/7", empty(true)).await,
        client.fail("POST", books, books, empty(false)).await,
        client.fail("POST", books, books, empty(true)).await,
        client.fail("POST", books, books, json_call(&"{")).await,
        client.fail("POST", books, books, json_call(&"{}")).await,
        client.fail("POST", books, books, new("")).await,
        client
            .fail("POST", books, books, new(&"x".repeat(3_000_000)))
            .await,
    ]);
    for number in 0..100 {
        let request = Request::post(books)
            .header("authorization", "Bearer demo")
            .header("content-type", "application/json")
            .body(new(&number.to_string()).body.into())
            .unwrap();
        assert_eq!(client.send(request).await.status(), 201);
    }
    seen.insert(client.fail("POST", books, books, new("0")).await);
    seen.insert(client.fail("POST", books, books, new("one more")).await);

    let request = Request::get("/openapi.json").body(Body::empty()).unwrap();
    let document = body(client.send(request).await).await;
    assert_eq!(documented(&document), seen);
}

#[tokio::test]
async fn the_document_describes_the_requests() {
    let client = Client(api::app().into_router());
    let request = Request::get("/openapi.json").body(Body::empty()).unwrap();
    let document = body(client.send(request).await).await;

    let create = &document["paths"]["/books"]["post"];
    assert_eq!(create["summary"], "Create book");
    assert_eq!(create["operationId"], "post_books");
    assert_eq!(create["security"], json!([{ "bearer": [] }]));
    assert_eq!(
        document["components"]["securitySchemes"]["bearer"],
        json!({ "type": "http", "scheme": "bearer" })
    );
    assert!(create["responses"]["201"].is_object());
    // A response with any `code` would make a typo in a typed client compile.
    assert!(create["responses"]["default"].is_null());
    let title = &document["components"]["schemas"]["NewBook"]["properties"]["title"];
    assert_eq!(
        (&title["minLength"], &title["maxLength"]),
        (&json!(1), &json!(200))
    );

    let id = &document["paths"]["/books/{id}"]["get"]["parameters"];
    assert_eq!(id.as_array().unwrap().len(), 1);
    assert_eq!(
        (&id[0]["name"], &id[0]["in"]),
        (&json!("id"), &json!("path"))
    );
    assert_eq!(id[0]["schema"]["type"], "integer");
}
