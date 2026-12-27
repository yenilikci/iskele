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

    for file in ["mod.rs", "authors.rs", "books.rs", "covers.rs", "loans.rs"] {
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

fn psql(sql: &str) -> io::Result<String> {
    let url = std::env::var("DATABASE_URL").map_err(io::Error::other)?;
    let output = Command::new("psql")
        .args([&url, "-qAt", "-v", "ON_ERROR_STOP=1", "-c", sql])
        .output()?;
    assert!(output.status.success(), "{}", error(&output));
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
