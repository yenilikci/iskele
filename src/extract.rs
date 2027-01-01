//! Extractors that validate their input and document how they fail.

use std::collections::BTreeMap;

use aide::generate::GenContext;
use aide::openapi::{
    self, Operation, Parameter, ParameterData, ParameterSchemaOrContent, PathStyle, ReferenceOr,
    SchemaObject,
};
use aide::operation::{OperationInput, OperationOutput};
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use validator::{Validate, ValidationError, ValidationErrors, ValidationErrorsKind};

use crate::problem::{Case, FieldError, ProblemDetails, document};
use crate::strict::Strict;

const VALIDATION: Case = Case {
    status: 422,
    code: "validation_failed",
    description: "A field breaks a validation rule. `errors` lists them.",
};
const BODY: &[Case] = &[
    Case {
        status: 400,
        code: "malformed_body",
        description: "The body is not valid JSON.",
    },
    Case {
        status: 413,
        code: "body_too_large",
        description: "The body is over the size limit.",
    },
    Case {
        status: 415,
        code: "unsupported_media_type",
        description: "The `content-type` is not `application/json`.",
    },
    Case {
        status: 422,
        code: "invalid_body",
        description: "A field is missing or has the wrong type.",
    },
    VALIDATION,
];
const QUERY: &[Case] = &[
    Case {
        status: 400,
        code: "invalid_query",
        description: "A query parameter is missing or has the wrong type.",
    },
    VALIDATION,
];
const PATH: &[Case] = &[Case {
    status: 400,
    code: "invalid_path",
    description: "A path parameter has the wrong type.",
}];

/// A JSON body, as an extractor and as a response.
///
/// As an extractor it runs the rules of [`Validate`]. A type without rules
/// does not compile as input, so validation cannot be forgotten:
///
/// ```compile_fail,E0277
/// use iskele::prelude::*;
///
/// #[derive(Deserialize, JsonSchema)] // no `Validate`
/// struct NewBook {
///     title: String,
/// }
///
/// async fn create(Json(book): Json<NewBook>) -> String {
///     book.title
/// }
///
/// let router: Router = Router::new().route("/books", post(create));
/// ```
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::exhaustive_structs, reason = "handlers destructure it")]
pub struct Json<T>(pub T);

impl<T, S> FromRequest<S> for Json<T>
where
    T: DeserializeOwned + JsonSchema + Validate,
    S: Send + Sync,
{
    type Rejection = ProblemDetails;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let axum::Json(Strict(value)) = axum::Json::<Strict<T>>::from_request(request, state)
            .await
            .map_err(|rejection| reject(BODY, rejection.status(), rejection.body_text()))?;
        validate(&value)?;
        Ok(Self(value))
    }
}

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        axum::Json(self.0).into_response()
    }
}

impl<T: JsonSchema + Validate> OperationInput for Json<T> {
    fn operation_input(ctx: &mut GenContext, operation: &mut Operation) {
        axum::Json::<T>::operation_input(ctx, operation);
    }

    fn inferred_early_responses(
        _: &mut GenContext,
        operation: &mut Operation,
    ) -> Vec<(Option<openapi::StatusCode>, openapi::Response)> {
        document(operation, BODY);
        Vec::new()
    }
}

impl<T: JsonSchema> OperationOutput for Json<T> {
    type Inner = T;

    fn operation_response(
        ctx: &mut GenContext,
        operation: &mut Operation,
    ) -> Option<openapi::Response> {
        axum::Json::<T>::operation_response(ctx, operation)
    }

    fn inferred_responses(
        ctx: &mut GenContext,
        operation: &mut Operation,
    ) -> Vec<(Option<openapi::StatusCode>, openapi::Response)> {
        Self::operation_response(ctx, operation)
            .map(|response| (Some(openapi::StatusCode::Code(200)), response))
            .into_iter()
            .collect()
    }
}

/// A `201 Created` response with a JSON body.
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::exhaustive_structs, reason = "handlers construct it")]
pub struct Created<T>(pub T);

impl<T: Serialize> IntoResponse for Created<T> {
    fn into_response(self) -> Response {
        (StatusCode::CREATED, axum::Json(self.0)).into_response()
    }
}

impl<T: JsonSchema> OperationOutput for Created<T> {
    type Inner = T;

    fn operation_response(
        ctx: &mut GenContext,
        operation: &mut Operation,
    ) -> Option<openapi::Response> {
        axum::Json::<T>::operation_response(ctx, operation)
    }

    fn inferred_responses(
        ctx: &mut GenContext,
        operation: &mut Operation,
    ) -> Vec<(Option<openapi::StatusCode>, openapi::Response)> {
        Self::operation_response(ctx, operation)
            .map(|response| (Some(openapi::StatusCode::Code(201)), response))
            .into_iter()
            .collect()
    }
}

/// Query parameters. Like [`Json`], it runs the rules of [`Validate`].
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::exhaustive_structs, reason = "handlers destructure it")]
pub struct Query<T>(pub T);

