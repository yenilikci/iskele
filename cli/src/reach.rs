//! Follows the foreign keys from a published table to the rows of other tables
//! that a request deletes or changes, too.

use crate::code;
use crate::db::{ForeignKey, Links, Table};

/// Finds out what can stop a request, and leaves out those that would reach the
/// rows of other users. Returns what the user has to know about that.
pub(crate) fn follow(tables: &mut [Table], links: &Links) -> Vec<String> {
    let mut messages = Vec::new();
    for index in 0..tables.len() {
        let table = &tables[index];
        let deleted = reach(table, &Change::Delete, tables, links);
        messages.extend(deleted.messages(&table.sql, None));
        let (mut update_blocked, mut fixed) = (Vec::new(), Vec::new());
        for column in code::changes(table) {
            let change = Change::Update(vec![column.name.clone()]);
            let changed = reach(table, &change, tables, links);
            messages.extend(changed.messages(&table.sql, Some(&column.name)));
            if changed.refused {
                update_blocked.push(column.name.clone());
            }
            if changed.harm().is_some() {
                fixed.push(column.name.clone());
            }
        }

        let table = &mut tables[index];
        table.delete_blocked = deleted.refused;
        table.no_delete = deleted.harm().is_some();
        table.update_blocked = update_blocked;
        table.fixed = fixed;
    }
    messages
}

/// What happens to rows of a table.
#[derive(Clone, PartialEq)]
enum Change {
    Delete,
    Update(Vec<String>),
}

#[derive(Clone, PartialEq)]
struct Step<'a> {
    /// The name as SQL needs it.
    table: &'a str,
    change: Change,
    /// The column that has the user in it, if the rows all belong to them.
    owner: Option<&'a str>,
}

/// What a request does to other tables.
#[derive(Default)]
struct Reach {
    /// Whether a row can stop it.
    refused: bool,
    /// A table in which it changes rows that other users can have.
    others: Option<String>,
    /// A table in which it changes the owner of rows.
    disowned: Option<String>,
    /// A table in which a row that another user can have stops it.
    told: Option<String>,
    /// The tables that it reaches, and that are not published. Nobody has said
    /// whether their rows belong to users.
    unknown: Vec<String>,
}

impl Reach {
    /// Why the API must not have it.
    fn harm(&self) -> Option<String> {
        if let Some(other) = &self.others {
            return Some(format!(
                "it would also delete or change rows of {other}, which other users can have"
            ));
        }
        let other = self.disowned.as_ref()?;
        Some(format!(
            "it would also change the owner of rows of {other}; since PostgreSQL 15, a foreign key can leave it as it is, such as with `ON DELETE SET NULL (note_id)`"
        ))
    }

    /// About `DELETE`, or about `PATCH` with this column.
    fn messages(&self, table: &str, column: Option<&str>) -> Vec<String> {
        if let Some(harm) = self.harm() {
            return vec![match column {
                None => format!("note: no DELETE for {table}, because {harm}"),
                Some(column) => {
                    format!("note: PATCH for {table} leaves {column} out, because {harm}")
                }
            }];
        }
        let request = match column {
            None => format!("a DELETE for {table}"),
            Some(column) => format!("a PATCH for {table} that changes {column}"),
        };
        let mut messages = Vec::new();
        if let Some(other) = &self.told {
            messages.push(format!(
                "warning: {request} tells that a row of {other} refers to the row, which another user can have"
            ));
        }
        if !self.unknown.is_empty() {
            messages.push(format!(
                "warning: {request} also reaches the rows of {}, without a `--table`; if they belong to users, it can delete or change those of others, or tell that they exist",
                self.unknown.join(", ")
            ));
        }
        messages
    }
}

fn reach(table: &Table, change: &Change, tables: &[Table], links: &Links) -> Reach {
    let mut found = Reach::default();
    let mut steps: Vec<Step<'_>> = [&table.sql]
        .into_iter()
        .chain(&table.heirs)
        .map(|sql| Step {
            table: sql,
            change: with_computed(change.clone(), sql, links),
            owner: table.owner.as_deref(),
        })
        .collect();
    let mut next = 0;
    while let Some(step) = steps.get(next).cloned() {
        next += 1;
        let keys = links.keys.iter();
        for key in keys.filter(|key| key.enforced && key.referred == step.table) {
            let Some(effect) = effect(key, &step.change) else {
                continue;
            };
            let effect = effect.map(|change| with_computed(change, &key.table, links));
            found.refused |= effect.is_none();

            let mut pairs = key.columns.iter().zip(&key.referred_columns);
            let joined = pairs.find(|(_, referred)| step.owner == Some(referred));
            let joined = joined.map(|(column, _)| column);
            let sets = |column: &&String| matches!(&effect, Some(Change::Update(columns)) if columns.contains(*column));
            let mut owner = joined.filter(|column| !sets(column));
            match tables.iter().find(|table| table.sql == key.table) {
                Some(Table {
                    owner: Some(own), ..
                }) if owner != Some(own) => {
                    let table = match &effect {
                        None => &mut found.told,
                        Some(_) if joined == Some(own) => &mut found.disowned,
                        Some(_) => &mut found.others,
                    };
                    table.get_or_insert_with(|| key.table.clone());
                    owner = None;
                }
                None if owner.is_none() && !found.unknown.contains(&key.table) => {
                    found.unknown.push(key.table.clone());
                }
                _ => {}
            }
            if let Some(change) = effect {
                let step = Step {
                    table: &key.table,
                    change,
                    owner: owner.map(String::as_str),
                };
                if !steps.contains(&step) {
                    steps.push(step);
                }
            }
        }
    }
    found
}

/// Adds the columns that PostgreSQL computes from the changed ones.
fn with_computed(change: Change, table: &str, links: &Links) -> Change {
    let Change::Update(mut columns) = change else {
        return change;
    };
    for computed in links.computed.iter().filter(|c| c.table == table) {
        let changes = computed.sources.iter().any(|name| columns.contains(name));
        if changes && !columns.contains(&computed.column) {
            columns.push(computed.column.clone());
        }
    }
    Change::Update(columns)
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
