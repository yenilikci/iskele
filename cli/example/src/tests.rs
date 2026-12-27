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

const COVER: &str = "/covers/{book_id}/{side}";
const LOAN: &str = "/loans/{book_id}/{reader}";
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

    let loan = json!({ "book_id": notes["id"], "reader": "Ada", "due": "2030-01-01" });
    assert_eq!(send(&app, "POST", "/loans", loan.clone()).await.0, 201);

    // Every endpoint fails in these ways.
    let author_uri = format!("/authors/{}", ada["id"]);
    let book_uri = format!("/books/{}", notes["id"].as_str().unwrap());
    let cover = json!({ "book_id": notes["id"], "side": "front", "image": "AAEC" });
    assert_eq!(send(&app, "POST", "/covers", cover.clone()).await.0, 201);
    let cover_uri = format!("/covers/{}/front", notes["id"].as_str().unwrap());
    let loan_uri = format!("/loans/{}/Ada", notes["id"].as_str().unwrap());
    for (many, one, uri) in [
        ("/authors", "/authors/{id}", &author_uri),
        ("/books", "/books/{id}", &book_uri),
        ("/loans", LOAN, &loan_uri),
        ("/covers", COVER, &cover_uri),
    ] {
        for (method, route, uri) in [
            ("GET", many, many),
            ("POST", many, many),
            ("GET", one, uri),
            ("PATCH", one, uri),
            ("DELETE", one, uri),
        ] {
            for answer in usual_failures(&app, &broken, method, route, uri).await {
                fail(method, route, answer);
            }
        }
    }

    for method in ["GET", "PATCH", "DELETE"] {
        let answer = send(&app, method, "/authors/0", json!({})).await;
        fail(method, "/authors/{id}", answer);
        let answer = send(&app, method, &format!("/books/{NOWHERE}"), json!({})).await;
        fail(method, "/books/{id}", answer);
        let answer = send(&app, method, &format!("{loan_uri}x"), json!({})).await;
        fail(method, LOAN, answer);
        let answer = send(&app, method, &format!("{cover_uri}x"), json!({})).await;
        fail(method, COVER, answer);
    }

    let answer = send(&app, "PATCH", &cover_uri, json!({ "thumbnail": "?" })).await;
    fail("PATCH", COVER, answer);

    for (route, row, field, value) in [
        ("/loans", &loan, "due", json!("2030-01-01")), // as it is, so the key is taken
        ("/loans", &loan, "book_id", json!(NOWHERE)),
        ("/loans", &loan, "reader", json!("\0")),
        ("/covers", &cover, "side", json!("front")),
        ("/covers", &cover, "book_id", json!(NOWHERE)),
        ("/covers", &cover, "image", json!("not Base64!")),
    ] {
        let mut body = row.clone();
        body[field] = value;
        fail("POST", route, send(&app, "POST", route, body).await);
    }
    let answer = send(&app, "PATCH", &loan_uri, json!({ "note": "\0" })).await;
    fail("PATCH", LOAN, answer);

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

