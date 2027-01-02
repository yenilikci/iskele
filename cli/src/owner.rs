//! Makes sure that the rows of one user stay apart from those of another.

use crate::Error;
use crate::code;
use crate::db::{Column, ForeignKey, Kind, Rule, Table};

/// Gives the tables their owners, and returns what the user has to know about
/// them. `names` has the table names as the user wrote them. `can_set_some` is
/// whether `ON DELETE SET NULL` can name columns.
pub(crate) fn assign(
    tables: &mut [Table],
    names: &[&String],
    owners: &[String],
    shared: &[String],
    keys: &[ForeignKey],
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
        if let Some(heir) = find_all(tables, &table.heirs).find(|heir| {
            // The same owner column is in both, so the condition is right for both.
            heir.owner.is_some() && heir.owner != table.owner
        }) {
            return Err(Error::OwnedHeir {
                table: table.sql.clone(),
                heir: heir.sql.clone(),
            });
        }
        for key in keys.iter().filter(|key| key.table == table.sql) {
            messages.extend(reference(table, tables, key, can_set_some)?);
        }
        messages.extend(shared_rules(table));
    }
    for index in 0..tables.len() {
        let (no_delete, fixed) = keep_apart(&tables[index], tables, keys, &mut messages);
        tables[index].no_delete = no_delete;
        tables[index].fixed = fixed;
    }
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

fn find_all<'a>(tables: &'a [Table], names: &'a [String]) -> impl Iterator<Item = &'a Table> {
    names.iter().filter_map(|name| find(tables, name))
}

