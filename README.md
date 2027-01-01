# iskele

[![crates.io](https://img.shields.io/crates/v/iskele.svg)](https://crates.io/crates/iskele)
[![docs.rs](https://img.shields.io/docsrs/iskele)](https://docs.rs/iskele)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

An API kit for [axum](https://github.com/tokio-rs/axum). You write plain handlers, and you get validation, one error format and an OpenAPI document that is right about errors.

*iskele* is Turkish for scaffolding.

## Two promises

1. **The document lists the errors that the endpoint returns.** They come from the error type of the handler, and from its extractors. An error type that does not say what it becomes does not compile.
2. **Validation cannot be forgotten.** A JSON body or a query whose type does not implement `Validate` does not compile as input.

## Next to other kits

All of these write an OpenAPI document from Rust code. They differ in where it gets the errors:

| Kit | Runs on | Errors in the document |
| --- | --- | --- |
| [`utoipa`](https://docs.rs/utoipa) | axum, actix-web and others | you list them in `responses(...)`, next to the handler. An experimental feature, `auto_into_responses`, takes them from the return type |
| [`aide`](https://docs.rs/aide) | axum | from the error type, once you implement `OperationOutput` for it |
| [`poem-openapi`](https://docs.rs/poem-openapi) | poem | from the response enum, by status |
| [`dropshot`](https://docs.rs/dropshot) | its own server | from the error type, as `4XX` and `5XX` |
| iskele | axum, with `aide` inside | from the error type and the extractors, by status and `code` |

iskele is new, and the others have far more users. Take `utoipa` if you do not use axum, or if you want to document handlers without changing them.

## Install

```sh
cargo add iskele validator thiserror
cargo add schemars
cargo add serde --features derive
cargo add tokio --features macros,rt-multi-thread
```

## Usage

```rust,no_run
use iskele::prelude::*;

#[derive(Deserialize, JsonSchema, Validate)]
struct NewBook {
    #[validate(length(min = 1, max = 200))]
    title: String,
}

#[derive(Serialize, JsonSchema)]
struct Book {
    id: u64,
    title: String,
}

#[derive(Debug, thiserror::Error, Problem)]
enum CreateError {
    /// Another book has this title.
    #[error("the title {0:?} is taken")]
    #[problem(status = 409, code = "title_taken")]
    TitleTaken(String),
}

async fn create_book(Json(new): Json<NewBook>) -> Result<Created<Book>, CreateError> {
    if new.title == "Dune" {
        return Err(CreateError::TitleTaken(new.title));
    }
    Ok(Created(Book { id: 1, title: new.title }))
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let books = Router::new().route("/books", post(create_book));
    App::new("Books API", "1.0.0", books).serve().await
}
```

Run it and open <http://127.0.0.1:3000/docs>. The document of `POST /books` has a `201`, the `409` above, the `400`, `413`, `415` and `422` of the JSON body, and the `500` and `503` of every endpoint: a crash and the time limit. An empty title gives:

```json
{
  "title": "Unprocessable Entity",
  "status": 422,
  "code": "validation_failed",
  "detail": "the request breaks a validation rule",
  "request_id": "0b5f7c5e-6d0c-4b0e-9d5b-0d1f4a6f2c11",
  "errors": [{ "pointer": "/title", "code": "length", "params": { "max": 200, "min": 1 } }]
}
```

The [`books` example](examples/books/api.rs) has state, path and query parameters, and a login check that documents its own `401`. A [test](tests/contract.rs) makes every documented error of it happen, and fails if one is missing or never happens.

## Who sends the request

`Auth` lets only requests with a valid bearer token reach a handler. You say how to find the user of a token:

```rust,no_run
# use std::convert::Infallible;
# use iskele::prelude::*;
struct User {
    name: String,
}

impl Authenticate for User {
    type State = Sessions; // the state of your router, such as a database pool
    type Error = Infallible; // or an error enum, if the check itself can fail

    async fn authenticate(token: &str, sessions: &Sessions) -> Result<Option<Self>, Infallible> {
        Ok(sessions.find(token)) // `None` becomes a 401
    }
}

async fn hello(Auth(user): Auth<User>) -> String {
    format!("Hello, {}", user.name)
}
# #[derive(Clone)]
# struct Sessions;
# impl Sessions {
#     fn find(&self, _: &str) -> Option<User> { None }
# }
# let _: Router = Router::new().route("/hello", get(hello)).with_state(Sessions);
```

The document marks the endpoint as one that needs a token, and lists the 401 and the cases of your error type. Only `hello` changes: a handler without `Auth` stays open to everyone.

## What an `App` adds

- `/docs` and `/openapi.json`. `no_docs()` leaves them out.
- `/health`, which answers `ok`.
- [Problem Details](https://www.rfc-editor.org/rfc/rfc9457) for every error, also for an unknown route, a crash or a time limit. JSON errors that you build yourself stay as they are.
- The text of a server error goes to the log and not to the client. `show_detail` in `#[problem(...)]` shows it, for one variant.
- While you develop, a warning in the log when an endpoint answers with an error that is not in its document. It comes from a layer or from an extractor of axum itself.
- An `x-request-id` in the response, in the error and in the log.
- A time limit of 30 seconds. `timeout()` changes it.
- A graceful shutdown on Ctrl-C and `SIGTERM`.

`HOST` and `PORT` set the address, by default `127.0.0.1:3000`. In a container, set `HOST=0.0.0.0`.

## The document as a file

`App::openapi` gives you the document without a server. Write it to a file to generate a client from it, or commit the file to see in a review how the API changes:

```rust,no_run
# use iskele::prelude::*;
# async fn hello() -> String { "hello".to_owned() }
# fn main() -> Result<(), Box<dyn std::error::Error>> {
let app = App::new("My API", "1.0.0", Router::new().route("/hello", get(hello)));
std::fs::write("openapi.json", serde_json::to_string_pretty(app.openapi())?)?;
# Ok(())
# }
```

## In a typed client

The codes of an endpoint are fixed values in the document, so a client that is generated from it knows them. With [`openapi-typescript` and `openapi-fetch`](https://openapi-ts.dev):

```ts
const { error } = await api.POST("/books", { body: { title: "Dune" } });
if (error?.code === "title_taken") rename();
if (error?.code === "title_takne") rename(); // does not compile
```

## Test the document

The cargo feature `testing` has the test that iskele uses for itself. Your tests send requests as they like, and `Contract` compares the errors:

```rust,ignore
let mut contract = Contract::default();
let api = contract.watch(app()); // an axum::Router
// ... send requests to `api` ...
contract.assert_complete();
// POST /books: 409 title_taken is in the document, but never happened
```

## With an existing axum project

An `App` turns into a plain `axum::Router`, so you can start with one endpoint:

```rust,no_run
# use iskele::prelude::*;
# async fn hello() -> String { "hello".to_owned() }
# let old_router = iskele::axum::Router::<()>::new();
let v2 = App::new("My API", "2.0.0", Router::new().route("/hello", get(hello)));
let router = old_router.nest("/v2", v2.into_router());
```

It also works the other way around: `Router::merge` takes an `axum::Router`. Those routes are not in the document. Tower layers go in `Router::layer`.

If your project already has an error type, say which part of it an endpoint can return. `?` does the rest:

```rust
# use iskele::prelude::*;
# #[derive(Debug, thiserror::Error)]
# #[error("the search engine answered {status}")]
# struct Error { status: u16 }
#[derive(Debug, thiserror::Error, Problem)]
enum SearchError {
    #[error(transparent)]
    #[problem(status = 404, code = "index_not_found")]
    NoIndex(Error),
    #[error(transparent)]
    #[problem(status = 500, code = "search_failed")]
    Failed(Error),
}

impl From<Error> for SearchError {
    fn from(error: Error) -> Self {
        match error.status {
            404 => Self::NoIndex(error),
            _ => Self::Failed(error),
        }
    }
}
```

### From `utoipa`

You can move one endpoint at a time, with the `nest` above.

| `utoipa` | iskele |
| --- | --- |
| `#[utoipa::path(...)]` on the handler | nothing: the types and the route say it |
| `ToSchema` | `schemars::JsonSchema` |
| `IntoParams` | `JsonSchema` and `Validate` on the type in `Query<T>` |
| `OpenApiRouter` and `routes!` | `Router` and `get`, `post` and so on |
| `responses((status = 404, ...))` | `#[problem(status = 404, code = "...")]` on the error |

## From an existing PostgreSQL database

`iskele-cli` reads your tables and writes the handlers, the validation rules and the errors as ordinary Rust code:

```sh
cargo install iskele-cli
iskele generate --table authors --table books --guard crate::auth::CurrentUser
```

See [its README](https://github.com/yenilikci/iskele/tree/main/cli) and [the example](https://github.com/yenilikci/iskele/tree/main/cli/example).

## Limits

- The document is as exact as your error types. If two handlers share an enum, both list all its variants.
- The extractors of axum itself, such as `axum::Json`, still work as input. They skip validation, and their errors are not in the document. Use the ones from `iskele::prelude`. The same goes for an error from a layer. A debug build logs a warning when that happens.
- iskele uses a preview of [`aide`](https://github.com/tamasfe/aide) 0.16, because the stable version needs an old `schemars`. If you use `aide` yourself, take the same version, or `iskele::aide`.
- If the compiler says that `Handler` is not satisfied, look for an input type without `Validate`.
- Error pointers follow `#[serde(rename_all)]`, but not a `#[serde(rename)]` to a different word. For a field called `type`, write `r#type`.
- Error pointers follow `#[serde(flatten)]` if the document makes it clear. They have the Rust name of the flat field if another field holds a struct with the same fields, and for a flat map, or a rule on the flat struct as a whole. Do not use `#[schemars(skip)]` on a field that the client sends: its errors can point to another field.
- An error in a map or a set points to the whole map or set.
- `Auth` reads bearer tokens. For a cookie or an API key, write an extractor and document it with `iskele::document`.
- There is no database layer, session store or job queue here. Use the crates you like.

## Development

Requires [rustup](https://rustup.rs). The toolchain version comes from `rust-toolchain.toml`.

```sh
cargo fmt --all
scripts/check.sh   # every check; it says what to install if a tool is missing
```

On Windows, run the script from Git Bash. See [CONTRIBUTING.md](CONTRIBUTING.md) for the workflow.

## Security

Please report vulnerabilities privately, as described in [SECURITY.md](SECURITY.md).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
