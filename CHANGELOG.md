# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## iskele-cli 0.5.0 - 2027-01-02

Run `iskele generate` again to get the fixes. The code for tables without `--owner` only changes by them.

### Added

- `--owner reviews.user_id`: a user only reaches their own rows, and the row of somebody else is a 404. Your guard implements the trait `Owner` in `mod.rs`. Every other table then needs an `--owner` or a `--shared`, and a foreign key to a table with an owner has to contain the owner. A `DELETE` or a field of `PATCH` that would reach the rows of others through a foreign key is left out.
- A note if a table has no `POST` because a client cannot set any of its columns.

### Fixed

- The document no longer has an error for a unique index that contains the whole key and more, such as `UNIQUE (author_id, id)`, if a client cannot set the key. It could not happen.
- A value that breaks a rule of a generated column, such as `email_lower ... GENERATED ALWAYS AS (lower(email)) STORED UNIQUE`, is a documented 409 or 422. It was a 500.
- A `PATCH` whose change a foreign key passes on, and that another row then refuses, is a documented 409 `in_use`. So is a `DELETE` that `ON DELETE SET DEFAULT` refuses. Both were a 500.
- The code compiles if two enum types need the same name in Rust, such as `a.status` and `b.status`.

## [0.2.2] - 2027-01-02

### Fixed

- The pointer of an error in a `#[serde(flatten)]` struct is `/city` instead of `/address/city`, as in the body. The README says where it is not.
- The pointer of an error deep in a type that contains itself has the names of the client. From the second level on, it had the Rust names.
- Two operations never have the same `operationId`. `/books/{id}` and `/books/id` both had `get_books_id`; the one that you add later is now `get_books_id_2`.

## iskele-cli 0.4.0 - 2027-01-02

Run `iskele generate` again to get these fixes.

### Changed

- **Breaking:** More names look like a secret, such as `apiKey`, `access_key`, `private_key`, `pwd`, `credentials`, `pin` and `otp_code`. They were published without a question, and now need a `--hide` or a `--show`. `hasHeight` no longer looks like one.
- **Breaking:** A column whose default is the current time in another time zone or type, such as `now() AT TIME ZONE 'utc'`, is read-only. A client could set it.
- **Breaking:** An error of a rule that a hidden column is part of has the code `conflict` or `rule_broken`. The name of the rule could name the column.
- **Breaking:** Two unique constraints on the same columns, or two foreign keys, have one error. The second one had a code of its own, such as `title_taken_rule`.

### Fixed

- A date or time that PostgreSQL does not have, such as the year -9999, is a 422 `invalid_value` in a body or a list, and a 404 as the key of a row. It was a 500 `database`.
- A text or an array that is too long for an index is a 422 `invalid_value`. It was a 409 that said the value is taken, or a 500.
- The code for a table such as `types` or `matches`, whose singular is a Rust keyword, compiles.

## [0.2.1] - 2026-12-27

### Added

- The cargo feature `testing` with `Contract`: a test that the errors in your document are the errors that happen.
- `show_detail` in `#[problem(...)]` shows the text of one server error to the client. The others stay in the log.

### Fixed

- The document of an app that is nested in another router says so in `servers`. Its paths looked as if they started at the root, so the docs page and generated clients called the wrong address.

## [0.2.0] - 2026-12-27

### Changed

- **Breaking:** iskele uses `schemars` 1 instead of 0.9. Set `schemars = "1"` in your project. For this it depends on a preview of `aide` 0.16, which matters only if you use `iskele::aide`.
- **Breaking:** Every endpoint lists the `500` of a crash and the `503` of the time limit. They replace the `default` response, which allowed any code, so that a typed client could not find a typo in one.
- The warning about an error that is not in the document also covers server errors.

### Fixed

- Two apps in one program have their own schemas in their documents. The first one had the schemas of both.

## iskele-cli 0.3.0 - 2026-12-27

The generated code needs iskele 0.2 and `schemars` 1.

### Added

- Tables without a primary key, if a unique index on columns that are never `null` finds a row.
- `bytea` columns, as Base64.

## [0.1.4] - 2026-12-27

### Added

- `App::openapi`, which gives you the document without a server.
- A debug build logs a warning when an endpoint answers with a 4xx that is not in its document.

### Fixed

- The errors of a body that is a list, such as `Json<Vec<T>>`, point to the item: `/0/title` instead of `/_tmp_validator/0/title`.
- An error in a map or a set points to the whole of it. It had the position of the entry, which says nothing about the body.

## iskele-cli 0.2.1 - 2026-12-27

### Fixed

- A constraint that PostgreSQL 18 does not enforce (`NOT ENFORCED`) no longer becomes a documented error or a validation rule.

## iskele-cli 0.2.0 - 2026-12-27

### Added

- Tables whose primary key has several columns.
- Filters in lists, such as `/loans?reader=Ada`, for every column that comes first in an index.

## [0.1.3] - 2026-12-27

### Fixed

- `Json` no longer accepts an array for a struct inside of the body either. The exceptions are `#[serde(flatten)]`, untagged and tagged enums.

## [0.1.2] - 2026-12-27

### Added

- `Auth`, an extractor for the user of a bearer token, and `Authenticate`, which finds that user. The document says which endpoints need a token.
- `Problem` for `Infallible`.

## [0.1.1] - 2026-12-27

### Fixed

- `Json` no longer accepts an array for a struct, such as `["A title", 12]`. It filled the fields by position, although the document asks for an object. An array for a struct inside of the body is still accepted.

## iskele-cli 0.1.0 - 2026-12-27

### Added

- `iskele-cli`, which generates an API from the tables of a PostgreSQL database.

## [0.1.0] - 2026-12-27

### Added

- `Router`, `get`, `post`, `put`, `patch` and `delete`, which only take handlers that document all their responses.
- `Json`, `Query` and `Path`, which document how they fail. `Json` and `Query` need validation rules.
- `#[derive(Problem)]` for handler errors.
- `App` with a docs page, a health check, one error format, request ids, a time limit and a graceful shutdown.
