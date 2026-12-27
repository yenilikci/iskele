//! A guard for the generated handlers: they need a token, and their document says so.

use iskele::aide::generate::GenContext;
use iskele::aide::openapi::{Operation, Response, SecurityScheme};
use iskele::aide::transform::TransformOpenApi;
use iskele::axum::extract::FromRequestParts;
use iskele::axum::http::{header, request::Parts};
use iskele::prelude::*;

/// Tells the document how clients send the token.
pub(crate) fn describe(api: TransformOpenApi<'_>) -> TransformOpenApi<'_> {
    api.security_scheme(
        "token",
        SecurityScheme::Http {
            scheme: "bearer".to_owned(),
            bearer_format: None,
            description: None,
            extensions: Default::default(),
        },
    )
}

pub(crate) struct Token;

#[derive(Debug, thiserror::Error, Problem)]
pub(crate) enum AuthError {
    /// The token is missing or wrong.
    #[error("send the header `authorization: Bearer demo`")]
    #[problem(status = 401, code = "unauthorized")]
    Unauthorized,
}

impl<S: Sync> FromRequestParts<S> for Token {
    type Rejection = AuthError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, AuthError> {
        // A real app checks a session or a signed token here.
        match parts.headers.get(header::AUTHORIZATION) {
            Some(token) if token == "Bearer demo" => Ok(Self),
            _ => Err(AuthError::Unauthorized),
        }
    }
}

impl iskele::aide::OperationInput for Token {
    fn operation_input(_: &mut GenContext, operation: &mut Operation) {
        let token = ("token".to_owned(), Vec::new());
        operation.security.push([token].into_iter().collect());
    }

    fn inferred_early_responses(
        _: &mut GenContext,
        operation: &mut Operation,
    ) -> Vec<(Option<u16>, Response)> {
        iskele::document(operation, &AuthError::cases());
        Vec::new()
    }
}