impl<T, S> FromRequestParts<S> for Query<T>
where
    T: DeserializeOwned + JsonSchema + Validate,
    S: Send + Sync,
{
    type Rejection = ProblemDetails;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let axum::extract::Query(value) =
            axum::extract::Query::<T>::from_request_parts(parts, state)
                .await
                .map_err(|rejection| reject(QUERY, rejection.status(), rejection.body_text()))?;
        validate(&value)?;
        Ok(Self(value))
    }
}

impl<T: JsonSchema + Validate> OperationInput for Query<T> {
    fn operation_input(ctx: &mut GenContext, operation: &mut Operation) {
        axum::extract::Query::<T>::operation_input(ctx, operation);
    }

    fn inferred_early_responses(
        _: &mut GenContext,
        operation: &mut Operation,
    ) -> Vec<(Option<openapi::StatusCode>, openapi::Response)> {
        document(operation, QUERY);
        Vec::new()
    }
}

/// Path parameters: one value, a tuple, or a struct with the parameter names.
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::exhaustive_structs, reason = "handlers destructure it")]
pub struct Path<T>(pub T);

impl<T, S> FromRequestParts<S> for Path<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ProblemDetails;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let axum::extract::Path(value) = axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map_err(|rejection| reject(PATH, rejection.status(), rejection.body_text()))?;
        Ok(Self(value))
    }
}

impl<T: JsonSchema> OperationInput for Path<T> {
    fn operation_input(ctx: &mut GenContext, operation: &mut Operation) {
        let schema = ctx.schema.subschema_for::<T>();
        let resolved = ctx.resolve_schema(&schema);
        if resolved.get("properties").is_some() {
            axum::extract::Path::<T>::operation_input(ctx, operation);
            return;
        }

        // A value or a tuple has no names here. `Router` takes them from the route.
        let tuple = resolved
            .get("prefixItems")
            .or_else(|| resolved.get("items"))
            .and_then(Value::as_array);
        let schemas = match tuple {
            Some(items) => items
                .iter()
                .filter_map(|item| item.clone().try_into().ok())
                .collect(),
            None => vec![schema],
        };
        for (index, schema) in schemas.into_iter().enumerate() {
            operation
                .parameters
                .push(path_parameter(unnamed(index), schema));
        }
    }

    fn inferred_early_responses(
        _: &mut GenContext,
        operation: &mut Operation,
    ) -> Vec<(Option<openapi::StatusCode>, openapi::Response)> {
        document(operation, PATH);
        Vec::new()
    }
}

/// The name a path parameter has until its route is known. No route can contain it.
pub(crate) fn unnamed(index: usize) -> String {
    format!("{{{index}}}")
}

pub(crate) fn path_parameter(
    name: String,
    json_schema: schemars::Schema,
) -> ReferenceOr<Parameter> {
    ReferenceOr::Item(Parameter::Path {
        parameter_data: ParameterData {
            name,
            description: None,
            required: true,
            deprecated: None,
            format: ParameterSchemaOrContent::Schema(SchemaObject {
                json_schema,
                external_docs: None,
                example: None,
            }),
            example: None,
            examples: Default::default(),
            explode: None,
            extensions: Default::default(),
        },
        style: PathStyle::Simple,
    })
}

/// Turns a rejection of axum into the case with its status.
fn reject(cases: &[Case], status: StatusCode, detail: String) -> ProblemDetails {
    if let Some(case) = cases.iter().find(|case| case.status == status.as_u16()) {
        ProblemDetails::new(status, case.code).detail(detail)
    } else {
        tracing::error!(%status, detail, "an extractor failed");
        ProblemDetails::from_status(status)
    }
}

fn validate<T: Validate + JsonSchema>(value: &T) -> Result<(), ProblemDetails> {
    let Err(errors) = value.validate() else {
        return Ok(());
    };
    let schema = SchemaSettings::draft07()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T>();
    let mut fields = Vec::new();
    let root = schema.as_value();
    collect(&errors, root, root, "", &mut fields);
    fields.sort_by(|a, b| (&a.pointer, &a.code).cmp(&(&b.pointer, &b.code)));

    let mut problem = ProblemDetails::new(StatusCode::UNPROCESSABLE_ENTITY, VALIDATION.code)
        .detail("the request breaks a validation rule");
    problem.errors = fields;
    Err(problem)
}

