use std::sync::Arc;

use iskele::aide::openapi::{Operation, Response, SecurityScheme};
use iskele::aide::{OperationInput, generate::GenContext};
use iskele::axum::extract::FromRequestParts;
use iskele::axum::http::{header, request::Parts};
use iskele::prelude::*;
use tokio::sync::Mutex;

/// How many books fit on the shelf.
const SHELF: usize = 100;

pub(crate) fn app() -> App {
    let books = Router::new()
        .route("/books", get(list_books).post(create_book))
        .route("/books/{id}", get(show_book).delete(delete_book))
        .with_state(Store::default());

    App::new("Books API", "1.0.0", books).with_openapi(|api| {
        api.description("A shelf of books.").security_scheme(
            "token",
            SecurityScheme::Http {
                scheme: "bearer".to_owned(),
                bearer_format: None,
                description: None,
                extensions: Default::default(),
            },
        )
    })
}

type Store = Arc<Mutex<Shelf>>;

#[derive(Default)]
struct Shelf {
    next_id: u64,
    books: Vec<Book>,
}

#[derive(Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Book {
    id: u64,
    title: String,
    page_count: u32,
}

#[derive(Deserialize, JsonSchema, Validate)]
#[serde(rename_all = "camelCase")]
struct NewBook {
    #[validate(length(min = 1, max = 200))]
    title: String,
    #[validate(range(min = 1, max = 10_000))]
    page_count: u32,
}

#[derive(Deserialize, JsonSchema, Validate)]
struct Page {
    /// How many books to return at most.
    #[validate(range(min = 1, max = 100))]
    limit: Option<usize>,
}

// One error type for each way to fail: the document is as exact as these types.

#[derive(Debug, thiserror::Error, Problem)]
enum CreateError {
    /// Another book has this title.
    #[error("the title {0:?} is taken")]
    #[problem(status = 409, code = "title_taken")]
    TitleTaken(String),
    /// The shelf has no room for another book.
    #[error("the shelf holds {SHELF} books at most")]
    #[problem(status = 422, code = "shelf_full")]
    ShelfFull,
}

#[derive(Debug, thiserror::Error, Problem)]
enum LookupError {
    /// No book has this id.
    #[error("book {0} does not exist")]
    #[problem(status = 404, code = "book_not_found")]
    NotFound(u64),
}

async fn list_books(State(store): State<Store>, Query(page): Query<Page>) -> Json<Vec<Book>> {
    let shelf = store.lock().await;
    let limit = page.limit.unwrap_or(20);
    Json(shelf.books.iter().take(limit).cloned().collect())
}

async fn create_book(
    _: CurrentUser,
    State(store): State<Store>,
    Json(new): Json<NewBook>,
) -> Result<Created<Book>, CreateError> {
    let mut shelf = store.lock().await;
    if shelf.books.iter().any(|book| book.title == new.title) {
        return Err(CreateError::TitleTaken(new.title));
    }
    if shelf.books.len() == SHELF {
        return Err(CreateError::ShelfFull);
    }
    shelf.next_id += 1;
    let book = Book {
        id: shelf.next_id,
        title: new.title,
        page_count: new.page_count,
    };
    shelf.books.push(book.clone());
    Ok(Created(book))
}

async fn show_book(
    State(store): State<Store>,
    Path(id): Path<u64>,
) -> Result<Json<Book>, LookupError> {
    let shelf = store.lock().await;
    let book = shelf.books.iter().find(|book| book.id == id);
    book.cloned().map(Json).ok_or(LookupError::NotFound(id))
}

async fn delete_book(
    _: CurrentUser,
    State(store): State<Store>,
    Path(id): Path<u64>,
) -> Result<NoContent, LookupError> {
    let mut shelf = store.lock().await;
    let index = shelf.books.iter().position(|book| book.id == id);
    shelf.books.remove(index.ok_or(LookupError::NotFound(id))?);
    Ok(NoContent)
}

/// An extractor of your own: a handler that takes it needs a token, and its
/// document says so.
struct CurrentUser;

#[derive(Debug, thiserror::Error, Problem)]
enum AuthError {
    /// The token is missing or wrong.
    #[error("send the header `authorization: Bearer demo`")]
    #[problem(status = 401, code = "unauthorized")]
    Unauthorized,
}

impl<S: Sync> FromRequestParts<S> for CurrentUser {
    type Rejection = AuthError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, AuthError> {
        // A real app checks a session or a signed token here.
        match parts.headers.get(header::AUTHORIZATION) {
            Some(token) if token == "Bearer demo" => Ok(Self),
            _ => Err(AuthError::Unauthorized),
        }
    }
}

impl OperationInput for CurrentUser {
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
