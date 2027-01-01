//! The application: a router, its document and the defaults around them.

use std::collections::HashSet;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use aide::axum::ApiRouter;
use aide::generate::in_context;
use aide::openapi::{
    Info, OpenApi, Operation, Parameter, ReferenceOr, SchemaObject, SecurityScheme, Server,
};
use aide::scalar::Scalar;
use aide::transform::TransformOpenApi;
use axum::extract::{OriginalUri, Request};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse};
use schemars::generate::SchemaSettings;
use schemars::json_schema;
use serde_json::Value;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::request_id::{
    MakeRequestUuid, PropagateRequestIdLayer, RequestId, SetRequestIdLayer,
};
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;

use crate::auth::BEARER;
use crate::extract::{path_parameter, unnamed};
use crate::normalize::normalize;
use crate::problem::{Case, Failures, ProblemDetails, document, documented};
use crate::route::Router;

/// An API that is ready to serve.
///
/// Around the routes it adds:
///
/// - `/openapi.json`, and `/docs` to read it
/// - `/health`, which answers `ok`
/// - one format for all errors, see [`ProblemDetails`]
/// - an `x-request-id` on every response, in every error and in the log
/// - a time limit, and a `500` instead of a closed connection on a panic
#[must_use]
#[derive(Debug)]
pub struct App {
    router: axum::Router,
    api: OpenApi,
    docs: bool,
    timeout: Duration,
}

impl App {
    /// Creates an app from its title, its version and its routes.
    pub fn new(title: &str, version: &str, router: Router) -> Self {
        let mut api = OpenApi {
            info: Info {
                title: title.to_owned(),
                version: version.to_owned(),
                ..Default::default()
            },
            ..Default::default()
        };
        let router = finish(router.0, &mut api);
        complete(&mut api);
        Self {
            router,
            api,
            docs: true,
            timeout: Duration::from_secs(30),
        }
    }

    /// Edits the document, for example to add a description or a security scheme.
    pub fn with_openapi(
        mut self,
        edit: impl FnOnce(TransformOpenApi<'_>) -> TransformOpenApi<'_>,
    ) -> Self {
        let _ = edit(TransformOpenApi::new(&mut self.api));
        self
    }

    /// The document, for example to write it to a file without starting a server.
    #[must_use]
    pub const fn openapi(&self) -> &OpenApi {
        &self.api
    }

    /// Leaves out `/openapi.json` and `/docs`.
    pub fn no_docs(mut self) -> Self {
        self.docs = false;
        self
    }

    /// Sets how long a handler may take before the client gets a `503`.
    /// The default is 30 seconds.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Turns the app into a plain [`axum::Router`], for tests or to nest it in
    /// an existing axum project.
    ///
    /// # Panics
    ///
    /// Panics if a route of yours is `/health`, `/docs` or `/openapi.json`.
    pub fn into_router(self) -> axum::Router {
        use axum::routing::get;

        // Only while you develop: later nobody would act on the warning.
        let listed = if cfg!(debug_assertions) {
            documented(&self.api)
        } else {
            Failures::new()
        };
        let listed = Arc::new(listed);
        let mut router = self.router.route("/health", get(|| async { "ok" }));
        if self.docs {
            // The relative URL also works when the app is nested under a path.
            let page = Scalar::new("openapi.json")
                .with_title(&self.api.info.title)
                .html();
            let page = axum::body::Bytes::from(page);
            let api = Arc::new(self.api);
            router = router
                .route("/docs", get(move || async move { Html(page) }))
                .route(
                    "/openapi.json",
                    get(move |OriginalUri(uri): OriginalUri| async move {
                        match uri.path().strip_suffix("/openapi.json") {
                            // Nested in another router: the paths start there.
                            Some(base) if !base.is_empty() => {
                                let mut api = OpenApi::clone(&api);
                                api.servers = vec![Server {
                                    url: base.to_owned(),
                                    ..Server::default()
                                }];
                                axum::Json(api).into_response()
                            }
                            _ => axum::Json(&*api).into_response(),
                        }
                    }),
                );
        }

        // The last layer sees the request first.
        router
            .layer(TimeoutLayer::with_status_code(
                StatusCode::SERVICE_UNAVAILABLE,
                self.timeout,
            ))
            .layer(CatchPanicLayer::new())
            .layer(axum::middleware::from_fn_with_state(listed, normalize))
            .layer(
                TraceLayer::new_for_http()
                    .make_span_with(span)
                    .on_response(DefaultOnResponse::new().level(Level::INFO)),
            )
            .layer(PropagateRequestIdLayer::x_request_id())
            .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
    }

    /// Serves the app until the process gets Ctrl-C or `SIGTERM`, then
    /// finishes the open requests.
    ///
    /// It listens on `HOST` and `PORT`, by default `127.0.0.1` and `3000`. In a
    /// container, set `HOST=0.0.0.0`. It writes logs to the standard output
    /// unless you have set up `tracing` yourself; `RUST_LOG` sets their level.
    ///
    /// # Errors
    ///
    /// Returns an error if `PORT` is not a port number or the address is not free.
    pub async fn serve(self) -> io::Result<()> {
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
        // It fails if the program has its own subscriber, which is fine.
        let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();

        let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());
        let port = match std::env::var("PORT") {
            Ok(port) => port.parse::<u16>().map_err(|_| {
                let message = format!("PORT is not a port number: {port:?}");
                io::Error::new(io::ErrorKind::InvalidInput, message)
            })?,
            Err(_) => 3000,
        };

        let docs = self.docs;
        let listener = tokio::net::TcpListener::bind((host, port)).await?;
        let address = listener.local_addr()?;
        tracing::info!("listening on http://{address}");
        if docs {
            tracing::info!("read the docs at http://{address}/docs");
        }
        axum::serve(listener, self.into_router())
            .with_graceful_shutdown(shutdown())
            .await
    }
}

