//! The layer that gives every error the same format.

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tower_http::request_id::RequestId;

use crate::problem::ProblemDetails;

/// Longer texts are not worth showing to a client.
const MAX_DETAIL: usize = 8 * 1024;

/// Adds the request id to our own errors, and turns errors that are empty or
/// plain text into the same format. These come from axum itself (an unknown
/// route, a wrong method), from other layers and from undocumented routes.
pub(crate) async fn normalize(request: Request, next: Next) -> Response {
    let request_id = request
        .extensions()
        .get::<RequestId>()
        .and_then(|id| id.header_value().to_str().ok())
        .map(str::to_owned);
    let response = next.run(request).await;
    if !response.status().is_client_error() && !response.status().is_server_error() {
        return response;
    }

    let (mut parts, body) = response.into_parts();
    let mut problem = match parts.extensions.remove::<ProblemDetails>() {
        Some(problem) => problem,
        None if is_text(&parts.headers) => from_text(parts.status, &parts.headers, body).await,
        None => return Response::from_parts(parts, body),
    };
    problem.request_id = request_id;

    let (fresh, body) = problem.into_response().into_parts();
    for name in [
        header::CONTENT_LENGTH,
        header::CONTENT_ENCODING,
        header::TRANSFER_ENCODING,
    ] {
        parts.headers.remove(name);
    }
    parts.headers.extend(fresh.headers);
    Response::from_parts(parts, body)
}

fn is_text(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .is_none_or(|value| value.as_bytes().starts_with(b"text/plain"))
}

async fn from_text(status: StatusCode, headers: &HeaderMap, body: Body) -> ProblemDetails {
    let problem = ProblemDetails::from_status(status);
    if headers.contains_key(header::CONTENT_ENCODING) {
        return problem;
    }
    let text = to_bytes(body, MAX_DETAIL)
        .await
        .ok()
        .and_then(|bytes| String::from_utf8(bytes.into()).ok())
        .filter(|text| !text.is_empty());
    match text {
        Some(text) if status.is_server_error() => {
            tracing::error!(%status, text, "request failed");
            problem
        }
        Some(text) => problem.detail(text),
        None => problem,
    }
}
