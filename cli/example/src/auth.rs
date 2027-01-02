//! The guard of the generated handlers.

use std::convert::Infallible;

use iskele::prelude::*;
use sqlx::PgPool;

/// `--guard crate::auth::Token` puts this in front of every handler.
pub(crate) type Token = Auth<Demo>;

pub(crate) struct Demo {
    id: i64,
}

impl Authenticate for Demo {
    type State = PgPool;
    type Error = Infallible;

    async fn authenticate(token: &str, _: &PgPool) -> Result<Option<Self>, Infallible> {
        // A real app looks for the token in the database here.
        let id = match token {
            "demo" => 1,
            "other" => 2,
            _ => return Ok(None),
        };
        Ok(Some(Self { id }))
    }
}

/// `--owner reviews.user_id` asks for this.
impl crate::api::Owner<i64> for Token {
    fn owner(&self) -> i64 {
        self.0.id
    }
}
