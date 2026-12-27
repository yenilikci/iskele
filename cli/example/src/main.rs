//! A library API. `iskele generate` wrote the code in `api` from `schema.sql`.

mod api;
mod auth;
#[cfg(test)]
mod tests;

use iskele::prelude::*;
use sqlx::PgPool;

fn app(pool: PgPool) -> App {
    let router = api::router().with_state(pool);
    App::new("Library API", "1.0.0", router).with_openapi(auth::describe)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
    app(pool).serve().await?;
    Ok(())
}
