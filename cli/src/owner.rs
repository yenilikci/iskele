//! Makes sure that the rows of one user stay apart from those of another.

use crate::Error;
use crate::code;
use crate::db::{Column, Constraint, Kind, Reference, Rule, Table};

/// Gives the tables their owners. `names` has the table names as the user wrote them.
pub(crate) fn assign(
    tables: &mut [Table],
    names: &[&String],
    owners: &[String],
    shared: &[String],
) -> Result<(), Error> {
    if let Some(name) = shared.iter().find(|name| !names.contains(name)) {
        return Err(Error::NoShared(name.clone()));
    }
    if owners.is_empty() && shared.is_empty() {
        return Ok(());
    }
    for (table, name) in tables.iter_mut().zip(names) {
        let of_table = |owner: &&String| owner.rsplit_once('.').is_some_and(|(t, _)| t == *name);
        let columns: Vec<&String> = owners.iter().filter(of_table).collect();
        let owner = match (columns.as_slice(), shared.contains(name)) {
            ([], true) => continue,
            ([owner], false) => *owner,
            ([], false) => return Err(Error::NoOwner((*name).clone())),
            _ => return Err(Error::Owners((*name).clone())),
        };
        let column = owner.rsplit('.').next().unwrap_or(owner);
        if table.hidden.iter().any(|hidden| hidden == column) {
            return Err(Error::HiddenOwner(owner.clone()));
        }
        table.owner = Some(column.to_owned());
        match table.owner() {
            Some(column) if can_own(column) => {}
            Some(_) => return Err(Error::OwnerType(owner.clone())),
            None => return Err(Error::NoColumn(owner.clone())),
        }
    }
    for table in &*tables {
        references(table, tables)?;
    }
    Ok(())
}

fn can_own(column: &Column) -> bool {
    let kinds = [Kind::I16, Kind::I32, Kind::I64, Kind::Text, Kind::Uuid];
    kinds.contains(&column.kind) && !column.read_only
}

/// Refuses a foreign key that could lead to a row of another user. Its error
/// would also tell which of those rows exist.
fn references(table: &Table, tables: &[Table]) -> Result<(), Error> {
    for constraint in &table.constraints {
        let Rule::ForeignKey(reference) = &constraint.rule else {
            continue;
        };
        let Some(referred) = tables.iter().find(|other| other.sql == reference.sql) else {
            continue;
        };
        let Some(owner) = referred.owner() else {
            continue;
        };
        let mut pairs = constraint.columns.iter().zip(&reference.columns);
        if !by_client(table, constraint)
            || pairs.any(|(from, to)| table.owner.as_ref() == Some(from) && *to == owner.name)
        {
            continue;
        }
        let columns = constraint.columns.join(", ");
        return Err(match table.owner() {
            Some(own) => Error::OtherOwner {
                table: table.sql.clone(),
                columns,
                fix: fix((table, own), constraint, reference, (referred, owner)),
            },
            None => Error::SharedReference {
                table: table.sql.clone(),
                columns,
                referred: reference.sql.clone(),
            },
        });
    }
    Ok(())
}

/// Whether a client sets one of the columns.
fn by_client(table: &Table, constraint: &Constraint) -> bool {
    code::inputs(table).any(|column| constraint.columns.contains(&column.name))
}

/// The SQL that puts the owners into a foreign key.
fn fix(
    (table, own): (&Table, &Column),
    constraint: &Constraint,
    reference: &Reference,
    (referred, owner): (&Table, &Column),
) -> String {
    let Reference {
        sql,
        constraint: name,
        definition,
        ..
    } = reference;
    let key_start = "FOREIGN KEY (";
    let referred_start = format!("REFERENCES {sql}(");
    let between = |text: &str, start: &str| {
        let (_, rest) = text.split_once(start)?;
        Some(rest.split_once(')')?.0.to_owned())
    };
    let columns = between(definition, key_start).unwrap_or_else(|| constraint.columns.join(", "));
    let referred_columns =
        between(definition, &referred_start).unwrap_or_else(|| reference.columns.join(", "));
    let definition = definition
        .replacen(key_start, &format!("{key_start}{}, ", own.sql), 1)
        .replacen(
            &referred_start,
            &format!("{referred_start}{}, ", owner.sql),
            1,
        )
        // Without the columns, this would take the owner away, too.
        .replace(
            "ON DELETE SET NULL",
            &format!("ON DELETE SET NULL ({columns})"),
        )
        .replace(&format!("({columns}) ({columns})"), &format!("({columns})"));
    let change = format!(
        "  ALTER TABLE {} DROP CONSTRAINT {name}, ADD {definition};",
        table.sql
    );
    // The foreign key needs a unique index on exactly these columns.
    let is_unique = referred.constraints.iter().any(|other| {
        let expected = || std::iter::once(&owner.name).chain(&reference.columns);
        matches!(other.rule, Rule::Unique)
            && other.columns.len() == expected().count()
            && expected().all(|column| other.columns.contains(column))
    });
    if is_unique {
        change
    } else {
        format!(
            "  ALTER TABLE {sql} ADD UNIQUE ({}, {referred_columns});\n{change}",
            owner.sql
        )
    }
}

/// The rules that are the same for all users. Their errors tell a client that
/// another user has a value.
pub(crate) fn shared_rules(table: &Table) -> impl Iterator<Item = &Constraint> {
    table.constraints.iter().filter(|constraint| {
        let apart = |owner: &String| constraint.columns.contains(owner);
        matches!(constraint.rule, Rule::Unique | Rule::Conflict)
            && table.owner.as_ref().is_some_and(|owner| !apart(owner))
            && by_client(table, constraint)
    })
}