fn collect(
    errors: &ValidationErrors,
    root: &Value,
    schema: &Value,
    at: &str,
    fields: &mut Vec<FieldError>,
) {
    let schema = resolve(root, schema);
    for (field, kind) in errors.errors() {
        // `__all__` holds the rules of the struct itself, and `_tmp_validator`
        // the items of a list that is not in a field.
        let own = matches!(field.as_ref(), "__all__" | "_tmp_validator");
        let (at, schema) = if own || is_flat(field, kind, root, schema) {
            (at.to_owned(), schema)
        } else {
            let (name, schema) = property(schema, field).unwrap_or((field, &Value::Null));
            let name = name.replace('~', "~0").replace('/', "~1");
            (format!("{at}/{name}"), resolve(root, schema))
        };
        match kind {
            ValidationErrorsKind::Struct(inner) => collect(inner, root, schema, &at, fields),
            // In a map or a set the index is not the place in the body, so the
            // error points to the whole of it.
            ValidationErrorsKind::List(items)
                if schema["additionalProperties"] != Value::Null
                    || schema["uniqueItems"] == true =>
            {
                let mut inner = Vec::new();
                for errors in items.values() {
                    collect(errors, root, &Value::Null, "", &mut inner);
                }
                for mut field in inner {
                    field.pointer.clone_from(&at);
                    if !fields.contains(&field) {
                        fields.push(field);
                    }
                }
            }
            ValidationErrorsKind::List(items) => {
                for (index, inner) in items {
                    collect(
                        inner,
                        root,
                        &schema["items"],
                        &format!("{at}/{index}"),
                        fields,
                    );
                }
            }
            ValidationErrorsKind::Field(errors) => {
                fields.extend(errors.iter().map(|error| field_error(&at, error)));
            }
        }
    }
}

/// Follows a schema to the one that describes the value: a type that contains
/// itself is a `$ref`, which is in an `anyOf` if it is optional.
fn resolve<'a>(root: &'a Value, mut schema: &'a Value) -> &'a Value {
    // An enum can refer to itself, so this must not go on forever.
    for _ in 0..8 {
        let target = schema["$ref"].as_str().or_else(|| {
            let parts = schema["anyOf"].as_array().or(schema["allOf"].as_array())?;
            parts.iter().find_map(|part| part["$ref"].as_str())
        });
        let Some(next) = target.and_then(|target| root.pointer(target.strip_prefix('#')?)) else {
            break;
        };
        schema = next;
    }
    schema
}

/// Whether the fields of a struct are next to those of the struct around it,
/// as `#[serde(flatten)]` puts them.
///
/// The schema does not say so. If the fields could also be those of a renamed
/// struct, the answer is no: a name that the client does not know is better
/// than the name of another field.
fn is_flat(field: &str, kind: &ValidationErrorsKind, root: &Value, schema: &Value) -> bool {
    let ValidationErrorsKind::Struct(inner) = kind else {
        return false;
    };
    // A flat struct can have a field with its own name, which is then a plain value.
    let holds_fields = |schema: &Value| match &resolve(root, schema)["type"] {
        Value::String(name) => name == "object",
        Value::Array(names) => names.iter().any(|name| name == "object"),
        _ => true,
    };
    if property(schema, field).is_some_and(|(_, schema)| holds_fields(schema)) {
        return false;
    }
    let mut names = Vec::new();
    names_in(inner, schema, &mut names);
    let has_all = |other: &Value| {
        let other = resolve(root, other);
        names.iter().all(|name| property(other, name).is_some())
    };
    let mut others = schema["properties"].as_object().into_iter().flatten();
    !names.is_empty() && !others.any(|(_, other)| has_all(other))
}

/// Collects the fields with an error that `schema` has itself.
fn names_in<'a>(errors: &'a ValidationErrors, schema: &Value, names: &mut Vec<&'a str>) {
    for (field, kind) in errors.errors() {
        if property(schema, field).is_some() {
            names.push(field);
        } else if let ValidationErrorsKind::Struct(inner) = kind {
            names_in(inner, schema, names);
        }
    }
}

/// Finds the name that the client used for a Rust field, and its schema.
///
/// `validator` reports Rust names, but `#[serde(rename_all)]` changes them.
// shortcut: compares names without case and separators, so a one-off
// `#[serde(rename)]` to another word is not found. Drop this when `validator`
// reports the serde name.
fn property<'a>(schema: &'a Value, field: &str) -> Option<(&'a str, &'a Value)> {
    let field = field.trim_start_matches("r#");
    let plain = |name: &str| {
        name.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect::<String>()
    };
    let properties = schema["properties"].as_object()?;
    properties
        .get_key_value(field)
        .or_else(|| {
            properties
                .iter()
                .find(|(name, _)| plain(name) == plain(field))
        })
        .map(|(name, schema)| (name.as_str(), schema))
}

fn field_error(pointer: &str, error: &ValidationError) -> FieldError {
    // The other params hold what the client sent, such as a password.
    const LIMITS: [&str; 5] = ["min", "max", "equal", "exclusive_min", "exclusive_max"];
    FieldError {
        pointer: pointer.to_owned(),
        code: error.code.clone(),
        detail: error.message.as_deref().map(str::to_owned),
        params: error
            .params
            .iter()
            .filter(|(name, _)| LIMITS.contains(&name.as_ref()))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect::<BTreeMap<_, _>>(),
    }
}
