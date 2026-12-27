//! Who sends a request.

use aide::generate::GenContext;
use aide::openapi::{Operation, Response as Documented, StatusCode as DocStatus};
use aide::operation::OperationInput;
use axum::extract::{FromRef, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::problem::{Case, Problem, ProblemDetails, document, respond};

/// The name of the security scheme in the document.
pub(crate) const BEARER: &str = "bearer";

const UNAUTHORIZED: Case = Case {
    status: 401,
    code: "unauthorized",
    description: "The token is missing or wrong.",
};

/// Finds out who a bearer token belongs to.
///
/// Implement it for the type of your user, and take [`Auth`] of that type in
/// the handlers that need one.
///
/// ```
/// use std::convert::Infallible;
/// use iskele::prelude::*;
///
/// struct User {
///     name: String,
/// }
///
/// #[derive(Clone)]
/// struct Tokens(std::sync::Arc<std::collections::HashMap<String, String>>);
///
/// impl Authenticate for User {
///     type State = Tokens;
///     type Error = Infallible;
///
///     async fn authenticate(token: &str, tokens: &Tokens) -> Result<Option<Self>, Infallible> {
///         Ok(tokens.0.get(token).map(|name| User { name: name.clone() }))
///     }
/// }
///
/// async fn hello(Auth(user): Auth<User>) -> String {
///     format!("Hello, {}", user.name)
/// }
///
/// # let tokens = Tokens(Default::default());
/// let router: Router = Router::new().route("/hello", get(hello)).with_state(tokens);
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not say how to find the user of a token",
    note = "implement `iskele::Authenticate` for it"
)]
pub trait Authenticate: Sized + Send {
    /// What the check needs, such as a database pool: the state of your
    /// router, or a part of it that implements [`FromRef`].
    type State: Send + Sync;

    /// How the check itself can fail, for example because the database is
    /// down. If it cannot, use [`Infallible`](std::convert::Infallible).
    type Error: Problem;

    /// Returns the user of a token, or `None` if the token is not valid.
    ///
    /// # Errors
    ///
    /// Returns an error if the check fails, not if the token is wrong.
    fn authenticate(
        token: &str,
        state: &Self::State,
    ) -> impl Future<Output = Result<Option<Self>, Self::Error>> + Send;
}

/// The user who sends the request.
///
/// It reads the header `authorization: Bearer <token>`. Without a valid token
/// the client gets a 401 with the code `unauthorized`, and the handler does
/// not run. The document of the endpoint says all of this.
///
/// It only says who the user is. What the user may do is up to the handler.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::exhaustive_structs, reason = "handlers take it apart")]
pub struct Auth<T>(pub T);

impl<T, S> FromRequestParts<S> for Auth<T>
where
    T: Authenticate,
    T::State: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Some(token) = token(parts) else {
            return Err(unauthorized());
        };
        let state = T::State::from_ref(state);
        match T::authenticate(token, &state).await {
            Ok(Some(user)) => Ok(Self(user)),
            Ok(None) => Err(unauthorized()),
            Err(error) => Err(respond(&error)),
        }
    }
}

fn token(parts: &Parts) -> Option<&str> {
    let header = parts.headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = header.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case(BEARER) && !token.is_empty()).then_some(token)
}

fn unauthorized() -> Response {
    let mut response = ProblemDetails::new(StatusCode::UNAUTHORIZED, UNAUTHORIZED.code)
        .detail("send a valid token in the header `authorization: Bearer <token>`")
        .into_response();
    let scheme = HeaderValue::from_static("Bearer");
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, scheme);
    response
}

impl<T: Authenticate> OperationInput for Auth<T> {
    fn operation_input(_: &mut GenContext, operation: &mut Operation) {
        let bearer = (BEARER.to_owned(), Vec::new());
        operation.security.push([bearer].into_iter().collect());
    }

    fn inferred_early_responses(
        _: &mut GenContext,
        operation: &mut Operation,
    ) -> Vec<(Option<DocStatus>, Documented)> {
        document(operation, &[UNAUTHORIZED]);
        document(operation, &T::Error::cases());
        Vec::new()
    }
}
