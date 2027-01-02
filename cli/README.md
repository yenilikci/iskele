# iskele-cli

Reads the tables of a PostgreSQL database and writes an API for them with [iskele](https://github.com/yenilikci/iskele). The result is ordinary Rust code in your project: list, get, create, change and delete, with validation, one error format and an OpenAPI document.

## Usage

```sh
cargo install iskele-cli
export DATABASE_URL=postgres://localhost/my_app
iskele generate --table authors --table books --guard crate::auth::CurrentUser
```

This writes `src/api/mod.rs` and one file per table, and prints the `cargo add` commands for the crates that the code needs. Then serve it:

```rust
mod api;

let pool = sqlx::PgPool::connect(&url).await?;
let router = api::router().with_state(pool);
App::new("My API", "1.0.0", router).serve().await?;
```

To add routes of your own, use `api::router().merge(my_routes)`. After a change to the tables, run the command again. It is at the top of `mod.rs`. Do not edit the generated files: the next run replaces them.

[The example](https://github.com/yenilikci/iskele/tree/main/cli/example) has a schema, the code that comes out of it, and a guard.

## What the database decides

| In the database | In the API |
|---|---|
| `varchar(200)`, `CHECK (stars BETWEEN 1 AND 5)`, `CHECK (length(title) > 0)` | validation rules, also in the document |
| any other `CHECK` | 422, with the name of the rule as the code |
| primary key, or else a unique index without `null` | the path: `/books/{id}`, or `/loans/{book_id}/{reader}` if it has two columns |
| index | a filter of the list for its first column, such as `/loans?reader=Ada` |
| unique index | 409, such as `title_taken` |
| foreign key | 422, such as `author_id_unknown`; 409 `in_use` when you delete a row that others refer to |
| default | the field is optional |
| identity, generated column, `DEFAULT now()`, also in another time zone or type | the field is read-only. Not for a time that is only based on it, such as `now() + '7 days'` or `date_trunc('day', now())` |
| enum type | a Rust enum |
| comments | descriptions in the document |

Each endpoint documents only the errors that its own columns can cause.

## What you decide

- **Which tables.** Nothing is published unless you name it with `--table`.
- **Who has access.** `--guard` puts an extractor of yours in front of every handler. It decides who gets in. Which rows they reach is up to `--owner`: without it, everyone who passes the guard can read and change all rows. Without a guard, the API is open to everyone, and the program warns you. The shortest guard is `iskele::Auth` under a name of your own:

  ```rust
  // src/auth.rs, for `--guard crate::auth::CurrentUser`
  pub type CurrentUser = iskele::Auth<User>;
  ```

  `User` implements `iskele::Authenticate`, which finds the user of a token.
- **Who owns a row.** With `--owner reviews.user_id`, a user only reaches the rows that have their own `user_id`. The row of somebody else is a 404, as if it did not exist. The server sets the column in a new row, and no client can change it. Your guard says what it is:

  ```rust
  impl crate::api::Owner<i64> for CurrentUser {
      fn owner(&self) -> i64 {
          self.0.id
      }
  }
  ```

  Once a table has an owner, every other one needs an `--owner` or a `--shared`, so that you cannot forget one. Everyone who passes the guard can read, change and delete all rows of a shared table.

  A foreign key to a table with an owner has to contain the owner, such as `FOREIGN KEY (user_id, review_id) REFERENCES reviews (user_id, id)`. Otherwise a user could refer to a row of somebody else, and the program stops. It prints the SQL that changes the key, if a key can prevent it. It only knows the owners of the tables that you name, and warns you about a key to another table.

  A request can also reach the rows of others through a foreign key. If `reviews.book_id` has `ON DELETE CASCADE`, deleting a shared book deletes the reviews of everybody. If `reviews` has an `--owner`, the API then has no `DELETE` for books, and the program says so. In the same way, `PATCH` leaves a column out if `ON UPDATE CASCADE`, `SET NULL` or `SET DEFAULT` passes its change on to rows of others, or to a row whose rules can tell of them. If the request reaches a table that you did not name, it stays, and the program warns you: nobody has said who owns those rows.
- **Which columns.** `--hide users.notes` leaves a column out. A column whose name looks like a secret, such as `password_hash` or `accessKey`, needs a `--hide` or a `--show`. The program only knows common English names, so check the others yourself. The document does not name a rule that a hidden column is part of: its code is `conflict` or `rule_broken`.

## Limits

- Tested with PostgreSQL 14, 16, 17 and 18.
- A table needs a primary key, or a unique index on columns that are never `null`. It cannot have arrays, JSON or `bytea` in it.
- A list is always in the order of the primary key, and a filter only finds equal values.
- `bytea` is Base64 in the API.
- With `--owner`, a rule that is the same for all users, such as `UNIQUE (title)`, tells a user that somebody else has the value. So does a 409 `in_use` for a shared row that the row of somebody else refers to. The program warns you about both; `UNIQUE (user_id, title)` tells nothing. There are no administrators or teams, and a row whose owner is `null` belongs to nobody.
- Not supported yet: domains, ranges, and arrays of enums or `bytea`. Leave such a column out with `--hide`.
- Views and partitioned tables are not supported.
- A `numeric` value can have at most 28 digits, because of `rust_decimal`.
- An error that a trigger raises becomes a 500. The program does not know what a trigger does, such as change the rows of another user.
- `null` in a create request means the default, if the column has one.

## License

MIT or Apache-2.0, at your choice.
