//! The promise of the crate: the document of an endpoint lists exactly the
//! errors that the endpoint returns.

use std::panic::{AssertUnwindSafe, catch_unwind};

use iskele::axum::{self, body::Body, http::Request, http::StatusCode};
use iskele::prelude::*;
use iskele::testing::Contract;
use serde_json::json;
use tower::ServiceExt;

#[path = "../examples/books/api.rs"]
mod api;

/// Sends a request with a token and a JSON body, and returns the status.
async fn send(api: &axum::Router, method: &str, uri: &str, body: &str) -> StatusCode {
    let request = Request::builder().method(method).uri(uri);
    let request = request
        .header("authorization", "Bearer demo")
        .header("content-type", "application/json");
    let request = request.body(Body::from(body.to_owned())).unwrap();
    api.clone().oneshot(request).await.unwrap().status()
}

#[tokio::test]
async fn the_document_lists_exactly_the_errors_that_happen() {
    let mut contract = Contract::default();
    let api = contract.watch(api::app());
    let book = |title: &str| json!({ "title": title, "pageCount": 100 }).to_string();

    for (method, uri) in [("DELETE", "/books/1"), ("POST", "/books")] {
        let no_token = Request::builder().method(method).uri(uri);
        let no_token = no_token.body(Body::empty()).unwrap();
        assert_eq!(api.clone().oneshot(no_token).await.unwrap().status(), 401);
    }
    let no_type = Request::post("/books").header("authorization", "Bearer demo");
    let no_type = no_type.body(Body::empty()).unwrap();
    assert_eq!(api.clone().oneshot(no_type).await.unwrap().status(), 415);

    for (method, uri, body, status) in [
        ("GET", "/books?limit=x", String::new(), 400),
        ("GET", "/books?limit=0", String::new(), 422),
        ("GET", "/books/x", String::new(), 400),
        ("GET", "/books/7", String::new(), 404),
        ("DELETE", "/books/x", String::new(), 400),
        ("DELETE", "/books/7", String::new(), 404),
        ("POST", "/books", "{".to_owned(), 400),
        ("POST", "/books", "{}".to_owned(), 422),
        ("POST", "/books", book(""), 422),
        ("POST", "/books", book(&"x".repeat(3_000_000)), 413),
    ] {
        let answer = send(&api, method, uri, &body).await;
        assert_eq!(answer, status, "{method} {uri}");
    }
    for number in 0..100 {
        let created = send(&api, "POST", "/books", &book(&number.to_string())).await;
        assert_eq!(created, 201);
    }
    assert_eq!(send(&api, "POST", "/books", &book("0")).await, 409);
    assert_eq!(send(&api, "POST", "/books", &book("one more")).await, 422);

    contract.assert_complete();
}

#[derive(Debug, thiserror::Error, Problem)]
enum Rare {
    #[error("never")]
    #[problem(status = 409, code = "never")]
    Never,
}

/// The document has an error that this never returns, and not the one of `axum::Json`.
async fn wrong(_: axum::Json<u8>) -> Result<String, Rare> {
    if false {
        Err(Rare::Never)
    } else {
        Ok(String::new())
    }
}

#[tokio::test]
async fn a_difference_is_named() {
    let report = |contract: &Contract| {
        let check = catch_unwind(AssertUnwindSafe(|| contract.assert_complete()));
        *check.unwrap_err().downcast::<String>().unwrap()
    };
    let raw = axum::Router::new().route("/raw", axum::routing::post(|_: axum::Json<u8>| async {}));
    let router = Router::new().route("/wrong/{id}", post(wrong)).merge(raw);
    let mut contract = Contract::default();
    let api = contract.watch(App::new("Test", "1", router));
    for uri in ["/wrong/1", "/raw", "/nowhere"] {
        assert!(send(&api, "POST", uri, "{").await.is_client_error());
    }

    let never = "POST /wrong/{id}: 409 never";
    let unknown =
        "\nPOST /wrong/{id}: 422 unprocessable_entity happened, but is not in the document";
    assert_eq!(
        report(&contract),
        format!("\n{never} is in the document, but never happened{unknown}")
    );
    contract.skip(never);
    assert_eq!(report(&contract), unknown);
}

#[tokio::test]
async fn the_document_describes_the_requests() {
    let document = serde_json::to_value(api::app().openapi()).unwrap();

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