/// How every endpoint fails: without a token, without a database, and so on.
async fn usual_failures(
    app: &Router,
    broken: &Router,
    method: &str,
    route: &str,
    uri: &str,
) -> Vec<(u16, Value)> {
    let mut answers = Vec::new();
    let request = || Request::builder().method(method).uri(uri);
    let token = || request().header("authorization", "Bearer demo");
    let no_token = request().body(Body::empty()).unwrap();
    answers.push(answer(app, no_token).await);
    let valid = json!({
        "name": "Ada", "author_id": 1, "title": "Notes", "price": 10,
        "book_id": NOWHERE, "reader": "Ada", "due": "2030-01-01",
        "side": "back", "image": "AAEC",
    });
    answers.push(send(broken, method, uri, valid.clone()).await);

    if matches!(method, "POST" | "PATCH") {
        let no_type = token().body(Body::empty()).unwrap();
        answers.push(answer(app, no_type).await);
        let not_json = token().header("content-type", "application/json");
        let not_json = not_json.body(Body::from("{")).unwrap();
        answers.push(answer(app, not_json).await);
        let long = json!({ "name": "x".repeat(3_000_000) });
        answers.push(send(app, method, uri, long).await);
        let wrong_type = json!({ "name": 1, "title": 1, "due": 1, "image": 1 });
        answers.push(send(app, method, uri, wrong_type).await);
        let mut invalid = valid.clone();
        invalid["name"] = json!("");
        invalid["title"] = json!("");
        invalid["note"] = json!("x".repeat(101));
        answers.push(send(app, method, uri, invalid).await);
    }
    if route.ends_with('}') {
        let bad = route.replace("{reader}", "Ada").replace("{side}", "front");
        let bad = bad.replace("{id}", "x").replace("{book_id}", "x");
        answers.push(send(app, method, &bad, json!({})).await);
    } else if method == "GET" {
        for query in ["limit=x", "limit=0"] {
            let uri = format!("{uri}?{query}");
            answers.push(send(app, method, &uri, json!({})).await);
        }
    }
    answers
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
async fn a_list_goes_on_and_has_filters() {
    let app = crate::app(pool().await).into_router();
    let ada = author(&app).await;
    let reader = unique("Bob");
    let mut books = Vec::new();
    for title in ["One", "Two", "Three"] {
        let new = json!({ "author_id": ada["id"], "title": title, "price": 1 });
        let (_, book) = send(&app, "POST", "/books", new).await;
        books.push(book["id"].as_str().unwrap().to_owned());
        for reader in [&reader, "Eve"] {
            let new = json!({ "book_id": book["id"], "reader": reader, "due": "2030-01-01" });
            assert_eq!(send(&app, "POST", "/loans", new).await.0, 201);
        }
    }
    books.sort();

    // Only the loans of one reader, two at a time. The key has two columns.
    let list = format!("/loans?limit=2&reader={}", reader.replace(' ', "%20"));
    let ids = |loans: &Value| -> Vec<String> {
        let id = |loan: &Value| loan["book_id"].as_str().unwrap().to_owned();
        loans.as_array().unwrap().iter().map(id).collect()
    };
    let (_, first) = send(&app, "GET", &list, json!({})).await;
    assert_eq!(ids(&first), books[..2]);
    let after = format!("{list}&after_book_id={}&after_reader=Zoe", books[1]);
    let (_, second) = send(&app, "GET", &after, json!({})).await;
    assert_eq!(ids(&second), books[2..]);

    // Within one book the list goes on after the reader.
    let after = format!(
        "/loans?book_id={0}&after_book_id={0}&after_reader=",
        books[0]
    );
    let count = |loans: (u16, Value)| loans.1.as_array().unwrap().len();
    let loans = send(&app, "GET", &format!("{after}Aaa"), json!({})).await;
    assert_eq!(count(loans), 2);
    let loans = send(&app, "GET", &format!("{after}Eve"), json!({})).await;
    assert_eq!(count(loans), 0);

    // One loan, by both parts of its key.
    let uri = format!("/loans/{}/Eve", books[0]);
    let (status, loan) = send(&app, "PATCH", &uri, json!({ "note": "late" })).await;
    assert_eq!((status, &loan["note"]), (200, &json!("late")));
    assert_eq!(send(&app, "DELETE", &uri, json!({})).await.0, 204);
    assert_eq!(send(&app, "GET", &uri, json!({})).await.0, 404);
    let other = format!("/loans/{}/Eve", books[1]);
    assert_eq!(send(&app, "GET", &other, json!({})).await.0, 200);
}

#[tokio::test]
#[ignore = "needs a database, see scripts/check.sh"]
async fn bytes_come_back_as_they_were_sent() {
    let app = crate::app(pool().await).into_router();
    let ada = author(&app).await;
    let book = json!({ "author_id": ada["id"], "title": "Art", "price": 1 });
    let (_, book) = send(&app, "POST", "/books", book).await;

    // PostgreSQL would break a text of this length into lines.
    let image = "+/8A".repeat(50);
    let cover = json!({ "book_id": book["id"], "side": "back", "image": image });
    let (status, cover) = send(&app, "POST", "/covers", cover).await;
    assert_eq!((status, &cover["image"]), (201, &json!(image)), "{cover}");
    assert_eq!(cover["thumbnail"], Value::Null);

    let uri = format!("/covers/{}/back", book["id"].as_str().unwrap());
    let small = json!({ "thumbnail": "/w==" });
    let (_, changed) = send(&app, "PATCH", &uri, small).await;
    assert_eq!(
        (&changed["thumbnail"], &changed["image"]),
        (&json!("/w=="), &json!(image))
    );
    let (_, changed) = send(&app, "PATCH", &uri, json!({ "thumbnail": null })).await;
    assert_eq!(changed["thumbnail"], Value::Null);
    assert_eq!(send(&app, "GET", &uri, json!({})).await, (200, changed));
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
