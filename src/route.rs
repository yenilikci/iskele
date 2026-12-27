//! Routes whose handlers are always in the OpenAPI document.

use std::convert::Infallible;

use aide::axum::ApiRouter;
use aide::axum::routing::{self, ApiMethodRouter};
use aide::operation::{OperationHandler, OperationInput, OperationOutput};
use aide::transform::TransformOperation;
use axum::extract::Request;
use axum::handler::Handler;
use axum::response::{IntoResponse, NoContent};
use axum::routing::Route;
use schemars::JsonSchema;
use tower_layer::Layer;
use tower_service::Service;

use crate::extract::{Created, Json};
use crate::problem::Problem;

/// A return type that documents every response it can become.
///
/// Implement it for a type of your own only if its [`OperationOutput`] lists
/// all of its statuses. A `StatusCode` or a plain `Response` does not:
///
/// ```compile_fail,E0277
/// use iskele::axum::http::StatusCode;
/// use iskele::prelude::*;
///
/// async fn show() -> Result<String, StatusCode> {
///     Err(StatusCode::NOT_FOUND)
/// }
///
/// let router: Router = Router::new().route("/", get(show));
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not document every response it can become",
    note = "return `Json<T>`, `Created<T>`, `NoContent`, text, or a `Result` of them",
    note = "the error of a `Result` needs `#[derive(iskele::Problem)]`"
)]
pub trait Reply: OperationOutput {}

impl<T: JsonSchema> Reply for Json<T> {}
impl<T: JsonSchema> Reply for Created<T> {}
impl Reply for NoContent {}
impl Reply for String {}
impl Reply for &'static str {}
impl<T: Reply, E: Problem + OperationOutput> Reply for Result<T, E> {}

/// The handlers of one path, one for each method.
#[must_use]
#[derive(Clone)]
pub struct MethodRouter<S = ()>(ApiMethodRouter<S>);

impl<S> std::fmt::Debug for MethodRouter<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MethodRouter").finish_non_exhaustive()
    }
}

macro_rules! methods {
    ($($name:ident $name_with:ident)*) => {
        $(
            #[doc = concat!("Routes `", stringify!($name), "` requests to a handler.")]
            ///
            /// The name of the handler becomes the summary in the document.
            pub fn $name<H, I, O, T, S>(handler: H) -> MethodRouter<S>
            where
                H: Handler<T, S> + OperationHandler<I, O>,
                I: OperationInput,
                O: Reply,
                S: Clone + Send + Sync + 'static,
                T: 'static,
            {
                MethodRouter(routing::$name_with(handler, summary::<H>))
            }
        )*

        impl<S: Clone + Send + Sync + 'static> MethodRouter<S> {
            $(
                #[doc = concat!("Also routes `", stringify!($name), "` requests to a handler.")]
                pub fn $name<H, I, O, T>(self, handler: H) -> Self
                where
                    H: Handler<T, S> + OperationHandler<I, O>,
                    I: OperationInput,
                    O: Reply,
                    T: 'static,
                {
                    Self(self.0.$name_with(handler, summary::<H>))
                }
            )*
        }
    };
}

methods! {
    delete delete_with
    get get_with
    patch patch_with
    post post_with
    put put_with
}

/// `create_book` becomes "Create book". A closure has no name.
fn summary<H>(operation: TransformOperation<'_>) -> TransformOperation<'_> {
    let path = std::any::type_name::<H>();
    let name = path.rsplit("::").next().unwrap_or(path);
    let mut words = name.replace('_', " ");
    match words.get_mut(..1) {
        Some(first) if first.starts_with(|c: char| c.is_ascii_alphabetic()) => {
            first.make_ascii_uppercase();
            operation.summary(&words)
        }
        _ => operation,
    }
}

/// An [`axum::Router`] that documents its routes.
///
/// Build it and the [`App`](crate::App) on the same thread: the schemas of the
/// document are collected per thread.
#[must_use]
#[derive(Debug, Clone)]
pub struct Router<S = ()>(pub(crate) ApiRouter<S>);

impl<S: Clone + Send + Sync + 'static> Router<S> {
    /// Creates a router without routes.
    pub fn new() -> Self {
        Self(ApiRouter::new())
    }

    /// Adds a path and its handlers.
    ///
    /// # Panics
    ///
    /// Panics if the path is not valid or is already taken, as in axum.
    pub fn route(self, path: &str, methods: MethodRouter<S>) -> Self {
        Self(self.0.api_route(path, methods.0))
    }

    /// Adds the routes of another router under a path.
    ///
    /// # Panics
    ///
    /// Panics if the path is not valid or a route is already taken, as in axum.
    pub fn nest(self, path: &str, router: Self) -> Self {
        Self(self.0.nest(path, router.0))
    }

    /// Adds the routes of another router.
    ///
    /// It also takes an [`axum::Router`]. Those routes work, but they are not
    /// in the document.
    ///
    /// # Panics
    ///
    /// Panics if a route is already taken, as in axum.
    pub fn merge(self, router: impl Into<Self>) -> Self {
        Self(self.0.merge(router.into().0))
    }

    /// Wraps the routes added so far in a tower layer.
    pub fn layer<L>(self, layer: L) -> Self
    where
        L: Layer<Route> + Clone + Send + Sync + 'static,
        L::Service: Service<Request> + Clone + Send + Sync + 'static,
        <L::Service as Service<Request>>::Response: IntoResponse + 'static,
        <L::Service as Service<Request>>::Error: Into<Infallible> + 'static,
        <L::Service as Service<Request>>::Future: Send + 'static,
    {
        Self(self.0.layer(layer))
    }

    /// Gives the handlers their state.
    pub fn with_state<S2>(self, state: S) -> Router<S2> {
        Router(self.0.with_state(state))
    }
}

impl<S: Clone + Send + Sync + 'static> Default for Router<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> From<axum::Router<S>> for Router<S> {
    fn from(router: axum::Router<S>) -> Self {
        Self(router.into())
    }
}