/// Whether a client decides what is in one of the columns.
fn by_client(table: &Table, columns: &[String]) -> bool {
    let sources = columns.iter().flat_map(|column| table.sources(column));
    let sources: Vec<&str> = sources.collect();
    code::inputs(table).any(|input| sources.contains(&&*input.name))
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
    can_set_some: bool,
) -> Result<Option<String>, Error> {
    if !by_client(table, &key.columns) {
        return Ok(None);
    }
    let columns = key.columns.join(", ");
    let Some(referred) = find(tables, &key.referred) else {
        let has_owner = table.owner.iter().any(|own| key.columns.contains(own));
        return Ok((!has_owner).then(|| {
            format!(
                "warning: {} ({columns}) refers to {}, which has no `--table`; if its rows belong to users, they can refer to those of each other",
                table.sql, key.referred
            )
        }));
    };
    let Some(owner) = referred.owner() else {
        return Ok(None);
    };
    if !key.enforced {
        return Ok(Some(format!(
            "warning: {} ({columns}) can refer to a row of another user, because PostgreSQL does not enforce the foreign key {}",
            table.sql, key.name
        )));
    }
    if joins_owners(key, table, referred) {
        return Ok(None);
    }
    Err(match table.owner() {
        Some(own) => Error::OtherOwner {
            table: table.sql.clone(),
            columns,
            advice: match fix(key, own, referred, owner, can_set_some) {
                Some(sql) => format!("make the owner a part of the foreign key:\n{sql}"),
                None => "no foreign key can prevent it here, so hide the column, and write that endpoint yourself".to_owned(),
            },
        },
        None => Error::SharedReference {
            table: table.sql.clone(),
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
    if !same_type || has_owner || key.period {
        return None;
    }

    let mut lines = Vec::new();
    let mut leave_out = |action: &str, why: &str| {
        lines.push(format!("  -- Without {action}, because {why}."));
    };
    if key.match_full && key.columns.len() > 1 {
        leave_out("MATCH FULL", "the owner is never `null`");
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

/// Warns about the rules that are the same for all users. Their errors tell a
/// client that another user has a value.
fn shared_rules(table: &Table) -> impl Iterator<Item = String> {
    table.constraints.iter().filter_map(|constraint| {
        let owner = table.owner.as_ref()?;
        let same = match &constraint.rule {
            Rule::Unique { .. } => &constraint.columns,
            Rule::Conflict(same) => same,
            _ => return None,
        };
        let shared = !same.contains(owner) && by_client(table, &constraint.columns);
        shared.then(|| {
            format!(
                "warning: the rule {} of {} is the same for all users, so its error tells that another user has a value",
                constraint.name, table.sql
            )
        })
    })
}

/// Finds the requests that would reach the rows of other users through foreign
/// keys: whether that is `DELETE`, and the columns for which it is `PATCH`.
fn keep_apart(
    table: &Table,
    tables: &[Table],
    keys: &[ForeignKey],
    messages: &mut Vec<String>,
) -> (bool, Vec<String>) {
    let sql = &table.sql;
    let (changed, told) = reach(table, &Change::Delete, tables, keys);
    if let Some(other) = &changed {
        messages.push(format!(
            "note: no DELETE for {sql}, because it would also delete or change rows of {other} that other users have"
        ));
    } else if let Some(other) = told {
        messages.push(format!(
            "warning: a DELETE for {sql} tells that a row of {other} refers to the row, which another user can have"
        ));
    }

    let mut fixed = Vec::new();
    for column in code::changes(table) {
        let computed = table
            .computed
            .iter()
            .filter(|(_, s)| s.contains(&column.name));
        let mut columns: Vec<String> = computed.map(|(name, _)| name.clone()).collect();
        columns.push(column.name.clone());
        let (changed, told) = reach(table, &Change::Update(columns), tables, keys);
        let name = &column.name;
        if let Some(other) = changed {
            messages.push(format!(
                "note: PATCH for {sql} leaves {name} out, because it would also change rows of {other} that other users have"
            ));
            fixed.push(name.clone());
        } else if let Some(other) = told {
            messages.push(format!(
                "warning: a PATCH for {sql} that changes {name} tells that a row of {other} refers to the row, which another user can have"
            ));
        }
    }
    (changed.is_some(), fixed)
}

/// What happens to rows of a table.
#[derive(Clone, PartialEq)]
enum Change {
    Delete,
    Update(Vec<String>),
}

/// Follows a change through the foreign keys, also through tables that are not
/// published. Returns a table in which it changes rows of other users, and one
/// in which such a row can stop it.
fn reach(
    table: &Table,
    change: &Change,
    tables: &[Table],
    keys: &[ForeignKey],
) -> (Option<String>, Option<String>) {
    let (mut changed, mut told) = (None, None);
    // The last one is whether the rows all belong to the user.
    let mut steps: Vec<(&str, Change, bool)> = [&table.sql]
        .into_iter()
        .chain(&table.heirs)
        .map(|sql| (&**sql, change.clone(), table.owner.is_some()))
        .collect();
    let mut next = 0;
    while let Some((sql, change, own)) = steps.get(next).cloned() {
        next += 1;
        for key in keys
            .iter()
            .filter(|key| key.enforced && key.referred == sql)
        {
            let Some(effect) = effect(key, &change) else {
                continue;
            };
            let child = find(tables, &key.table);
            let owner = child.and_then(|child| child.owner.as_ref());
            let sets_owner = matches!((&effect, owner),
                (Some(Change::Update(columns)), Some(owner)) if columns.contains(owner));
            let joined = child
                .zip(find(tables, sql))
                .is_some_and(|(child, table)| joins_owners(key, child, table));
            let own = own && joined && !sets_owner;
            if owner.is_some() && !own {
                let found = if effect.is_some() {
                    &mut changed
                } else {
                    &mut told
                };
                found.get_or_insert_with(|| key.table.clone());
            }
            if let Some(effect) = effect {
                let step = (&*key.table, effect, own);
                if !steps.contains(&step) {
                    steps.push(step);
                }
            }
        }
    }
    (changed, told)
}

/// What the foreign key does to the rows that refer to changed ones. `None` if
/// the change does not matter to it, and `Some(None)` if it refuses the change.
#[allow(
    clippy::option_option,
    reason = "a key that refuses a change is not one that the change does not reach"
)]
fn effect(key: &ForeignKey, change: &Change) -> Option<Option<Change>> {
    let Change::Update(changed) = change else {
        return Some(match &*key.on_delete {
            "c" => Some(Change::Delete),
            "n" | "d" => Some(Change::Update(key.set_columns.clone())),
            _ => None,
        });
    };
    let pairs = key.columns.iter().zip(&key.referred_columns);
    let columns: Vec<String> = pairs
        .filter(|(_, referred)| changed.contains(referred))
        .map(|(column, _)| column.clone())
        .collect();
    if columns.is_empty() {
        return None;
    }
    Some(match &*key.on_update {
        "c" => Some(Change::Update(columns)),
        "n" | "d" => Some(Change::Update(key.columns.clone())),
        _ => None,
    })
}
