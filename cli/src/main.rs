//! Generates an [`iskele`](https://docs.rs/iskele) API from the tables of a `PostgreSQL` database.

mod check;
mod code;
mod db;
mod name;
mod owner;
mod reach;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use clap::{Args, Parser, Subcommand};
use sqlx::{Connection, PgConnection};

use crate::code::{MARK, Options};
use crate::db::{Kind, Table};

/// Columns with such a text in their name have to be hidden or shown on purpose.
/// The names are in the form of `snake`.
const SECRETS: [&str; 18] = [
    "password",
    "pass_word",
    "passwd",
    "pwd",
    "passphrase",
    "secret",
    "token",
    "hash",
    "salt",
    "credential",
    "api_key",
    "apikey",
    "access_key",
    "accesskey",
    "private_key",
    "privatekey",
    "encryption_key",
    "encryptionkey",
];

/// Generates an iskele API from the tables of a PostgreSQL database.
#[derive(Parser)]
#[command(name = "iskele", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Write the code for some tables of the database in `DATABASE_URL`.
    Generate(Generate),
}

#[derive(Args)]
struct Generate {
    /// A table to publish, with its schema if that is not `public`. Repeat it for more.
    #[arg(long = "table", value_name = "TABLE")]
    tables: Vec<String>,

    /// A column to leave out of the API.
    #[arg(long, value_name = "TABLE.COLUMN")]
    hide: Vec<String>,

    /// A column to publish although its name looks like a secret.
    #[arg(long, value_name = "TABLE.COLUMN")]
    show: Vec<String>,

    /// The column that says which user a row belongs to. Every user only reaches their own rows.
    #[arg(long, value_name = "TABLE.COLUMN", requires = "guard")]
    owner: Vec<String>,

    /// A table without an owner: every user can read, change and delete all its rows.
    #[arg(long, value_name = "TABLE")]
    shared: Vec<String>,

    /// An extractor that every handler takes first, such as `crate::auth::CurrentUser`.
    #[arg(long, value_name = "PATH", value_parser = rust_path)]
    guard: Option<String>,

    /// The folder for the code.
    #[arg(long, value_name = "FOLDER", default_value = "src/api")]
    out: PathBuf,
}

