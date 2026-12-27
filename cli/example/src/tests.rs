//! Runs the generated API against a real database, which has the tables of `schema.sql`.

use std::collections::BTreeSet;

use iskele::axum::Router;
use iskele::axum::body::{Body, to_bytes};
use iskele::axum::http::Request;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

/// Method, path, status and code.
type Failure = (String, String, u16, String);

const NOWHERE: &str = "00000000-0000-0000-0000-000000000000";

async fn pool() -> PgPool {
    let url = std::env::var("DATABASE_URL").unwrap();
    PgPool::connect(&url).await.unwrap()
}

/// Sends a request with the token, and returns the status and the body.
async fn send(app: &Router, method: &str, uri: &str, body: Value) -> (u16, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", "Bearer demo")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    answer(app, request).await
}

async fn answer(app: &Router, request: Request<Body>) -> (u16, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    (status, body)
}

/// A name that no other run of the tests has used.
fn unique(name: &str) -> String {
    format!("{name} {}", uuid::Uuid::now_v7())
}

async fn author(app: &Router) -> Value {
    let (status, author) = send(app, "POST", "/authors", json!({ "name": unique("Ada") })).await;
    assert_eq!(status, 201, "{author}");
    author
}

#[tokio::test]
#[ignore = "needs a database, see scripts/check.sh"]
async fn the_document_lists_exactly_the_errors_that_happen() {
    let app = crate::app(pool().await).into_router();
    let broken = pool().await;
    broken.close().await;
    let broken = crate::app(broken).into_router();
    let mut seen: BTreeSet<Failure> = BTreeSet::new();
    let mut fail = |method: &str, route: &str, (status, body): (u16, Value)| {
        assert!(status >= 400, "{method} {route}: {body}");
        let code = body["code"].as_str().unwrap().to_owned();
        seen.insert((method.to_lowercase(), route.to_owned(), status, code));
    };

    let ada = author(&app).await;
    let book = json!({ "author_id": ada["id"], "title": "Notes", "price": 10 });
    let (status, notes) = send(&app, "POST", "/books", book.clone()).await;
    assert_eq!(status, 201, "{notes}");
    let mut second = book.clone();
    second["title"] = json!("More notes");
    assert_eq!(send(&app, "POST", "/books", second).await.0, 201);

    // Every endpoint fails in these ways.
    let author_uri = format!("/authors/{}", ada["id"]);
    let book_uri = format!("/books/{}", notes["id"].as_str().unwrap());
    for (method, route, uri) in [
        ("GET", "/authors", "/authors"),
        ("POST", "/authors", "/authors"),
        ("GET", "/authors/{id}", &author_uri),
        ("PATCH", "/authors/{id}", &author_uri),
        ("DELETE", "/authors/{id}", &author_uri),
        ("GET", "/books", "/books"),
        ("POST", "/books", "/books"),
        ("GET", "/books/{id}", &book_uri),
        ("PATCH", "/books/{id}", &book_uri),
        ("DELETE", "/books/{id}", &book_uri),
    ] {
        let request = || Request::builder().method(method).uri(uri);
        let token = || request().header("authorization", "Bearer demo");
        let no_token = request().body(Body::empty()).unwrap();
        fail(method, route, answer(&app, no_token).await);
        let mut valid = book.clone();
        valid["name"] = json!("Ada");
        fail(method, route, send(&broken, method, uri, valid).await);

        if matches!(method, "POST" | "PATCH") {
            let no_type = token().body(Body::empty()).unwrap();
            fail(method, route, answer(&app, no_type).await);
            let not_json = token().header("content-type", "application/json");
            let not_json = not_json.body(Body::from("{")).unwrap();
            fail(method, route, answer(&app, not_json).await);
            let long = json!({ "name": "x".repeat(3_000_000) });
            fail(method, route, send(&app, method, uri, long).await);
            let wrong_type = json!({ "name": 1, "title": 1 });
            fail(method, route, send(&app, method, uri, wrong_type).await);
            let mut too_short = book.clone();
            too_short["name"] = json!("");
            too_short["title"] = json!("");
            fail(method, route, send(&app, method, uri, too_short).await);
        }
        if route.ends_with("{id}") {
            let bad = format!("{}/x", route.trim_end_matches("/{id}"));
            fail(method, route, send(&app, method, &bad, json!({})).await);
        } else if method == "GET" {
            for query in ["limit=x", "limit=0"] {
                let uri = format!("{uri}?{query}");
                fail(method, route, send(&app, method, &uri, json!({})).await);
            }
        }
    }

    for method in ["GET", "PATCH", "DELETE"] {
        let answer = send(&app, method, "/authors/0", json!({})).await;
        fail(method, "/authors/{id}", answer);
        let answer = send(&app, method, &format!("/books/{NOWHERE}"), json!({})).await;
        fail(method, "/books/{id}", answer);
    }

    let bob = author(&app).await;
    let bob_uri = format!("/authors/{}", bob["id"]);
    for name in [ada["name"].clone(), json!("\0")] {
        let body = json!({ "name": name });
        let answer = send(&app, "POST", "/authors", body.clone()).await;
        fail("POST", "/authors", answer);
        let answer = send(&app, "PATCH", &bob_uri, body).await;
        fail("PATCH", "/authors/{id}", answer);
    }
    let answer = send(&app, "DELETE", &author_uri, json!({})).await;
    fail("DELETE", "/authors/{id}", answer);

    for (field, value) in [
        ("title", json!("More notes")),
        ("author_id", json!(0)),
        ("price", json!(-1)),
        ("price", json!(10_000_000)),
        ("sale_price", json!(20)),
    ] {
        let mut body = book.clone();
        body[field] = value.clone();
        fail("POST", "/books", send(&app, "POST", "/books", body).await);
        let answer = send(&app, "PATCH", &book_uri, json!({ field: value })).await;
        fail("PATCH", "/books/{id}", answer);
    }

    let (_, document) = send(&app, "GET", "/openapi.json", json!({})).await;
    let documented = documented(&document);
    assert_eq!(documented, seen);
    assert!(documented.len() > 50);
}

