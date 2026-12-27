# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
