//! Follows the foreign keys from a published table to the rows of other tables
//! that a request deletes or changes, too.

use crate::code;
use crate::db::{Computed, ForeignKey, Links, Table};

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
    /// The key that passed the change on, by its place in `Links`.
    via: Option<usize>,
    /// Whether the new values come from the client.
    sent: bool,
}

/// What a request does to other tables.
#[derive(Default)]
struct Reach {
    /// Whether a row can stop it.
    refused: bool,
    /// A table in which it changes rows that other users can have.
    others: Option<String>,
    /// A table in which it changes the owner of rows, and whether a deleted row
    /// is the reason.
    disowned: Option<(String, bool)>,
    /// A table that gets the value of the client, and in which a rule or a key
    /// can lead it to a row of another user.
    meets: Option<String>,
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
        if let Some((other, deleted)) = &self.disowned {
            let advice = if *deleted {
                "since PostgreSQL 15, `ON DELETE SET NULL (column)` can leave the owner as it is"
            } else {
                "`ON UPDATE CASCADE` leaves the owner as it is"
            };
            return Some(format!(
                "it would also change the owner of rows of {other}; {advice}"
            ));
        }
        let other = self.meets.as_ref()?;
        Some(format!(
            "the change goes on to rows of {other}, in which a unique rule or a foreign key can lead it to rows that other users have"
        ))
    }

    /// Looks at the rules of the table that a changed value goes on to. That
    /// table did not get it from the client, so nobody has looked at it yet.
    fn meet(&mut self, step: &Step<'_>, tables: &[Table], links: &Links) {
        let (Change::Update(changed), Some(via), true) = (&step.change, step.via, step.sent) else {
            return;
        };
        let uses_one = |columns: &[String]| columns.iter().any(|column| changed.contains(column));
        // Everybody can see the rows of a shared table anyway.
        let is_shared = published(tables, step.table).is_some_and(|table| table.owner.is_none());
        if let Some(owner) = step.owner.filter(|_| !is_shared) {
            let mut rules = links.rules.iter().filter(|rule| rule.table == step.table);
            if rules.any(|rule| uses_one(&rule.columns) && !rule.same.iter().any(|c| c == owner)) {
                self.meets.get_or_insert_with(|| step.table.to_owned());
            }
        }

        let via = &links.keys[via];
        let keys = links.keys.iter();
        for key in keys.filter(|key| key.enforced && key.table == step.table) {
            let mut pairs = pairs(key).filter(|(column, _)| changed.contains(column));
            // This one leads to the row that the change comes from.
            let is_back = key.referred == via.referred
                && pairs.all(|pair| self::pairs(via).any(|other| other == pair));
            if is_back || !uses_one(&key.columns) {
                continue;
            }
            self.refused = true;
            let joins = |other: &str| {
                self::pairs(key).any(|(column, referred)| {
                    step.owner == Some(column.as_str()) && referred == other
                })
            };
            match published(tables, &key.referred) {
                Some(Table {
                    owner: Some(other), ..
                }) if !joins(other) => {
                    self.meets.get_or_insert_with(|| step.table.to_owned());
                }
                None if !key.is_copy()
                    && !self::pairs(key).any(|(c, other)| step.owner == Some(c) && c == other) =>
                {
                    self.reach_unknown(&key.referred);
                }
                _ => {}
            }
        }
    }

    fn reach_unknown(&mut self, table: &String) {
        if !self.unknown.contains(table) {
            self.unknown.push(table.clone());
        }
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

/// The published table that has the rows of this one.
fn published<'a>(tables: &'a [Table], sql: &str) -> Option<&'a Table> {
    let mut tables = tables.iter();
    tables.find(|table| table.sql == sql || table.heirs.iter().any(|heir| heir == sql))
}

