//! Runs the program against a database that has the tables of `example/schema.sql`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::{fs, io};

/// Runs `iskele generate` in an empty folder.
fn generate(test: &str, args: &str) -> io::Result<(PathBuf, Output)> {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder)?;
    let output = run(&folder, args)?;
    Ok((folder, output))
}

fn run(folder: &Path, args: &str) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_iskele"))
        .arg("generate")
        .args(args.split_whitespace())
        .current_dir(folder)
        .output()
}

/// The text of the error that the program must end with.
fn error(output: &Output) -> String {
    assert!(!output.status.success());
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn the_example_is_what_the_program_writes() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("example/src/api");
    let module = fs::read_to_string(example.join("mod.rs")).unwrap();
    let command = module
        .lines()
        .find_map(|line| line.strip_prefix("//! iskele generate "))
        .unwrap();
    let (folder, output) = generate("example", command).unwrap();
    assert!(output.status.success(), "{}", error(&output));

    for name in [
        "mod", "authors", "books", "covers", "loans", "photos", "reviews",
    ] {
        let file = &format!("{name}.rs");
        let written = fs::read_to_string(folder.join("src/api").join(file)).unwrap();
        let committed = fs::read_to_string(example.join(file)).unwrap();
        assert_eq!(written, committed, "run the command in mod.rs again");
    }
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn the_user_decides_what_is_published() {
    let (folder, output) = generate("nothing", "").unwrap();
    assert!(error(&output).contains("authors, books, covers, loans"));

    let secret = error(&run(&folder, "--table authors").unwrap());
    assert!(secret.contains("--hide authors.password_hash"), "{secret}");
    assert!(!folder.join("src").exists());

    let typo = "--table authors --hide authors.password_hash --hide authors.nickname";
    assert!(error(&run(&folder, typo).unwrap()).contains("authors.nickname"));
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn a_file_of_the_user_is_not_overwritten() {
    let (folder, output) = generate("foreign", "--table books").unwrap();
    assert!(output.status.success(), "{}", error(&output));

    let file = folder.join("src/api/books.rs");
    fs::write(&file, "// mine").unwrap();
    assert!(error(&run(&folder, "--table books").unwrap()).contains("did not write it"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "// mine");
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn a_constraint_that_is_not_enforced_is_no_error() {
    let version = psql("SHOW server_version_num").unwrap();
    if version.parse::<u32>().unwrap() < 180_000 {
        return; // PostgreSQL 18 is the first version with such constraints.
    }
    psql(
        "DROP SCHEMA IF EXISTS loose CASCADE;
        CREATE SCHEMA loose;
        CREATE TABLE loose.parents (id int PRIMARY KEY);
        CREATE TABLE loose.children (
            id int PRIMARY KEY,
            parent_id int REFERENCES loose.parents NOT ENFORCED,
            size int CHECK (size > 0) NOT ENFORCED,
            name text CHECK (name <> 'x') NOT ENFORCED
        );",
    )
    .unwrap();
    let tables = "--table loose.parents --table loose.children";
    let (folder, output) = generate("loose", tables).unwrap();
    assert!(output.status.success(), "{}", error(&output));

    let read = |file| fs::read_to_string(folder.join("src/api").join(file)).unwrap();
    assert!(!read("parents.rs").contains("in_use"));
    let children = read("children.rs");
    for rule in ["_fkey", "_check", "range(min = 1))"] {
        assert!(!children.contains(rule), "{rule}");
    }
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn a_value_that_postgresql_refuses_is_no_server_error() {
    psql(
        "DROP SCHEMA IF EXISTS times CASCADE;
        CREATE SCHEMA times;
        CREATE TABLE times.days (
            day date PRIMARY KEY,
            opens time NOT NULL,
            seen timestamp NOT NULL DEFAULT (now() AT TIME ZONE 'utc')
        );",
    )
    .unwrap();
    let (folder, output) = generate("times", "--table times.days").unwrap();
    assert!(output.status.success(), "{}", error(&output));

    let days = fs::read_to_string(folder.join("src/api/days.rs")).unwrap();
    for name in ["ListDayError", "CreateDayError", "UpdateDayError"] {
        let (_, rest) = days.split_once(&format!("enum {name} {{")).unwrap();
        let (variants, _) = rest.split_once("\n}").unwrap();
        assert!(variants.contains("invalid_value"), "{name}: {variants}");
    }
    // No list uses the error that the tables share, and it would be a warning.
    let module = fs::read_to_string(folder.join("src/api/mod.rs")).unwrap();
    assert!(!module.contains("ListError"));
    // Only the database sets a clock.
    let (_, rest) = days.split_once("struct NewDay {").unwrap();
    assert!(!rest.split_once("\n}").unwrap().0.contains("seen"));
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn the_document_does_not_name_a_hidden_column() {
    psql(
        "DROP SCHEMA IF EXISTS hidden CASCADE;
        CREATE SCHEMA hidden;
        CREATE TABLE hidden.people (
            id int PRIMARY KEY,
            email text NOT NULL,
            clinic int,
            UNIQUE (email, clinic),
            CONSTRAINT people_clinic_rule CHECK (clinic > 0 OR email <> ''),
            CONSTRAINT people_clinic_size CHECK (clinic < 9 OR email <> 'a'),
            CONSTRAINT people_clinic_excl EXCLUDE ((abs(clinic)) WITH =)
        );
        CREATE UNIQUE INDEX people_clinic_abs ON hidden.people (abs(clinic));
        CREATE UNIQUE INDEX people_no_clinic ON hidden.people (email) WHERE clinic IS NULL;
        CREATE UNIQUE INDEX people_email_lower ON hidden.people (lower(email));",
    )
    .unwrap();
    let args = "--table hidden.people --hide hidden.people.clinic";
    let (folder, output) = generate("hidden", args).unwrap();
    assert!(output.status.success(), "{}", error(&output));

    let people = fs::read_to_string(folder.join("src/api/people.rs")).unwrap();
    // The code has to know the constraints. The client sees only these lines.
    let seen = |line: &&str| ["///", "#["].iter().any(|s| line.trim().starts_with(s));
    for line in people.lines().filter(seen) {
        assert!(!line.contains("clinic"), "{line}");
    }
    // Once in the error of a new row, and once in that of a change.
    for code in ["conflict", "rule_broken", "people_email_lower"] {
        let code = format!("code = \"{code}\"");
        assert_eq!(people.matches(&code).count(), 2, "{code}");
    }
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn every_table_has_an_owner_or_is_shared() {
    psql(
        "DROP SCHEMA IF EXISTS owned CASCADE;
        CREATE SCHEMA owned;
        CREATE TABLE owned.books (
            id int PRIMARY KEY,
            \"User\" uuid NOT NULL,
            isbn text NOT NULL UNIQUE,
            seen date
        );
        CREATE TABLE owned.loans (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id uuid NOT NULL UNIQUE,
            \"Book\" int REFERENCES owned.books ON DELETE CASCADE
        );",
    )
    .unwrap();
    let books = "--table owned.books --guard crate::Me --owner owned.books.User";
    let both = &format!("{books} --table owned.loans");
    let (folder, output) = generate("owned", "--table owned.books --shared owned.loans").unwrap();
    assert!(error(&output).contains("--table owned.loans"));
    let fails = |args: &str| error(&run(&folder, args).unwrap());

    // A table cannot be forgotten, and neither can the guard.
    assert!(fails(both).contains("--shared owned.loans"));
    assert!(fails("--table owned.books --owner owned.books.User").contains("--guard"));
    for (args, expected) in [
        ("--shared owned.books", "only have one"),
        ("--owner owned.books.isbn", "only have one"),
        ("--owner owned.books.nobody", "owned.books.nobody"),
        ("--hide owned.books.User", "cannot be hidden"),
    ] {
        let message = fails(&format!("{books} {args}"));
        assert!(message.contains(expected), "{message}");
    }
    let wrong_type = "--table owned.books --guard crate::Me --owner owned.books.seen";
    assert!(fails(wrong_type).contains("cannot say who owns"));

    // A loan could refer to the book of another user.
    assert!(fails(&format!("{both} --shared owned.loans")).contains("is shared"));
    let owned = format!("{both} --owner owned.loans.user_id");
    let message = fails(&owned);
    assert!(!folder.join("src").exists());
    let (_, fix) = message.split_once(":\n").unwrap();
    psql(fix).unwrap();
    let output = run(&folder, &owned).unwrap();
    assert!(output.status.success(), "{}", error(&output));
    let rule = psql(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint
        WHERE conrelid = 'owned.loans'::regclass AND contype = 'f'",
    )
    .unwrap();
    assert!(rule.ends_with("(\"User\", id) ON DELETE CASCADE"), "{rule}");

    // Two users cannot have the same ISBN, and the error tells.
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(printed.contains("books_isbn_key") && printed.contains("books_pkey"));
    assert!(!printed.contains("loans_"), "{printed}");
    let read = |file| fs::read_to_string(folder.join("src/api").join(file)).unwrap();
    assert!(read("books.rs").contains("super::Owner::<uuid::Uuid>::owner(&user)"));
    // A user can only have one loan, which is an error although no client sends the owner.
    assert!(read("loans.rs").contains("user_id_taken"));
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn a_list_can_be_too_long_for_an_index() {
    psql(
        "DROP SCHEMA IF EXISTS lists CASCADE;
        CREATE SCHEMA lists;
        CREATE TABLE lists.sets (id int PRIMARY KEY, members int[] NOT NULL UNIQUE);
        CREATE TABLE lists.bags (id int PRIMARY KEY, members int[] NOT NULL);
        CREATE INDEX ON lists.bags USING gin (members);",
    )
    .unwrap();
    let (folder, output) = generate("lists", "--table lists.sets --table lists.bags").unwrap();
    assert!(output.status.success(), "{}", error(&output));
    let read = |file| fs::read_to_string(folder.join("src/api").join(file)).unwrap();
    let sets = read("sets.rs");
    // The error names the index, so this has to come before the constraint.
    let too_long = sets.find("\"54000\"").unwrap();
    assert!(too_long < sets.find("Some(\"sets_members_key\")").unwrap());
    assert!(!read("bags.rs").contains("invalid_value"));
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn a_table_can_have_the_name_of_a_keyword() {
    psql(
        "DROP SCHEMA IF EXISTS words CASCADE;
        CREATE SCHEMA words;
        CREATE TABLE words.types (id int PRIMARY KEY, name text NOT NULL);
        CREATE TABLE words.matches (id int PRIMARY KEY, name text NOT NULL);",
    )
    .unwrap();
    let (_, output) = generate("words", "--table words.types --table words.matches").unwrap();
    assert!(output.status.success(), "{}", error(&output));
    // rustfmt cannot read code that is not valid.
    let output = String::from_utf8_lossy(&output.stdout);
    assert!(!output.contains("rustfmt did not run"), "{output}");
}

fn psql(sql: &str) -> io::Result<String> {
    let url = std::env::var("DATABASE_URL").map_err(io::Error::other)?;
    let output = Command::new("psql")
        .args([&url, "-qAt", "-v", "ON_ERROR_STOP=1", "-c", sql])
        .output()?;
    assert!(output.status.success(), "{}", error(&output));
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
