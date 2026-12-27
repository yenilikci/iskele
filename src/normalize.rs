//! The layer that gives every error the same format.

use std::sync::Arc;

use aide::openapi::{OpenApi, ReferenceOr, StatusCode as DocStatus};
use axum::body::{Body, to_bytes};
use axum::extract::{MatchedPath, NestedPath, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tower_http::request_id::RequestId;

use crate::problem::{ProblemDetails, documented_codes};

/// Longer texts are not worth showing to a client.
const MAX_DETAIL: usize = 8 * 1024;

/// Adds the request id to our own errors, and turns errors that are empty or
/// plain text into the same format. These come from axum itself (an unknown
/// route, a wrong method), from other layers and from undocumented routes.
pub(crate) async fn normalize(
    State(api): State<Arc<OpenApi>>,
    request: Request,
    next: Next,
) -> Response {
    let request_id = request
        .extensions()
        .get::<RequestId>()
        .and_then(|id| id.header_value().to_str().ok())
        .map(str::to_owned);
    // Only while you develop: later nobody would act on the warning.
    let route = cfg!(debug_assertions).then(|| route(&request)).flatten();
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
    if let Some((method, path)) = route
        && is_missing(&api, &method, &path, &problem)
    {
        tracing::warn!(
            "the document of {method} {path} does not list this answer: {} {}",
            problem.status,
            problem.code,
        );
    }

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

/// The method and the path of the route, as they are in the document.
fn route(request: &Request) -> Option<(String, String)> {
    let extensions = request.extensions();
    let path = extensions.get::<MatchedPath>()?.as_str();
    let outer = extensions
        .get::<NestedPath>()
        .map_or("", NestedPath::as_str);
    let path = path.strip_prefix(outer).unwrap_or(path);
    let path = if path.is_empty() { "/" } else { path };
    Some((request.method().to_string(), path.replace("{*", "{")))
}

/// Whether an endpoint is in the document, but not this error of it. Such an
/// error comes from a layer or from an extractor of axum itself. The `default`
/// response stands for all server errors.
fn is_missing(api: &OpenApi, method: &str, path: &str, problem: &ProblemDetails) -> bool {
    let item = api.paths.as_ref().and_then(|paths| paths.paths.get(path));
    let Some(ReferenceOr::Item(item)) = item else {
        return false;
    };
    let operation = match method {
        "DELETE" => &item.delete,
        "GET" => &item.get,
        "PATCH" => &item.patch,
        "POST" => &item.post,
        "PUT" => &item.put,
        _ => return false,
    };
    let Some(responses) = operation.as_ref().and_then(|o| o.responses.as_ref()) else {
        return false;
    };
    let response = responses.responses.get(&DocStatus::Code(problem.status));
    let listed = matches!(response, Some(ReferenceOr::Item(response))
        if documented_codes(response).iter().any(|code| *code == problem.code));
    problem.status < 500 && !listed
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