/// Errors this program reports to the user.
#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("set DATABASE_URL, for example to postgres://localhost/my_app")]
    NoUrl,
    #[error("cannot read the database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("name the tables to publish, such as `--table {first}`\nthe database has: {all}")]
    NoTables { first: String, all: String },
    #[error("the database has no tables")]
    Empty,
    #[error("the database has no ordinary table {0}")]
    NoTable(String),
    #[error(
        "{0} needs a primary key, or a unique index on columns that are never `null`; an array, JSON or `bytea` cannot be in it"
    )]
    NoKey(String),
    #[error(
        "{column} has the type {kind}, which is not supported yet; leave it out with `--hide {column}`"
    )]
    Type { column: String, kind: String },
    #[error("no column is called {0}, so `--hide`, `--show` or `--owner` does nothing")]
    NoColumn(String),
    #[error("{0} is in the primary key, so it cannot be hidden")]
    HiddenKey(String),
    #[error("{0} looks like a secret; choose `--hide {0}` or `--show {0}`")]
    Secret(String),
    #[error("no `--table {0}`, so `--shared {0}` does nothing")]
    NoShared(String),
    #[error("who can reach the rows of {0}? choose `--owner {0}.COLUMN` or `--shared {0}`")]
    NoOwner(String),
    #[error("{0} can only have one `--owner`, or a `--shared`")]
    Owners(String),
    #[error("{0} says who owns a row, so it cannot be hidden")]
    HiddenOwner(String),
    #[error(
        "{0} cannot say who owns a row; it has to be an integer, a text or a UUID, and not one that the database sets"
    )]
    OwnerType(String),
    #[error("{table} ({columns}) can refer to a row of another user; {advice}")]
    OtherOwner {
        table: String,
        columns: String,
        advice: String,
    },
    #[error(
        "{table} is shared, but ({columns}) refers to {referred}, which has an owner; hide the column, or give both tables an owner or neither"
    )]
    SharedReference {
        table: String,
        columns: String,
        referred: String,
    },
    #[error(
        "{table} and {other} have rows in common, because a table inherits from another, but not the same owner; leave out one of the two"
    )]
    CommonRows { table: String, other: String },
    #[error("{} exists, and iskele did not write it", .0.display())]
    Foreign(PathBuf),
    #[error("two tables would both be written to {}", .0.display())]
    SameFile(PathBuf),
    #[error("cannot use {}: {source}", path.display())]
    File {
        path: PathBuf,
        source: std::io::Error,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let Action::Generate(args) = Cli::parse().command;
    match generate(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn generate(args: Generate) -> Result<(), Error> {
    let url = std::env::var("DATABASE_URL").map_err(|_| Error::NoUrl)?;
    let mut db = PgConnection::connect(&url).await?;
    if args.tables.is_empty() {
        let all = db::table_names(&mut db).await?;
        return Err(match all.first() {
            Some(first) => Error::NoTables {
                first: first.clone(),
                all: all.join(", "),
            },
            None => Error::Empty,
        });
    }

    let options = Options {
        command: command(&args),
        guard: args.guard.clone(),
    };
    let links = db::links(&mut db).await?;
    let mut tables = Vec::new();
    let mut unused: BTreeSet<&String> = args.hide.iter().chain(&args.show).collect();
    unused.extend(&args.owner);
    let names: BTreeSet<&String> = args.tables.iter().collect();
    for &name in &names {
        let table = db::table(&mut db, name, &args.hide, &links).await?;
        for column in &table.columns {
            let column = format!("{name}.{}", column.name);
            unused.remove(&column);
            if looks_secret(&column) && !args.show.contains(&column) {
                return Err(Error::Secret(column));
            }
        }
        for column in &table.hidden {
            unused.remove(&format!("{name}.{column}"));
        }
        if let Some(column) = &table.hidden_required {
            println!("note: no POST for {name}, because it needs the hidden column {column}");
        }
        tables.push(table);
    }
    if let Some(column) = unused.first() {
        return Err(Error::NoColumn((*column).clone()));
    }

    let names: Vec<_> = names.into_iter().collect();
    let can_set_some = db::can_set_some(&mut db).await?;
    let (owner, shared) = (&args.owner, &args.shared);
    let mut messages = owner::assign(&mut tables, &names, owner, shared, &links, can_set_some)?;
    let reached = reach::follow(&mut tables, &links);
    if !(owner.is_empty() && shared.is_empty()) {
        messages.extend(reached);
    }
    for (table, name) in tables.iter().zip(&names) {
        if table.hidden_required.is_none() && code::inputs(table).next().is_none() {
            println!("note: no POST for {name}, because a client cannot set any of its columns");
        }
    }

    code::separate_names(&mut tables);
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    for table in &tables {
        let path = args.out.join(format!("{}.rs", name::snake(&table.name)));
        if files.iter().any(|(other, _)| *other == path) {
            return Err(Error::SameFile(path));
        }
        files.push((path, code::table(table, &options)));
    }
    let module = args.out.join("mod.rs");
    files.push((module.clone(), code::module(&tables, &options)));

    write(&args.out, &files)?;
    // The code is valid without it, only harder to read.
    let formatted = Command::new("rustfmt")
        .args(["--edition", "2024"])
        .arg(&module)
        .status();
    if !formatted.is_ok_and(|status| status.success()) {
        println!("note: rustfmt did not run, so the code is not formatted");
    }

    for (path, _) in &files {
        println!("wrote {}", path.display());
    }
    println!("\nThe code needs these crates:\n{}", crates(&tables));
    for message in messages {
        println!("\n{message}");
    }
    if options.guard.is_none() {
        println!(
            "\nwarning: without `--guard`, everyone who reaches the API can read and change these tables"
        );
    }
    Ok(())
}

fn looks_secret(column: &str) -> bool {
    let column = name::snake(column.rsplit('.').next().unwrap_or(column));
    // These are too short to look for them inside of a word, such as `footprint`.
    let short = |word: &str| word.starts_with("otp") || ["totp", "pin"].contains(&word);
    SECRETS.iter().any(|word| column.contains(word)) || column.split('_').any(short)
}

/// Writes the files, but only over files that this program wrote before.
fn write(folder: &Path, files: &[(PathBuf, String)]) -> Result<(), Error> {
    let failed = |path: &Path| {
        let path = path.to_owned();
        move |source| Error::File { path, source }
    };
    for (path, _) in files {
        if path.exists() {
            let old = std::fs::read_to_string(path).map_err(failed(path))?;
            if !old.starts_with(MARK) {
                return Err(Error::Foreign(path.clone()));
            }
        }
    }
    std::fs::create_dir_all(folder).map_err(failed(folder))?;
    for (path, code) in files {
        std::fs::write(path, code).map_err(failed(path))?;
    }
    Ok(())
}

/// The command that writes the same code again. It goes into `mod.rs`.
fn command(args: &Generate) -> String {
    let mut command = "iskele generate".to_owned();
    let mut add = |flag: &str, value: &str| {
        let plain = |c: char| c.is_ascii_alphanumeric() || "_.:/-".contains(c);
        let value = if value.chars().all(plain) {
            value.to_owned()
        } else {
            format!("'{}'", value.replace('\'', r"'\''"))
        };
        command.extend([" --", flag, " ", &value]);
    };
    for table in &args.tables {
        add("table", table);
    }
    for column in &args.hide {
        add("hide", column);
    }
    for column in &args.show {
        add("show", column);
    }
    for column in &args.owner {
        add("owner", column);
    }
    for table in &args.shared {
        add("shared", table);
    }
    if let Some(guard) = &args.guard {
        add("guard", guard);
    }
    add("out", &args.out.to_string_lossy());
    command
}

/// The `cargo add` commands for the crates that the code uses.
fn crates(tables: &[Table]) -> String {
    let mut sqlx = vec![
        "postgres",
        "runtime-tokio",
        "tls-rustls",
        "derive",
        "macros",
    ];
    let mut schemars = Vec::new();
    let mut lines = vec![
        "  cargo add iskele@0.2 validator thiserror".to_owned(),
        "  cargo add serde --features derive".to_owned(),
        "  cargo add tokio --features macros,rt-multi-thread".to_owned(),
    ];
    let uses = |wanted: fn(&Kind) -> bool| {
        tables
            .iter()
            .flat_map(|table| &table.columns)
            .any(|column| match &column.kind {
                Kind::Array(element) => wanted(element),
                kind => wanted(kind),
            })
    };
    if uses(|kind| {
        matches!(
            kind,
            Kind::Timestamptz | Kind::Timestamp | Kind::Date | Kind::Time
        )
    }) {
        sqlx.push("chrono");
        schemars.push("chrono04");
        lines.push("  cargo add chrono --features serde".to_owned());
    }
    if uses(|kind| *kind == Kind::Uuid) {
        sqlx.push("uuid");
        schemars.push("uuid1");
        lines.push("  cargo add uuid --features serde".to_owned());
    }
    if uses(|kind| *kind == Kind::Numeric) {
        sqlx.push("rust_decimal");
        schemars.push("rust_decimal1");
        lines.push("  cargo add rust_decimal".to_owned());
    }
    if uses(|kind| matches!(kind, Kind::Json | Kind::Jsonb)) {
        sqlx.push("json");
        lines.push("  cargo add serde_json".to_owned());
    }
    lines.push(match schemars.as_slice() {
        [] => "  cargo add schemars@1".to_owned(),
        features => format!("  cargo add schemars@1 --features {}", features.join(",")),
    });
    lines.push(format!("  cargo add sqlx --features {}", sqlx.join(",")));
    lines.join("\n")
}

/// The path goes into the code, so it must be nothing but a path.
fn rust_path(text: &str) -> Result<String, String> {
    let word = |word: &str| {
        word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    if text.split("::").all(word) {
        Ok(text.to_owned())
    } else {
        Err("expected a path such as crate::auth::CurrentUser".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::looks_secret;

    #[test]
    fn a_secret_is_found_in_any_spelling() {
        for name in [
            "password_hash",
            "PASSWORD",
            "passWord",
            "pwd",
            "api_key",
            "apiKey",
            "apikey",
            "APIKey",
            "private_key",
            "privateKey",
            "credentials",
            "otp_code",
            "otpCode",
            "OTPCode",
            "totp",
            "userPIN",
            "access_key",
            "encryptionKey",
        ] {
            assert!(looks_secret(&format!("users.{name}")), "{name}");
        }
        for name in [
            "has_height",
            "hasHeight",
            "isAlternative",
            "footprint",
            "shipping",
            "key",
        ] {
            assert!(!looks_secret(&format!("secrets.{name}")), "{name}");
        }
    }
}
