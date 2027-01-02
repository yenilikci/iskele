//! Makes sure that the rows of one user stay apart from those of another.

use std::collections::HashSet;

use crate::Error;
use crate::code;
use crate::db::{Column, Constraint, ForeignKey, Kind, Links, Rule, Table};

/// Gives the tables their owners, and returns what the user has to know about
/// them. `names` has the table names as the user wrote them. `can_set_some` is
/// whether `ON DELETE SET NULL` can name columns.
pub(crate) fn assign(
    tables: &mut [Table],
    names: &[&String],
    owners: &[String],
    shared: &[String],
    links: &Links,
    can_set_some: bool,
) -> Result<Vec<String>, Error> {
    if let Some(name) = shared.iter().find(|name| !names.contains(name)) {
        return Err(Error::NoShared(name.clone()));
    }
    if owners.is_empty() && shared.is_empty() {
        return Ok(Vec::new());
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

    let mut messages = Vec::new();
    for table in &*tables {
        if let Some(other) = tables.iter().find(|other| {
            let mut common = table.heirs.iter();
            other.owner != table.owner
                && common.any(|heir| *heir == other.sql || other.heirs.contains(heir))
        }) {
            return Err(Error::CommonRows {
                table: table.sql.clone(),
                other: other.sql.clone(),
            });
        }
        // The rows of the heirs are in this table, too, but they have keys and rules of their own.
        let own = |key: &&ForeignKey| key.table == table.sql || table.heirs.contains(&key.table);
        for key in links.keys.iter().filter(own) {
            messages.extend(reference(table, tables, key, links, can_set_some)?);
        }
        messages.extend(shared_rules(table, table, links));
        for heir in &table.heirs {
            match find(tables, heir) {
                Some(heir) => messages.extend(shared_rules(table, heir, links)),
                None => messages.push(format!(
                    "warning: {} also has the rows of {heir}, without a `--table`, so nobody has checked its unique rules, or whether its rows belong to users",
                    table.sql
                )),
            }
        }
    }
    let mut seen = HashSet::new();
    messages.retain(|message| seen.insert(message.clone()));
    Ok(messages)
}

fn can_own(column: &Column) -> bool {
    (is_integer(column) || matches!(column.kind, Kind::Text | Kind::Uuid)) && !column.read_only
}

fn is_integer(column: &Column) -> bool {
    matches!(column.kind, Kind::I16 | Kind::I32 | Kind::I64)
}

fn find<'a>(tables: &'a [Table], sql: &str) -> Option<&'a Table> {
    tables.iter().find(|table| table.sql == sql)
}

/// Whether a client of the table decides what is in one of the columns. They are
/// columns of `of`, which is the table or one that inherits from it.
fn by_client(table: &Table, of: &str, columns: &[String], links: &Links) -> bool {
    let computed = links
        .computed
        .iter()
        .filter(|computed| computed.table == of);
    let sources: Vec<&String> = computed
        .filter(|computed| columns.contains(&computed.column))
        .flat_map(|computed| &computed.sources)
        .chain(columns)
        .collect();
    code::inputs(table).any(|input| sources.contains(&&input.name))
}

/// Whether the key only joins rows with the same owner.
fn joins_owners(key: &ForeignKey, table: &Table, referred: &Table) -> bool {
    let (Some(own), Some(owner)) = (&table.owner, &referred.owner) else {
        return false;
    };
    let mut pairs = key.columns.iter().zip(&key.referred_columns);
    pairs.any(|pair| pair == (own, owner))
}

/// Refuses a foreign key that could lead to a row of another user. Its error
/// would also tell which of those rows exist. Returns a warning if nobody knows.
fn reference(
    table: &Table,
    tables: &[Table],
    key: &ForeignKey,
    links: &Links,
    can_set_some: bool,
) -> Result<Option<String>, Error> {
    if !by_client(table, &key.table, &key.columns, links) {
        return Ok(None);
    }
    let columns = key.columns.join(", ");
    let Some(referred) = find(tables, &key.referred) else {
        // Under another name, it may not be the user that the other row belongs to.
        let mut pairs = key.columns.iter().zip(&key.referred_columns);
        let has_owner = pairs.any(|(own, other)| table.owner.as_ref() == Some(own) && own == other);
        return Ok((!has_owner && !key.is_copy()).then(|| {
            format!(
                "warning: {} ({columns}) refers to {}, which has no `--table`; if its rows belong to users, they can refer to those of each other",
                key.table, key.referred
            )
        }));
    };
    let Some(owner) = referred.owner() else {
        return Ok(None);
    };
    if !key.enforced {
        return Ok(Some(format!(
            "warning: {} ({columns}) can refer to a row of another user, because PostgreSQL does not enforce the foreign key {}",
            key.table, key.name
        )));
    }
    if joins_owners(key, table, referred) {
        return Ok(None);
    }
    Err(match table.owner() {
        Some(own) => Error::OtherOwner {
            table: key.table.clone(),
            columns,
            advice: match fix(key, own, referred, owner, can_set_some) {
                Some(sql) => format!("make the owner a part of the foreign key:\n{sql}"),
                None => "no simple change of the foreign key prevents it, so hide the column, and write that endpoint yourself".to_owned(),
            },
        },
        None => Error::SharedReference {
            table: key.table.clone(),
            columns,
            referred: referred.sql.clone(),
        },
    })
}