/// The columns of the key, each with the one that it refers to.
fn pairs(key: &ForeignKey) -> impl Iterator<Item = (&String, &String)> {
    key.columns.iter().zip(&key.referred_columns)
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
            via: None,
            sent: true,
        })
        .collect();
    let mut next = 0;
    while let Some(step) = steps.get(next).cloned() {
        next += 1;
        found.meet(&step, tables, links);
        for (index, key) in links.keys.iter().enumerate() {
            if !key.enforced || key.referred != step.table {
                continue;
            }
            let Some(effect) = effect(key, &step.change) else {
                continue;
            };
            found.refused |= effect.refuses;
            let change = effect.change;
            let change = change.map(|change| with_computed(change, &key.table, links));

            let joined = pairs(key).find(|(_, referred)| step.owner == Some(referred));
            let joined = joined.map(|(column, _)| column);
            let sets = |column: &&String| matches!(&change, Some(Change::Update(columns)) if columns.contains(*column));
            let mut owner = joined.filter(|column| !sets(column));
            match published(tables, &key.table) {
                Some(Table {
                    owner: Some(own), ..
                }) if owner != Some(own) => {
                    let table = || key.table.clone();
                    if change.is_none() {
                        found.told.get_or_insert_with(table);
                    } else if joined == Some(own) {
                        let deleted = step.change == Change::Delete;
                        found.disowned.get_or_insert_with(|| (table(), deleted));
                    } else {
                        found.others.get_or_insert_with(table);
                    }
                    owner = None;
                }
                // Under another name, it may not be the user that the row belongs to. In
                // a partition, the key of the whole table is there, too.
                None if !key.in_partition
                    && owner.is_none_or(|column| step.owner != Some(column)) =>
                {
                    found.reach_unknown(&key.table);
                }
                _ => {}
            }

            let Some(change) = change else { continue };
            let step = Step {
                table: &key.table,
                change,
                owner: owner.map(String::as_str),
                via: Some(index),
                sent: step.sent && effect.passes_on,
            };
            let moved = is_moved(&step, links).then(|| Step {
                change: Change::Delete,
                ..step.clone()
            });
            for step in [Some(step), moved].into_iter().flatten() {
                if !steps.contains(&step) {
                    steps.push(step);
                }
            }
        }
    }
    found
}

/// Whether the change can move the rows to another partition, which deletes them
/// from theirs.
fn is_moved(step: &Step<'_>, links: &Links) -> bool {
    let Change::Update(changed) = &step.change else {
        return false;
    };
    let mut tables = links.partitioned.iter().filter(|t| t.table == step.table);
    tables.any(|table| table.columns.iter().any(|c| changed.contains(c)))
}

/// Adds the columns that PostgreSQL computes from the changed ones.
fn with_computed(change: Change, table: &str, links: &Links) -> Change {
    let Change::Update(mut columns) = change else {
        return change;
    };
    let computed = links.computed.iter().filter(|c| c.table == table);
    for Computed {
        column, sources, ..
    } in computed
    {
        if sources.iter().any(|name| columns.contains(name)) && !columns.contains(column) {
            columns.push(column.clone());
        }
    }
    Change::Update(columns)
}

/// What a foreign key does to the rows that refer to changed ones.
struct Effect {
    /// `None` if it refuses the change.
    change: Option<Change>,
    refuses: bool,
    /// Whether the rows get the new value, and not `null` or a default.
    passes_on: bool,
}

/// `None` if the change does not matter to the key.
fn effect(key: &ForeignKey, change: &Change) -> Option<Effect> {
    let (action, cascaded, set) = match change {
        Change::Delete => (&key.on_delete, Change::Delete, &key.set_columns),
        Change::Update(changed) => {
            let columns: Vec<String> = pairs(key)
                .filter(|(_, referred)| changed.contains(referred))
                .map(|(column, _)| column.clone())
                .collect();
            if columns.is_empty() {
                return None;
            }
            (&key.on_update, Change::Update(columns), &key.columns)
        }
    };
    Some(match &**action {
        "c" => Effect {
            change: Some(cascaded),
            refuses: false,
            passes_on: true,
        },
        "n" | "d" => Effect {
            change: Some(Change::Update(set.clone())),
            // No row has to have the default. A column without one is `null`, which is fine.
            refuses: action == "d" && set.iter().all(|column| key.defaults.contains(column)),
            passes_on: false,
        },
        _ => Effect {
            change: None,
            refuses: true,
            passes_on: false,
        },
    })
}
