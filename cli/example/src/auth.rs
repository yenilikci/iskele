//! The guard of the generated handlers.

use std::convert::Infallible;

use iskele::prelude::*;
use sqlx::PgPool;

/// `--guard crate::auth::Token` puts this in front of every handler.
pub(crate) type Token = Auth<Demo>;

pub(crate) struct Demo;

impl Authenticate for Demo {
    type State = PgPool;
    type Error = Infallible;

    async fn authenticate(token: &str, _: &PgPool) -> Result<Option<Self>, Infallible> {
        // A real app looks for the token in the database here.
        Ok((token == "demo").then_some(Self))
    }
}
