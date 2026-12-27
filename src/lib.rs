//! An API kit for [axum]: every error a handler can return is in its OpenAPI
//! document, and input whose type has no validation does not compile.
//!
//! ```no_run
//! use iskele::prelude::*;
//!
//! #[derive(Deserialize, JsonSchema, Validate)]
//! struct NewBook {
//!     #[validate(length(min = 1, max = 200))]
//!     title: String,
//! }
//!
//! #[derive(Serialize, JsonSchema)]
//! struct Book {
//!     id: u64,
//!     title: String,
//! }
//!
//! #[derive(Debug, thiserror::Error, Problem)]
//! enum CreateError {
//!     /// Another book has this title.
//!     #[error("the title {0:?} is taken")]
//!     #[problem(status = 409, code = "title_taken")]
//!     TitleTaken(String),
//! }
//!
//! async fn create_book(Json(new): Json<NewBook>) -> Result<Created<Book>, CreateError> {
//!     if new.title == "Dune" {
//!         return Err(CreateError::TitleTaken(new.title));
//!     }
//!     Ok(Created(Book { id: 1, title: new.title }))
//! }
//!
//! #[tokio::main]
//! async fn main() -> std::io::Result<()> {
//!     let books = Router::new().route("/books", post(create_book));
//!     App::new("Books API", "1.0.0", books).serve().await
//! }
//! ```
//!
//! - [`Router`] and [`get`], [`post`] and so on work as in axum, but they only
//!   take handlers whose return type is a [`Reply`].
//! - [`Json`], [`Query`] and [`Path`] read input. The first two validate it.
//! - [`Auth`] is the user of a bearer token. [`Authenticate`] finds that user.
//! - [`Problem`] is the trait of errors. Derive it.
//! - [`App`] adds the docs page, the error format, logs and a graceful shutdown.
//! - `testing::Contract` tests that your document lists exactly the errors that
//!   happen. It needs the cargo feature `testing`.
//!
//! To write an extractor that documents its own errors, see [`document`].

mod app;
mod auth;
mod extract;
mod normalize;
mod problem;
mod route;
mod strict;
#[cfg(feature = "testing")]
pub mod testing;

pub use aide;
pub use app::App;
pub use auth::{Auth, Authenticate};
pub use axum;
pub use extract::{Created, Json, Path, Query};
pub use iskele_macros::Problem;
pub use problem::{Case, FieldError, Problem, ProblemDetails, document, respond};
pub use route::{MethodRouter, Reply, Router, delete, get, patch, post, put};

/// Everything a file with handlers needs.
pub mod prelude {
    pub use axum::extract::State;
    pub use axum::response::NoContent;
    pub use schemars::JsonSchema;
    pub use serde::{Deserialize, Serialize};
    pub use validator::Validate;

    pub use crate::{
        App, Auth, Authenticate, Created, Json, Path, Problem, Query, Router, delete, get, patch,
        post, put,
    };
}

/// Tests the examples in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
