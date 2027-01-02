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
fn no_request_reaches_the_rows_of_others_through_a_foreign_key() {
    psql(
        "DROP SCHEMA IF EXISTS reach CASCADE;
        CREATE SCHEMA reach;
        CREATE TABLE reach.users (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            email text NOT NULL UNIQUE,
            name text NOT NULL
        );
        -- This one is not published, but it passes the delete on.
        CREATE TABLE reach.accounts (
            id int PRIMARY KEY REFERENCES reach.users ON DELETE CASCADE
        );
        CREATE TABLE reach.tags (id int PRIMARY KEY, name text NOT NULL);
        CREATE TABLE reach.notes (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int NOT NULL REFERENCES reach.accounts ON DELETE CASCADE,
            email text REFERENCES reach.users (email) ON UPDATE CASCADE,
            tag_id int REFERENCES reach.tags,
            UNIQUE (user_id, id)
        );
        -- Without a note, a part would get another owner.
        CREATE TABLE reach.parts (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int DEFAULT 1,
            note_id int,
            FOREIGN KEY (user_id, note_id) REFERENCES reach.notes (user_id, id)
                ON DELETE SET DEFAULT
        );",
    )
    .unwrap();
    let args = "--guard crate::Me
        --table reach.users --shared reach.users --table reach.tags --shared reach.tags
        --table reach.notes --owner reach.notes.user_id
        --table reach.parts --owner reach.parts.user_id";
    let (folder, output) = generate("reach", args).unwrap();
    assert!(output.status.success(), "{}", error(&output));
    let printed = String::from_utf8_lossy(&output.stdout);
    for message in [
        "no DELETE for reach.users, because it would also delete or change rows of reach.notes",
        "PATCH for reach.users leaves email out",
        "a DELETE for reach.tags tells that a row of reach.notes",
        "no DELETE for reach.notes, because it would also change the owner of rows of reach.parts",
    ] {
        assert!(printed.contains(message), "{message}: {printed}");
    }

    let read = |file| fs::read_to_string(folder.join("src/api").join(file)).unwrap();
    for (file, has_delete) in [
        ("users.rs", false),
        ("tags.rs", true),
        ("notes.rs", false),
        ("parts.rs", true),
    ] {
        assert_eq!(read(file).contains("DELETE FROM"), has_delete, "{file}");
        assert_eq!(read(file).contains(".delete("), has_delete, "{file}");
    }
    let users = read("users.rs");
    let (_, changes) = users.split_once("struct UserChanges {").unwrap();
    let (changes, _) = changes.split_once("\n}").unwrap();
    assert!(changes.contains("name") && !changes.contains("email"));
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn a_rule_that_hides_from_the_owner_is_found() {
    psql(
        "DROP SCHEMA IF EXISTS sly CASCADE;
        CREATE SCHEMA sly;
        CREATE TYPE sly.owner AS ENUM ('person', 'company');
        CREATE TYPE sly.owner_kind AS ENUM ('old', 'new');
        CREATE TABLE sly.notes (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int NOT NULL,
            title text NOT NULL,
            room int,
            kind sly.owner,
            other_kind sly.owner_kind,
            email text,
            email_lower text GENERATED ALWAYS AS (lower(email)) STORED UNIQUE
                CHECK (length(email_lower) < 9),
            CONSTRAINT room_all EXCLUDE (room WITH =) WHERE (user_id > 0),
            CONSTRAINT room_mine EXCLUDE (user_id WITH =, room WITH =)
        );
        CREATE UNIQUE INDEX title_all ON sly.notes (title) WHERE user_id IS NOT NULL;
        CREATE UNIQUE INDEX lower_all ON sly.notes (lower(title)) INCLUDE (user_id);
        CREATE UNIQUE INDEX lower_mine ON sly.notes (user_id, lower(title));
        CREATE TABLE sly.photos (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int NOT NULL,
            raw int,
            note_id int GENERATED ALWAYS AS (raw) STORED REFERENCES sly.notes
        );
        CREATE TABLE sly.carts (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int NOT NULL
        );
        CREATE TABLE sly.private_notes (user_id int NOT NULL, PRIMARY KEY (id))
            INHERITS (sly.notes);
        CREATE TABLE sly.all_rows (id int PRIMARY KEY, name text);
        CREATE TABLE sly.own_rows (user_id int NOT NULL, PRIMARY KEY (id))
            INHERITS (sly.all_rows);",
    )
    .unwrap();
    let notes = "--guard crate::Me --table sly.notes --owner sly.notes.user_id";
    let photos = "--table sly.photos --owner sly.photos.user_id";
    let carts = "--table sly.carts --owner sly.carts.user_id";
    let heirs = "--table sly.private_notes --owner sly.private_notes.user_id";
    let (folder, output) = generate("sly", &format!("{notes} {photos}")).unwrap();
    // The client sends `raw`, and the database makes the reference of it.
    advice(&output);
    let rows = "--guard crate::Me --table sly.all_rows --shared sly.all_rows
        --table sly.own_rows --owner sly.own_rows.user_id";
    assert!(error(&run(&folder, rows).unwrap()).contains("have rows in common"));

    let output = run(&folder, &format!("{notes} {carts} {heirs}")).unwrap();
    assert!(output.status.success(), "{}", error(&output));
    let printed = String::from_utf8_lossy(&output.stdout);
    for rule in [
        "notes_email_lower_key",
        "room_all",
        "title_all",
        "lower_all",
    ] {
        let warning = format!("the rule {rule} of sly.notes is the same for all users");
        assert!(printed.contains(&warning), "{rule}: {printed}");
    }
    assert!(!printed.contains("_mine"), "{printed}");
    assert!(printed.contains("no POST for sly.carts"), "{printed}");
    let read = |file| fs::read_to_string(folder.join("src/api").join(file)).unwrap();
    // The trait has the name of the first type, and the second type the next one.
    for name in ["OwnerKind", "OwnerKindKind"] {
        assert!(
            read("mod.rs").contains(&format!("enum {name} {{")),
            "{name}"
        );
    }
    for rule in ["email_lower_taken", "notes_email_lower_check"] {
        assert_eq!(
            read("notes.rs")
                .matches(&format!("code = \"{rule}\""))
                .count(),
            2
        );
    }

    let output = run(&folder, &format!("--guard crate::Me {photos}")).unwrap();
    assert!(output.status.success(), "{}", error(&output));
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(printed.contains("(note_id) refers to sly.notes, which has no `--table`"));
}

/// The SQL that the program prints to put the owner into a foreign key.
fn advice(output: &Output) -> String {
    let message = error(output);
    let (reason, sql) = message.split_once(":\n").unwrap_or_default();
    assert!(reason.contains("can refer to a row of another user"));
    sql.to_owned()
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn the_sql_for_a_foreign_key_works() {
    let version: u32 = psql("SHOW server_version_num").unwrap().parse().unwrap();
    // Only since PostgreSQL 15 can the owner stay when the other row goes.
    let sets_some = version >= 150_000;
    let args = "--guard crate::Me --table fixes.notes --owner fixes.notes.user_id
        --table fixes.parts --owner fixes.parts.user_id";
    let mut cases = vec![
        ("(note_id) REFERENCES fixes.notes", "", ""),
        (
            "(note_id) REFERENCES fixes.notes ON DELETE SET DEFAULT",
            "",
            " ON DELETE SET DEFAULT (note_id)",
        ),
        (
            "(note_id) REFERENCES fixes.notes MATCH FULL ON UPDATE SET NULL ON DELETE SET NULL
                DEFERRABLE",
            "",
            " ON DELETE SET NULL (note_id) DEFERRABLE",
        ),
        (
            "(\"Org)\", note_id) REFERENCES fixes.notes (org, id) ON UPDATE CASCADE",
            "\"Org)\", ",
            " ON UPDATE CASCADE",
        ),
    ];
    if sets_some {
        cases.push((
            "(\"Org)\", note_id) REFERENCES fixes.notes (org, id) ON DELETE SET NULL (note_id)",
            "\"Org)\", ",
            " ON DELETE SET NULL (note_id)",
        ));
    }
    for (key, org, actions) in cases {
        psql(&format!(
            "DROP SCHEMA IF EXISTS fixes CASCADE;
            CREATE SCHEMA fixes;
            CREATE TABLE fixes.notes (
                id int PRIMARY KEY,
                user_id int NOT NULL,
                org int,
                UNIQUE (org, id),
                UNIQUE (user_id, id) DEFERRABLE -- no foreign key can use it
            );
            CREATE TABLE fixes.parts (
                id int PRIMARY KEY,
                user_id int NOT NULL,
                \"Org)\" int,
                note_id int,
                CONSTRAINT \"My key\" FOREIGN KEY {key}
            );
            INSERT INTO fixes.notes VALUES (1, 7, 3);
            INSERT INTO fixes.parts VALUES (1, 7, 3, 1), (2, 7, NULL, NULL);"
        ))
        .unwrap();
        let (folder, output) = generate("fixes", args).unwrap();
        psql(&advice(&output)).unwrap();
        let output = run(&folder, args).unwrap();
        assert!(output.status.success(), "{}", error(&output));

        let rule = psql(
            "SELECT conname || ' ' || pg_get_constraintdef(oid) FROM pg_constraint
            WHERE conrelid = 'fixes.parts'::regclass AND contype = 'f'",
        )
        .unwrap();
        let refers = if org.is_empty() { "" } else { "org, " };
        let actions = match actions.split_once(" (note_id)") {
            Some((_, rest)) if !sets_some => rest,
            _ => actions,
        };
        assert_eq!(
            rule,
            format!(
                "My key FOREIGN KEY (user_id, {org}note_id) REFERENCES fixes.notes(user_id, {refers}id){actions}"
            )
        );
        if actions.contains("ON DELETE SET") {
            psql("DELETE FROM fixes.notes").unwrap();
            let part = psql("SELECT user_id, note_id IS NULL FROM fixes.parts WHERE id = 1");
            assert_eq!(part.unwrap(), "7|t");
        }
    }
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn a_foreign_key_that_cannot_have_the_owner_is_explained() {
    psql(
        "DROP SCHEMA IF EXISTS across CASCADE;
        CREATE SCHEMA across;
        CREATE TABLE across.profiles (user_id int PRIMARY KEY, name text NOT NULL);
        CREATE TABLE across.follows (
            user_id int,
            followed_id int REFERENCES across.profiles,
            PRIMARY KEY (user_id, followed_id)
        );",
    )
    .unwrap();
    let args = "--guard crate::Me --table across.profiles --owner across.profiles.user_id
        --table across.follows --owner across.follows.user_id";
    let (folder, output) = generate("across", args).unwrap();
    let message = error(&output);
    assert!(
        message.contains("write that endpoint yourself"),
        "{message}"
    );

    let version: u32 = psql("SHOW server_version_num").unwrap().parse().unwrap();
    if version >= 180_000 {
        psql("ALTER TABLE across.follows ALTER CONSTRAINT follows_followed_id_fkey NOT ENFORCED")
            .unwrap();
        let output = run(&folder, args).unwrap();
        assert!(output.status.success(), "{}", error(&output));
        let printed = String::from_utf8_lossy(&output.stdout);
        assert!(printed.contains("does not enforce the foreign key follows_followed_id_fkey"));
    }
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn a_change_is_followed_to_the_end() {
    psql(
        "DROP SCHEMA IF EXISTS chain CASCADE;
        CREATE SCHEMA chain;
        CREATE TABLE chain.categories (
            id int PRIMARY KEY,
            code text NOT NULL UNIQUE,
            title text
        );
        -- The category changes the code, and PostgreSQL computes the slug of it.
        CREATE TABLE chain.products (
            id int PRIMARY KEY,
            code text NOT NULL REFERENCES chain.categories (code) ON UPDATE CASCADE,
            slug text GENERATED ALWAYS AS ('p-' || code) STORED UNIQUE
        );
        CREATE TABLE chain.reviews (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int NOT NULL,
            slug text REFERENCES chain.products (slug) ON UPDATE CASCADE
        );
        CREATE TABLE chain.labels (
            id int PRIMARY KEY,
            product_id int REFERENCES chain.products ON DELETE CASCADE
        );
        -- All keys have the user, so the rows at the end are theirs, too.
        CREATE TABLE chain.orders (id int, user_id int, PRIMARY KEY (user_id, id));
        CREATE TABLE chain.lines (
            id int,
            user_id int,
            order_id int,
            PRIMARY KEY (user_id, id),
            FOREIGN KEY (user_id, order_id) REFERENCES chain.orders ON DELETE CASCADE
        );
        -- The seller may have the row, and not the buyer.
        CREATE TABLE chain.parcels (
            id int,
            buyer int,
            order_id int,
            PRIMARY KEY (buyer, id),
            FOREIGN KEY (buyer, order_id) REFERENCES chain.orders ON DELETE CASCADE
        );
        CREATE TABLE chain.gifts (
            id int,
            user_id int,
            line_id int,
            parcel_id int,
            PRIMARY KEY (user_id, id),
            FOREIGN KEY (user_id, line_id) REFERENCES chain.lines ON DELETE CASCADE,
            FOREIGN KEY (user_id, parcel_id) REFERENCES chain.parcels (buyer, id)
        );",
    )
    .unwrap();
    let args = "--guard crate::Me
        --table chain.categories --shared chain.categories
        --table chain.products --shared chain.products
        --table chain.reviews --owner chain.reviews.user_id
        --table chain.orders --owner chain.orders.user_id
        --table chain.gifts --owner chain.gifts.user_id";
    let (folder, output) = generate("chain", args).unwrap();
    assert!(output.status.success(), "{}", error(&output));
    let printed = String::from_utf8_lossy(&output.stdout);
    for message in [
        "PATCH for chain.categories leaves code out",
        "PATCH for chain.products leaves code out",
        // Nobody knows who the labels belong to.
        "a DELETE for chain.products also reaches the rows of chain.labels, without a `--table`",
        "a DELETE for chain.orders also reaches the rows of chain.parcels, without a `--table`",
        "chain.gifts (user_id, parcel_id) refers to chain.parcels, which has no `--table`",
    ] {
        assert!(printed.contains(message), "{message}: {printed}");
    }
    assert!(!printed.contains("chain.lines"), "{printed}");
    let read = |file| fs::read_to_string(folder.join("src/api").join(file)).unwrap();
    for file in ["products.rs", "orders.rs"] {
        assert!(read(file).contains("DELETE FROM"), "{file}");
    }

    // The category passes its code on to the product, and a review stops that.
    psql(
        "ALTER TABLE chain.reviews DROP CONSTRAINT reviews_slug_fkey,
            ADD FOREIGN KEY (slug) REFERENCES chain.products (slug)",
    )
    .unwrap();
    let (folder, output) = generate("chain", "--table chain.categories").unwrap();
    assert!(output.status.success(), "{}", error(&output));
    let code = fs::read_to_string(folder.join("src/api/categories.rs")).unwrap();
    let (_, update) = code.split_once("enum UpdateCategoryError {").unwrap();
    assert!(update.split_once("\n}").unwrap().0.contains("in_use"));
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn the_rows_of_an_heir_are_checked_too() {
    psql(
        "DROP SCHEMA IF EXISTS heirs CASCADE;
        CREATE SCHEMA heirs;
        CREATE TABLE heirs.reviews (id int PRIMARY KEY, user_id int NOT NULL);
        CREATE TABLE heirs.notes (
            id int PRIMARY KEY,
            user_id int NOT NULL,
            review_id int,
            title text
        );
        CREATE TABLE heirs.old_notes (
            PRIMARY KEY (id),
            FOREIGN KEY (review_id) REFERENCES heirs.reviews
        ) INHERITS (heirs.notes);
        CREATE TABLE heirs.lists (id int PRIMARY KEY, title text);
        CREATE TABLE heirs.both_rows (PRIMARY KEY (id)) INHERITS (heirs.notes, heirs.lists);",
    )
    .unwrap();
    let args = "--guard crate::Me --table heirs.reviews --owner heirs.reviews.user_id
        --table heirs.notes --owner heirs.notes.user_id";
    let (folder, output) = generate("heirs", args).unwrap();
    psql(&advice(&output)).unwrap();
    let output = run(&folder, args).unwrap();
    assert!(output.status.success(), "{}", error(&output));
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(printed.contains("heirs.notes also has the rows of heirs.old_notes"));

    let lists = format!("{args} --table heirs.lists --shared heirs.lists");
    let message = error(&run(&folder, &lists).unwrap());
    assert!(message.contains("have rows in common"), "{message}");
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn the_sql_for_a_foreign_key_says_what_it_cannot_do() {
    psql(
        "DROP SCHEMA IF EXISTS partly CASCADE;
        CREATE SCHEMA partly;
        CREATE TABLE partly.projects (id int PRIMARY KEY, user_id int);
        CREATE TABLE partly.tasks (
            id int PRIMARY KEY,
            user_id int,
            project_id int REFERENCES partly.projects
        );
        CREATE TABLE partly.events (id int PRIMARY KEY, user_id int) PARTITION BY RANGE (id);
        CREATE TABLE partly.events_1 PARTITION OF partly.events FOR VALUES FROM (1) TO (9);
        CREATE TABLE partly.notes (
            id int PRIMARY KEY,
            user_id int NOT NULL,
            event_id int REFERENCES partly.events
        );",
    )
    .unwrap();
    let args = "--guard crate::Me --table partly.projects --owner partly.projects.user_id
        --table partly.tasks --owner partly.tasks.user_id";
    let (folder, output) = generate("partly", args).unwrap();
    let sql = advice(&output);
    assert!(sql.contains("in a row whose user_id is `null`"), "{sql}");
    psql(&sql).unwrap();
    assert!(run(&folder, args).unwrap().status.success());

    // Only the key of the whole table can change.
    let args = "--guard crate::Me --table partly.events_1 --owner partly.events_1.user_id
        --table partly.notes --owner partly.notes.user_id";
    let message = error(&run(&folder, args).unwrap());
    assert!(
        message.contains("write that endpoint yourself"),
        "{message}"
    );
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn a_value_that_goes_on_meets_no_row_of_others() {
    psql(
        "DROP SCHEMA IF EXISTS meets CASCADE;
        CREATE SCHEMA meets;
        CREATE TABLE meets.notes (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int NOT NULL,
            code text NOT NULL,
            label text NOT NULL,
            place text NOT NULL,
            area text NOT NULL,
            UNIQUE (user_id, code),
            UNIQUE (user_id, label),
            UNIQUE (user_id, place),
            UNIQUE (user_id, area)
        );
        CREATE TABLE meets.secrets (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int NOT NULL,
            label text NOT NULL UNIQUE
        );
        -- It is not published, but its error tells of the codes of everybody.
        CREATE TABLE meets.parts (
            id int PRIMARY KEY,
            user_id int NOT NULL,
            code text UNIQUE,
            FOREIGN KEY (user_id, code) REFERENCES meets.notes (user_id, code) ON UPDATE CASCADE
        );
        CREATE TABLE meets.tags (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int NOT NULL,
            label text REFERENCES meets.secrets (label),
            FOREIGN KEY (user_id, label) REFERENCES meets.notes (user_id, label)
                ON UPDATE CASCADE
        );
        CREATE TABLE meets.maps (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int,
            place text,
            area text,
            UNIQUE (user_id, area),
            FOREIGN KEY (user_id, place) REFERENCES meets.notes (user_id, place)
                ON UPDATE SET NULL,
            FOREIGN KEY (user_id, area) REFERENCES meets.notes (user_id, area)
                ON UPDATE CASCADE
        );",
    )
    .unwrap();
    let args = "--guard crate::Me --table meets.notes --owner meets.notes.user_id
        --table meets.secrets --owner meets.secrets.user_id
        --table meets.tags --owner meets.tags.user_id --hide meets.tags.label
        --table meets.maps --owner meets.maps.user_id";
    let (folder, output) = generate("meets", args).unwrap();
    assert!(output.status.success(), "{}", error(&output));
    let printed = String::from_utf8_lossy(&output.stdout);
    for message in [
        "leaves code out, because the change goes on to rows of meets.parts",
        "leaves label out, because the change goes on to rows of meets.tags",
        "rows of meets.maps; `ON UPDATE CASCADE` leaves the owner as it is",
    ] {
        assert!(printed.contains(message), "{message}: {printed}");
    }
    // The rule and the key have the user, so the area stays.
    assert!(!printed.contains("area"), "{printed}");
    let notes = fs::read_to_string(folder.join("src/api/notes.rs")).unwrap();
    let (_, changes) = notes.split_once("struct NoteChanges {").unwrap();
    let fields: Vec<&str> = changes
        .split_once("\n}")
        .unwrap()
        .0
        .trim()
        .lines()
        .collect();
    assert_eq!(fields, ["pub(crate) area: Option<String>,"]);
}

#[test]
#[ignore = "needs a database, see scripts/check.sh"]
fn a_delete_reaches_rows_that_are_in_another_table_too() {
    psql(
        "DROP SCHEMA IF EXISTS moves CASCADE;
        CREATE SCHEMA moves;
        CREATE TABLE moves.reviews (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int NOT NULL,
            UNIQUE (user_id, id)
        );
        CREATE TABLE moves.notes (id int PRIMARY KEY, user_id int NOT NULL);
        -- The reviewer is not the one that the note belongs to.
        CREATE TABLE moves.old_notes (
            reviewer int,
            review_id int,
            FOREIGN KEY (reviewer, review_id) REFERENCES moves.reviews (user_id, id)
                ON DELETE CASCADE
        ) INHERITS (moves.notes);
        CREATE TABLE moves.categories (id int PRIMARY KEY, code text NOT NULL UNIQUE);
        CREATE TABLE moves.items (
            id int,
            code text REFERENCES moves.categories (code) ON UPDATE CASCADE,
            PRIMARY KEY (code, id)
        ) PARTITION BY LIST (code);
        CREATE TABLE moves.items_a PARTITION OF moves.items FOR VALUES IN ('a');
        CREATE TABLE moves.items_b PARTITION OF moves.items FOR VALUES IN ('b');
        CREATE TABLE moves.votes (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            user_id int NOT NULL,
            code text,
            item_id int,
            FOREIGN KEY (code, item_id) REFERENCES moves.items ON DELETE CASCADE
        );
        -- Nobody can delete the category that the others fall back to.
        CREATE TABLE moves.pages (
            id int PRIMARY KEY,
            category_id int DEFAULT 1 REFERENCES moves.categories ON DELETE SET DEFAULT
        );",
    )
    .unwrap();
    let args = "--guard crate::Me --table moves.reviews --owner moves.reviews.user_id
        --table moves.notes --owner moves.notes.user_id
        --table moves.categories --shared moves.categories
        --table moves.votes --owner moves.votes.user_id";
    let (folder, output) = generate("moves", args).unwrap();
    assert!(output.status.success(), "{}", error(&output));
    let printed = String::from_utf8_lossy(&output.stdout);
    let message = "no DELETE for moves.reviews, because it would also delete or change rows of moves.old_notes";
    assert!(printed.contains(message), "{printed}");
    // Before PostgreSQL 15, a row that goes to another partition is deleted from its own.
    let version: u32 = psql("SHOW server_version_num").unwrap().parse().unwrap();
    let leaves_out = printed.contains("PATCH for moves.categories leaves code out");
    assert_eq!(leaves_out, version < 150_000, "{printed}");
    assert!(!printed.contains("moves.items_a"), "{printed}");
    let categories = fs::read_to_string(folder.join("src/api/categories.rs")).unwrap();
    let (_, delete) = categories.split_once("enum DeleteCategoryError {").unwrap();
    assert!(delete.split_once("\n}").unwrap().0.contains("in_use"));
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
