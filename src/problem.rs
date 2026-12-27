//! Problem Details bodies (RFC 9457) and the errors that produce them.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write;

use aide::openapi::{MediaType, Operation, ReferenceOr, SchemaObject, StatusCode as DocStatus};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use schemars::{JsonSchema, json_schema};
use serde::Serialize;
use serde_json::Value;

pub(crate) const MEDIA_TYPE: &str = "application/problem+json";
pub(crate) const SCHEMA_REF: &str = "#/components/schemas/ProblemDetails";

/// The body of every error response, as RFC 9457 describes it.
///
/// It leaves out `type`, which means `about:blank`: the `code` tells errors apart.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[non_exhaustive]
pub struct ProblemDetails {
    /// The name of the HTTP status.
    pub title: &'static str,
    /// The HTTP status.
    pub status: u16,
    /// A stable name of the error, for programs.
    pub code: Cow<'static, str>,
    /// What went wrong this time, for people. Absent on server errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The `x-request-id` of the request, to find it in the logs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// The fields that failed validation.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub errors: Vec<FieldError>,
}

/// One field that failed validation.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[non_exhaustive]
pub struct FieldError {
    /// A JSON pointer to the field, such as `/address/city`.
    pub pointer: String,
    /// The rule that failed, such as `length`.
    pub code: Cow<'static, str>,
    /// The message set on the rule, if there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The limits of the rule, such as `min` and `max`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(default)]
    pub params: BTreeMap<Cow<'static, str>, Value>,
}

impl ProblemDetails {
    /// Creates a problem with a status and a code, and nothing else.
    #[must_use]
    pub fn new(status: StatusCode, code: impl Into<Cow<'static, str>>) -> Self {
        Self {
            title: status.canonical_reason().unwrap_or("Error"),
            status: status.as_u16(),
            code: code.into(),
            detail: None,
            request_id: None,
            errors: Vec::new(),
        }
    }

    /// Sets the text for people.
    #[must_use]
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// A problem for an error that has no code of its own, such as an unknown route.
    pub(crate) fn from_status(status: StatusCode) -> Self {
        let code = status
            .canonical_reason()
            .unwrap_or("error")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == ' ')
            .map(|c| {
                if c == ' ' {
                    '_'
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect::<String>();
        Self::new(status, code)
    }
}

impl IntoResponse for ProblemDetails {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = (status, axum::Json(&self)).into_response();
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(MEDIA_TYPE));
        // The normalize layer adds the request id to it.
        response.extensions_mut().insert(self);
        response
    }
}

/// One way in which an operation can fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    clippy::exhaustive_structs,
    reason = "the derive macro builds it in other crates"
)]
pub struct Case {
    /// The HTTP status, 400 to 599.
    pub status: u16,
    /// A stable name of the error, for programs.
    pub code: &'static str,
    /// What it means, for the OpenAPI document. May be empty.
    pub description: &'static str,
}

/// An error that knows every response it can become.
///
/// Derive it: `#[derive(Debug, thiserror::Error, Problem)]`. The derive also
/// makes the type a handler error.
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not say which error responses it can become",
    note = "derive `iskele::Problem` for it"
)]
pub trait Problem: std::error::Error + Sized + 'static {
    /// Every case of this type.
    fn cases() -> Vec<Case>;

    /// The case of this value.
    fn case(&self) -> Case;
}

/// For the places that ask for an error type where nothing can fail.
impl Problem for std::convert::Infallible {
    fn cases() -> Vec<Case> {
        Vec::new()
    }

    fn case(&self) -> Case {
        match *self {}
    }
}

/// Turns an error into a response.
///
/// On a server error the text goes to the log and not to the client.
pub fn respond<E: Problem>(error: &E) -> Response {
    let case = error.case();
    let status = StatusCode::from_u16(case.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let problem = ProblemDetails::new(status, case.code);
    if status.is_server_error() {
        let error: &(dyn std::error::Error + 'static) = error;
        tracing::error!(error, code = case.code, "request failed");
        problem.into_response()
    } else {
        problem.detail(error.to_string()).into_response()
    }
}

/// Adds error cases to the document of an operation.
///
/// Cases with the same status share one response, which lists all their codes.
/// Call it from [`inferred_early_responses`](aide::OperationInput::inferred_early_responses)
/// to document an extractor of your own.
pub fn document(operation: &mut Operation, cases: &[Case]) {
    let responses = &mut operation
        .responses
        .get_or_insert_with(Default::default)
        .responses;
    for case in cases {
        let response = responses
            .entry(DocStatus::Code(case.status))
            .or_insert_with(|| ReferenceOr::Item(aide::openapi::Response::default()));
        let ReferenceOr::Item(response) = response else {
            continue;
        };

        let mut codes = documented_codes(response);
        if codes.iter().any(|code| code == case.code) {
            continue;
        }
        codes.push(case.code.to_owned());

        let reason = StatusCode::from_u16(case.status)
            .ok()
            .and_then(|status| status.canonical_reason())
            .unwrap_or("Error");
        let meaning = if case.description.is_empty() {
            reason
        } else {
            case.description
        };
        if !response.description.is_empty() {
            response.description.push('\n');
        }
        let _ = write!(response.description, "- `{}`: {meaning}", case.code);

        let schema = json_schema!({
            "allOf": [
                { "$ref": SCHEMA_REF },
                { "properties": { "status": { "const": case.status }, "code": { "enum": codes } } }
            ]
        });
        response
            .content
            .insert(MEDIA_TYPE.into(), media_type(schema));
    }
}

pub(crate) fn media_type(json_schema: schemars::Schema) -> MediaType {
    MediaType {
        schema: Some(SchemaObject {
            json_schema,
            external_docs: None,
            example: None,
        }),
        ..Default::default()
    }
}

pub(crate) fn documented_codes(response: &aide::openapi::Response) -> Vec<String> {
    response
        .content
        .get(MEDIA_TYPE)
        .and_then(|media| media.schema.as_ref())
        .and_then(|schema| {
            schema
                .json_schema
                .as_value()
                .pointer("/allOf/1/properties/code/enum")
        })
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|code| code.as_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: Case = Case {
        status: 422,
        code: "empty_shelf",
        description: "The shelf is empty.",
    };
    const INVALID: Case = Case {
        status: 422,
        code: "validation_failed",
        description: "",
    };

    #[test]
    fn cases_with_the_same_status_share_a_response() {
        let mut operation = Operation::default();
        document(&mut operation, &[EMPTY]);
        document(&mut operation, &[INVALID]);
        document(&mut operation, &[EMPTY]);

        let responses = operation.responses.unwrap().responses;
        assert_eq!(responses.len(), 1);
        let ReferenceOr::Item(response) = &responses[0] else {
            panic!("expected an inline response");
        };
        assert_eq!(
            documented_codes(response),
            ["empty_shelf", "validation_failed"]
        );
        assert_eq!(
            response.description,
            "- `empty_shelf`: The shelf is empty.\n- `validation_failed`: Unprocessable Entity"
        );
    }

    #[test]
    fn a_status_becomes_a_code() {
        let problem = ProblemDetails::from_status(StatusCode::IM_A_TEAPOT);
        assert_eq!(problem.code, "im_a_teapot");
    }
}