/// The query string is not logged: it can hold secrets.
fn span(request: &Request) -> tracing::Span {
    let request_id = request
        .extensions()
        .get::<RequestId>()
        .and_then(|id| id.header_value().to_str().ok())
        .unwrap_or_default();
    tracing::info_span!(
        "request",
        method = %request.method(),
        path = request.uri().path(),
        request_id,
    )
}

async fn shutdown() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    tracing::info!("shutting down");
}

/// Moves the routes and their schemas into the document.
///
/// `aide` gives the schemas of the whole thread to the first app. This one
/// takes only its own, and leaves the others for the apps that come later.
fn finish(router: ApiRouter, api: &mut OpenApi) -> axum::Router {
    let generator = in_context(|context| context.schema.clone());
    let router = router.finish_api(api);

    let mut open = Vec::new();
    if let Ok(paths) = serde_json::to_value(&api.paths) {
        references(&paths, &mut open);
    }
    let Some(components) = &mut api.components else {
        return router;
    };
    let mut used = HashSet::new();
    while let Some(name) = open.pop() {
        if let Some(schema) = components.schemas.get(&name)
            && used.insert(name)
        {
            references(schema.json_schema.as_value(), &mut open);
        }
    }
    let all = components.schemas.len();
    components.schemas.retain(|name, _| used.contains(name));
    if components.schemas.len() < all {
        in_context(|context| context.schema = generator);
    }
    router
}

/// Collects the names of the schemas that a part of the document refers to.
fn references(value: &Value, names: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            if let Some(Value::String(target)) = fields.get("$ref")
                && let Some(name) = target.strip_prefix("#/components/schemas/")
            {
                names.push(name.to_owned());
            }
            fields.values().for_each(|value| references(value, names));
        }
        Value::Array(items) => items.iter().for_each(|value| references(value, names)),
        _ => {}
    }
}

/// What the layers of the app can do to every endpoint.
pub(crate) const OWN: [Case; 2] = [
    Case {
        status: 500,
        code: "internal_server_error",
        description: "The server crashed.",
    },
    Case {
        status: 503,
        code: "service_unavailable",
        description: "The time limit is over.",
    },
];

/// Adds what a handler cannot know: its route and the errors of the app itself.
fn complete(api: &mut OpenApi) {
    let problem = SchemaSettings::draft07()
        .with(|settings| {
            settings.inline_subschemas = true;
            settings.meta_schema = None;
        })
        .into_generator()
        .into_root_schema_for::<ProblemDetails>();
    api.components
        .get_or_insert_with(Default::default)
        .schemas
        .insert(
            "ProblemDetails".to_owned(),
            SchemaObject {
                json_schema: problem,
                external_docs: None,
                example: None,
            },
        );

    let Some(paths) = &mut api.paths else {
        return;
    };
    // axum writes a wildcard as `{*name}`, OpenAPI has no such thing.
    paths.paths = std::mem::take(&mut paths.paths)
        .into_iter()
        .map(|(path, item)| (path.replace("{*", "{"), item))
        .collect();

    let mut needs_token = false;
    let mut used = HashSet::new();
    for (path, item) in &mut paths.paths {
        let ReferenceOr::Item(item) = item else {
            continue;
        };
        let operations = [
            ("delete", &mut item.delete),
            ("get", &mut item.get),
            ("patch", &mut item.patch),
            ("post", &mut item.post),
            ("put", &mut item.put),
        ];
        for (method, operation) in operations {
            let Some(operation) = operation else {
                continue;
            };
            // `/books/{id}` and `/books/id` have the same words.
            let words = operation_id(method, path);
            let mut id = words.clone();
            let mut count = 1;
            while !used.insert(id.clone()) {
                count += 1;
                id = format!("{words}_{count}");
            }
            operation.operation_id = Some(id);
            needs_token |= operation.security.iter().any(|s| s.contains_key(BEARER));
            name_path_parameters(operation, path);
            document(operation, &OWN);
        }
    }
    if needs_token {
        let scheme = SecurityScheme::Http {
            scheme: BEARER.to_owned(),
            bearer_format: None,
            description: None,
            extensions: Default::default(),
        };
        api.components
            .get_or_insert_with(Default::default)
            .security_schemes
            .insert(BEARER.to_owned(), ReferenceOr::Item(scheme));
    }
}

/// `get` and `/books/{id}` become `get_books_id`.
fn operation_id(method: &str, path: &str) -> String {
    let words = path
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty());
    std::iter::once(method)
        .chain(words)
        .collect::<Vec<_>>()
        .join("_")
}

/// Names the parameters of `Path<u64>` and `Path<(u64, u64)>` after the route,
/// and adds the ones that the handler does not read.
fn name_path_parameters(operation: &mut Operation, path: &str) {
    let names = path
        .split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}').map(|(name, _)| name));
    for (index, name) in names.enumerate() {
        let unnamed = unnamed(index);
        let mut found = false;
        for parameter in &mut operation.parameters {
            if let ReferenceOr::Item(Parameter::Path { parameter_data, .. }) = parameter {
                if parameter_data.name == unnamed {
                    name.clone_into(&mut parameter_data.name);
                }
                found |= parameter_data.name == name;
            }
        }
        if !found {
            let schema = json_schema!({ "type": "string" });
            operation
                .parameters
                .push(path_parameter(name.to_owned(), schema));
        }
    }
}