/// The SQL that puts the owners into a foreign key, if that is possible.
fn fix(
    key: &ForeignKey,
    own: &Column,
    referred: &Table,
    owner: &Column,
    can_set_some: bool,
) -> Option<String> {
    let same_type = own.kind == owner.kind || is_integer(own) && is_integer(owner);
    // The key cannot have a column twice, such as in `followed_id REFERENCES profiles (user_id)`.
    let has_owner = key.columns.contains(&own.name) || key.referred_columns.contains(&owner.name);
    if !same_type || has_owner || key.period || key.inherited {
        return None;
    }

    let mut lines = Vec::new();
    let mut leave_out = |action: &str, why: &str| {
        lines.push(format!("  -- Without {action}, because {why}."));
    };
    if key.match_full && key.columns.len() > 1 {
        leave_out(
            "MATCH FULL",
            "a row that refers to nothing still has an owner",
        );
    }
    let sets_owner = "it would also set the owner; PostgreSQL now refuses that change";
    let on_update = match &*key.on_update {
        "c" => " ON UPDATE CASCADE",
        "r" => " ON UPDATE RESTRICT",
        "n" | "d" => {
            leave_out("ON UPDATE SET", sets_owner);
            ""
        }
        _ => "",
    };
    let on_delete = match &*key.on_delete {
        "c" => " ON DELETE CASCADE".to_owned(),
        "r" => " ON DELETE RESTRICT".to_owned(),
        "n" | "d" if can_set_some => {
            let value = if key.on_delete == "n" {
                "NULL"
            } else {
                "DEFAULT"
            };
            let columns = key.columns.iter().zip(&key.columns_sql);
            let set: Vec<&str> = columns
                .filter(|(name, _)| key.set_columns.contains(name))
                .map(|(_, sql)| &**sql)
                .collect();
            format!(" ON DELETE SET {value} ({})", set.join(", "))
        }
        "n" | "d" => {
            leave_out("ON DELETE SET", sets_owner);
            String::new()
        }
        _ => String::new(),
    };
    let check = match (key.deferrable, key.deferred) {
        (_, true) => " DEFERRABLE INITIALLY DEFERRED",
        (true, _) => " DEFERRABLE",
        _ => "",
    };
    if own.nullable {
        lines.push(format!(
            "  -- PostgreSQL does not check the new key in a row whose {} is `null`. `SET NOT NULL` prevents such rows.",
            own.sql
        ));
    }
    let not_valid = if key.validated { "" } else { " NOT VALID" };

    // The foreign key needs a unique index on exactly these columns.
    let mut names = key.referred_columns.clone();
    names.push(owner.name.clone());
    let is_unique = referred.constraints.iter().any(|other| {
        matches!(other.rule, Rule::Unique { deferrable: false })
            && other.columns.len() == names.len()
            && names.iter().all(|name| other.columns.contains(name))
    });
    let referred_columns = format!("{}, {}", owner.sql, key.referred_columns_sql.join(", "));
    if !is_unique {
        lines.push(format!(
            "  ALTER TABLE {} ADD UNIQUE ({referred_columns});",
            referred.sql
        ));
    }
    lines.push(format!(
        "  ALTER TABLE {} DROP CONSTRAINT {name}, ADD CONSTRAINT {name} FOREIGN KEY ({}, {}) REFERENCES {} ({referred_columns}){on_update}{on_delete}{check}{not_valid};",
        key.table,
        own.sql,
        key.columns_sql.join(", "),
        referred.sql,
        name = key.name,
    ));
    Some(lines.join("\n"))
}

/// Warns about the rules of `of` that are the same for all users. Their errors tell
/// a client of the table that another user has a value.
fn shared_rules(table: &Table, of: &Table, links: &Links) -> Vec<String> {
    let Some(owner) = &table.owner else {
        return Vec::new();
    };
    let is_shared = |constraint: &&Constraint| {
        let same = match &constraint.rule {
            Rule::Unique { .. } => &constraint.columns,
            Rule::Conflict(same) => same,
            _ => return false,
        };
        !same.contains(owner) && by_client(table, &of.sql, &constraint.columns, links)
    };
    let rules = of.constraints.iter().filter(is_shared);
    rules
        .map(|rule| {
            format!(
                "warning: the rule {} of {} is the same for all users, so its error tells that another user has a value",
                rule.name, of.sql
            )
        })
        .collect()
}
