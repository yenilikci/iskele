//! Tests the promise in your own project: an endpoint documents exactly the
//! errors it returns.
//!
//! This needs the cargo feature `testing`:
//!
//! ```sh
//! cargo add --dev iskele --features testing
//! ```

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use axum::extract::{Request, State};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::Response;

use crate::app::{App, OWN};
use crate::normalize::route;
use crate::problem::{Failure, Failures, ProblemDetails, documented};

/// Compares the errors in the document with the ones that your tests cause.
///
/// Send the requests of a test to the router that [`watch`](Self::watch)
/// returns, in the way you like. Then [`assert_complete`](Self::assert_complete)
/// names every error of the document that never happened, and every error that
/// happened but is not in the document.
///
/// # Examples
///
/// ```
/// # use iskele::axum::{body::Body, http::Request};
/// # use iskele::prelude::*;
/// use iskele::testing::Contract;
/// use tower::ServiceExt; // for `oneshot`
///
/// #[derive(Debug, thiserror::Error, Problem)]
/// enum BookError {
///     #[error("no book has this id")]
///     #[problem(status = 404, code = "book_not_found")]
///     NotFound,
/// }
///
/// async fn show(Path(id): Path<u64>) -> Result<String, BookError> {
///     Err(BookError::NotFound)
/// }
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let books = Router::new().route("/books/{id}", get(show));
/// let mut contract = Contract::default();
/// let api = contract.watch(App::new("Books API", "1.0.0", books));
///
/// for path in ["/books/7", "/books/x"] {
///     let request = Request::get(path).body(Body::empty())?;
///     api.clone().oneshot(request).await?;
/// }
/// contract.assert_complete(); // fails without one of the two requests
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Default)]
pub struct Contract {
    documented: Failures,
    skipped: Vec<String>,
    seen: Arc<Mutex<Failures>>,
}

impl Contract {
    /// Turns the app into a router that remembers the errors it returns.
    ///
    /// A test can watch more than one build of an app, such as a second one
    /// whose database is down.
    pub fn watch(&mut self, app: App) -> axum::Router {
        self.documented.extend(documented(app.openapi()));
        let seen = Arc::clone(&self.seen);
        app.into_router().layer(from_fn_with_state(seen, remember))
    }

    /// Does not ask for an error of the document that you cannot cause.
    ///
    /// Copy it from the message of [`assert_complete`](Self::assert_complete):
    /// `contract.skip("GET /books: 422 validation_failed")`. You need this one if
    /// the input has no rule, because iskele cannot see that.
    pub fn skip(&mut self, failure: &str) {
        self.skipped.push(failure.to_owned());
    }

    /// Checks that the errors in the document are the errors that happened.
    ///
    /// You do not have to cause the `500` of a crash and the `503` of the time
    /// limit: they come from iskele, which has tests for them.
    ///
    /// # Panics
    ///
    /// Panics if there is a difference, and lists it.
    #[track_caller]
    pub fn assert_complete(&self) {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let own = |failure: &Failure| OWN.iter().any(|case| case.code == failure.code);
        let skipped = |failure: &Failure| self.skipped.contains(&failure.to_string());
        let never = self.documented.difference(&seen);
        let never = never.filter(|f| !own(f) && !skipped(f));
        // A route of plain axum is not in the document at all.
        let unknown = seen.iter().filter(|f| f.is_missing(&self.documented));

        let mut report = String::new();
        for failure in never {
            let _ = write!(report, "\n{failure} is in the document, but never happened");
        }
        for failure in unknown {
            let _ = write!(report, "\n{failure} happened, but is not in the document");
        }
        assert!(report.is_empty(), "{report}");
    }
}

async fn remember(
    State(seen): State<Arc<Mutex<Failures>>>,
    request: Request,
    next: Next,
) -> Response {
    let route = route(&request);
    let response = next.run(request).await;
    let status = response.status();
    if let Some((method, path)) = route
        && (status.is_client_error() || status.is_server_error())
    {
        let failure = match response.extensions().get::<ProblemDetails>() {
            Some(problem) => Failure::new(method, path, problem),
            None => Failure {
                path,
                method,
                status: status.as_u16(),
                code: "in another format".to_owned(),
            },
        };
        let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.insert(failure);
    }
    response
}