fn documented(document: &Value) -> BTreeSet<Failure> {
    let mut failures = BTreeSet::new();
    for (path, item) in document["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            for (status, response) in operation["responses"].as_object().unwrap() {
                let codes = &response["content"]["application/problem+json"]["schema"]["allOf"][1]
                    ["properties"]["code"]["enum"];
                for code in codes.as_array().into_iter().flatten() {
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
#[ignore = "needs a database, see scripts/check.sh"]
async fn rows_can_be_created_changed_listed_and_deleted() {
    let app = crate::app(pool().await).into_router();
    let ada = author(&app).await;
    let new = json!({
        "author_id": ada["id"], "title": "Notes", "price": "9.50", "stars": 4,
        "published": "1843-09-01", "details": { "pages": 66 },
    });
    let (status, book) = send(&app, "POST", "/books", new).await;
    assert_eq!(status, 201, "{book}");
    // The defaults of the database.
    assert_eq!(
        (&book["genre"], &book["tags"]),
        (&json!("novel"), &json!([]))
    );
    assert!(book["created_at"].is_string());
    let uri = format!("/books/{}", book["id"].as_str().unwrap());

    // Only the fields in the request change, and `null` removes a value.
    let changes = json!({ "stars": null, "genre": "science", "tags": ["math"] });
    let answer = send(&app, "PATCH", &uri, changes).await;
    let mut expected = book.clone();
    expected["stars"] = Value::Null;
    expected["genre"] = json!("science");
    expected["tags"] = json!(["math"]);
    assert_eq!(answer, (200, expected.clone()));
    assert_eq!(send(&app, "GET", &uri, json!({})).await, (200, expected));

    // A list goes on after the last row of the part before it.
    let bob = author(&app).await;
    let after = |author: &Value| format!("/authors?limit=1&after={}", author["id"]);
    let next = send(&app, "GET", &after(&ada), json!({})).await;
    assert_eq!(next.1.as_array().unwrap().len(), 1);
    assert!(next.1[0]["id"].as_i64() > ada["id"].as_i64());
    let bob_uri = format!("/authors/{}", bob["id"]);

    assert_eq!(send(&app, "DELETE", &uri, json!({})).await.0, 204);
    assert_eq!(send(&app, "GET", &uri, json!({})).await.0, 404);
    assert_eq!(send(&app, "DELETE", &bob_uri, json!({})).await.0, 204);
}

#[tokio::test]
#[ignore = "needs a database, see scripts/check.sh"]
async fn a_hidden_column_stays_hidden() {
    let app = crate::app(pool().await).into_router();
    let (_, document) = send(&app, "GET", "/openapi.json", json!({})).await;
    assert!(!document.to_string().contains("password"));
    assert_eq!(author(&app).await["password_hash"], Value::Null);
    let schemas = &document["components"]["schemas"];
    assert_eq!(schemas["NewBook"]["properties"]["stars"]["maximum"], 5);
}
