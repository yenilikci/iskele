//! Reads the tables of a database.

use sqlx::postgres::PgConnection;

use crate::Error;
use crate::check::{is_clock, limits};
use crate::name::type_name;

/// What the generated code has to know about a table.
#[derive(Debug)]
pub(crate) struct Table {
    pub(crate) name: String,
    /// The name as SQL needs it, with the schema.
    pub(crate) sql: String,
    pub(crate) comment: Option<String>,
    /// The names of the columns that find one row.
    pub(crate) key: Vec<String>,
    pub(crate) columns: Vec<Column>,
    pub(crate) constraints: Vec<Constraint>,
    /// Whether other rows can stop a row from being deleted.
    pub(crate) delete_blocked: bool,
    /// Columns that other tables refer to in a way that can stop a change.
    pub(crate) update_blocked: Vec<String>,
    /// The columns that the user left out.
    pub(crate) hidden: Vec<String>,
    /// One of them that a new row cannot do without.
    pub(crate) hidden_required: Option<String>,
    /// The column that says which user a row belongs to.
    pub(crate) owner: Option<String>,
}

impl Table {
    pub(crate) fn owner(&self) -> Option<&Column> {
        let name = self.owner.as_ref()?;
        self.columns.iter().find(|column| column.name == *name)
    }
}

#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each one is a fact of its own about the column"
)]
pub(crate) struct Column {
    pub(crate) name: String,
    /// The name as SQL needs it.
    pub(crate) sql: String,
    pub(crate) kind: Kind,
    /// The SQL type that a parameter needs, if the one that `sqlx` sends is wrong.
    pub(crate) cast: Option<String>,
    pub(crate) nullable: bool,
    /// The default as SQL.
    pub(crate) default: Option<String>,
    /// Whether an index finds the rows with a value of this column.
    pub(crate) indexed: bool,
    /// Whether the value is in an index that refuses long ones.
    pub(crate) size_limited: bool,
    /// Whether only the database sets it.
    pub(crate) read_only: bool,
    pub(crate) comment: Option<String>,
    /// Limits of the number, or of the length of the text.
    pub(crate) min: Option<i64>,
    pub(crate) max: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    Bool,
    I16,
    I32,
    I64,
    F32,
    F64,
    Text,
    Uuid,
    Timestamptz,
    Timestamp,
    Date,
    Time,
    Numeric,
    Json,
    Jsonb,
    /// Base64 in the API.
    Bytes,
    Enum(EnumType),
    Array(Box<Kind>),
}

impl Kind {
    /// Whether a value fits into a URL.
    pub(crate) fn is_simple(&self) -> bool {
        !matches!(
            self,
            Self::Array(_) | Self::Json | Self::Jsonb | Self::Bytes
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EnumType {
    /// The name as SQL needs it, with the schema if it is not `public`.
    pub(crate) sql: String,
    pub(crate) labels: Vec<String>,
    /// The name of the type in Rust.
    pub(crate) rust: String,
}

/// A rule that only the database can check.
#[derive(Debug)]
pub(crate) struct Constraint {
    pub(crate) name: String,
    /// The columns that it uses, also in an expression.
    pub(crate) columns: Vec<String>,
    pub(crate) rule: Rule,
}

#[derive(Debug)]
pub(crate) enum Rule {
    /// No two rows have the same values.
    Unique,
    /// A unique index on expressions or on a part of the rows, or an `EXCLUDE`.
    Conflict,
    /// The row that the row refers to.
    ForeignKey(Reference),
    /// The SQL of the rule.
    Check(String),
}

#[derive(Debug)]
pub(crate) struct Reference {
    /// The name of the table.
    pub(crate) table: String,
    /// The same as SQL needs it, with the schema.
    pub(crate) sql: String,
    /// Its columns, in the order of those of the constraint.
    pub(crate) columns: Vec<String>,
    /// The name of the constraint as SQL needs it.
    pub(crate) constraint: String,
    /// The constraint as SQL, from `FOREIGN KEY` on.
    pub(crate) definition: String,
}

/// The names of all tables, with the schema if it is not `public`. Not those with
/// partitions: their errors have the names of the partitions.
pub(crate) async fn table_names(db: &mut PgConnection) -> Result<Vec<String>, Error> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT n.nspname::text, c.relname::text
        FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE c.relkind = 'r' AND NOT c.relispartition
            AND n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\\_%'
        ORDER BY 1, 2",
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(schema, name)| match schema.as_str() {
            "public" => name,
            _ => format!("{schema}.{name}"),
        })
        .collect())
}

/// Reads one table. `name` can have a schema in front. `hide` has columns with
/// the same name in front.
pub(crate) async fn table(
    db: &mut PgConnection,
    name: &str,
    hide: &[String],
) -> Result<Table, Error> {
    // Without a search path, PostgreSQL writes every name with its schema.
    sqlx::query("SET search_path TO ''")
        .execute(&mut *db)
        .await?;

    let full_name = name;
    let (schema, name) = name.split_once('.').unwrap_or(("public", name));
    let found: Option<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT c.oid::int8, quote_ident(n.nspname) || '.' || quote_ident(c.relname),
            obj_description(c.oid, 'pg_class')
        FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind = 'r'",
    )
    .bind(schema)
    .bind(name)
    .fetch_optional(&mut *db)
    .await?;
    let Some((oid, sql, comment)) = found else {
        return Err(Error::NoTable(format!("{schema}.{name}")));
    };

    let (hidden, shown): (Vec<_>, Vec<_>) = raw_columns(db, oid)
        .await?
        .into_iter()
        .partition(|column| hide.contains(&format!("{full_name}.{}", column.name)));
    let hidden_required = hidden
        .iter()
        .find(|column| column.not_null && !column.generated && column.default_sql.is_none())
        .map(|column| column.name.clone());
    let hidden: Vec<String> = hidden.into_iter().map(|column| column.name).collect();
    let mut columns = shown
        .into_iter()
        .map(|column| self::column(column, full_name))
        .collect::<Result<Vec<_>, _>>()?;
    let mut constraints = unique_indexes(db, oid).await?;
    let Some(key) = key(&constraints, &columns) else {
        return Err(Error::NoKey(sql));
    };
    if let Some(key) = key.iter().find(|key| hidden.contains(key)) {
        return Err(Error::HiddenKey(format!("{full_name}.{key}")));
    }
    if columns
        .iter()
        .any(|c| key.contains(&c.name) && !c.kind.is_simple())
    {
        return Err(Error::NoKey(sql));
    }
    let mut constraints: Vec<Constraint> = constraints.drain(..).map(|(index, _)| index).collect();
    constraints.extend(other_constraints(db, oid, &mut columns).await?);
    let indexed = indexed_columns(db, oid).await?;
    for column in &mut columns {
        if let Some((_, first, limited)) = indexed.iter().find(|(name, ..)| *name == column.name) {
            (column.indexed, column.size_limited) = (*first, *limited);
        }
    }

    let (delete_blocked, update_blocked): (bool, Vec<String>) = sqlx::query_as(
        "WITH RECURSIVE enforced AS (
            -- Before PostgreSQL 18 there is no such column, and every constraint is enforced.
            SELECT * FROM pg_constraint c
            WHERE to_jsonb(c) ->> 'conenforced' IS DISTINCT FROM 'false'
        ), deleted(oid) AS (
            SELECT $1::int8::oid
            UNION
            SELECT c.conrelid FROM enforced c JOIN deleted d ON c.confrelid = d.oid
            WHERE c.contype = 'f' AND c.confdeltype = 'c'
        )
        SELECT
            EXISTS (
                SELECT 1 FROM enforced c JOIN deleted d ON c.confrelid = d.oid
                WHERE c.contype = 'f' AND c.confdeltype IN ('a', 'r')
            ),
            ARRAY(
                SELECT DISTINCT a.attname::text
                FROM enforced c
                JOIN pg_attribute a ON a.attrelid = c.confrelid AND a.attnum = ANY (c.confkey)
                WHERE c.contype = 'f' AND c.confrelid = $1::int8::oid
                    AND c.confupdtype IN ('a', 'r')
            )",
    )
    .bind(oid)
    .fetch_one(db)
    .await?;

    Ok(Table {
        name: name.to_owned(),
        sql,
        comment,
        key,
        columns,
        constraints,
        delete_blocked,
        update_blocked,
        hidden,
        hidden_required,
        owner: None,
    })
}

#[derive(sqlx::FromRow)]
struct RawColumn {
    name: String,
    sql: String,
    type_name: String,
    /// The type as SQL.
    type_sql: String,
    /// Set if the type is an array.
    element: Option<String>,
    labels: Vec<String>,
    not_null: bool,
    /// Set if the column is an identity or a generated column.
    generated: bool,
    default_sql: Option<String>,
    max_length: Option<i32>,
    comment: Option<String>,
}

async fn raw_columns(db: &mut PgConnection, oid: i64) -> Result<Vec<RawColumn>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.attname::text AS name, quote_ident(a.attname) AS sql,
            t.typname::text AS type_name,
            format_type(t.oid, NULL) AS type_sql, e.typname::text AS element,
            ARRAY(
                SELECT enumlabel::text FROM pg_enum WHERE enumtypid = t.oid ORDER BY enumsortorder
            ) AS labels,
            a.attnotnull AS not_null,
            a.attidentity <> '' OR a.attgenerated <> '' AS generated,
            pg_get_expr(d.adbin, d.adrelid) AS default_sql,
            CASE WHEN t.typname IN ('varchar', 'bpchar') AND a.atttypmod > 4
                THEN a.atttypmod - 4 END AS max_length,
            col_description(a.attrelid, a.attnum) AS comment
        FROM pg_attribute a
        JOIN pg_type t ON t.oid = a.atttypid
        LEFT JOIN pg_type e ON e.oid = t.typelem AND t.typcategory = 'A'
        LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
        WHERE a.attrelid = $1::int8::oid AND a.attnum > 0 AND NOT a.attisdropped
        ORDER BY a.attnum",
    )
    .bind(oid)
    .fetch_all(db)
    .await
}

fn column(row: RawColumn, table: &str) -> Result<Column, Error> {
    let kind = match &row.element {
        Some(element) => scalar(element)
            .filter(|kind| *kind != Kind::Bytes)
            .map(|kind| Kind::Array(Box::new(kind))),
        None if !row.labels.is_empty() => Some(Kind::Enum(EnumType {
            sql: row
                .type_sql
                .strip_prefix("public.")
                .unwrap_or(&row.type_sql)
                .to_owned(),
            labels: row.labels,
            rust: type_name(&row.type_name),
        })),
        None => scalar(&row.type_name),
    };
    let cast = match row.type_name.as_str() {
        // As text, these would compare in another way than the column does.
        "bpchar" => Some("bpchar".to_owned()),
        "citext" => Some(row.type_sql),
        // `sqlx` sends every JSON value as `jsonb`.
        "json" => Some("json".to_owned()),
        _ => None,
    };
    let default = row.default_sql.filter(|_| !row.generated);
    Ok(Column {
        read_only: row.generated || default.as_deref().is_some_and(set_by_database),
        kind: kind.ok_or_else(|| Error::Type {
            column: format!("{table}.{}", row.name),
            kind: row.type_name,
        })?,
        name: row.name,
        sql: row.sql,
        cast,
        nullable: !row.not_null,
        indexed: false,
        size_limited: false,
        default,
        comment: row.comment,
        min: None,
        max: row.max_length.map(i64::from),
    })
}

fn scalar(name: &str) -> Option<Kind> {
    Some(match name {
        "bool" => Kind::Bool,
        "int2" => Kind::I16,
        "int4" => Kind::I32,
        "int8" => Kind::I64,
        "float4" => Kind::F32,
        "float8" => Kind::F64,
        "text" | "varchar" | "bpchar" | "citext" => Kind::Text,
        "uuid" => Kind::Uuid,
        "timestamptz" => Kind::Timestamptz,
        "timestamp" => Kind::Timestamp,
        "date" => Kind::Date,
        "time" => Kind::Time,
        "numeric" => Kind::Numeric,
        "json" => Kind::Json,
        "jsonb" => Kind::Jsonb,
        "bytea" => Kind::Bytes,
        _ => return None,
    })
}

/// A clock or a sequence, such as in a `created_at` column. A client that
/// could set these could lie about them.
fn set_by_database(default: &str) -> bool {
    is_clock(default) || default.starts_with("nextval(")
}

/// The columns that find one row. Without a primary key, a unique index does
/// the same if its columns are never `null`.
fn key(indexes: &[(Constraint, bool)], columns: &[Column]) -> Option<Vec<String>> {
    let fits = |name: &String| {
        let column = columns.iter().find(|column| column.name == *name);
        column.is_some_and(|column| !column.nullable && column.kind.is_simple())
    };
    let primary = indexes.iter().find(|(_, primary)| *primary);
    let (key, _) = primary.or_else(|| {
        indexes
            .iter()
            .filter(|(index, _)| {
                matches!(index.rule, Rule::Unique) && index.columns.iter().all(fits)
            })
            .min_by_key(|(index, _)| index.columns.len())
    })?;
    Some(key.columns.clone())
}

/// The unique indexes, and whether each is the primary key.
async fn unique_indexes(
    db: &mut PgConnection,
    oid: i64,
) -> Result<Vec<(Constraint, bool)>, sqlx::Error> {
    type Row = (String, bool, bool, Vec<String>, Vec<String>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT c.relname::text, i.indisprimary,
            i.indexprs IS NULL AND i.indpred IS NULL,
            ARRAY(
                SELECT a.attname::text
                FROM unnest(i.indkey::int2[]) WITH ORDINALITY AS k(number, position)
                JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.number
                WHERE k.position <= i.indnkeyatts
                ORDER BY k.position
            ),
            -- The columns in its expressions and its `WHERE`, too.
            ARRAY(
                SELECT a.attname::text
                FROM pg_depend d
                JOIN pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
                WHERE d.classid = 'pg_class'::regclass AND d.objid = i.indexrelid
                    AND d.refclassid = 'pg_class'::regclass AND d.refobjid = i.indrelid
                    AND a.attnum > 0
            )
        FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
        WHERE i.indrelid = $1::int8::oid AND i.indisunique
        ORDER BY 1",
    )
    .bind(oid)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, primary, simple, mut columns, used)| {
            let rule = if simple { Rule::Unique } else { Rule::Conflict };
            if !simple {
                columns.extend(used);
            }
            let index = Constraint {
                name,
                columns,
                rule,
            };
            (index, primary)
        })
        .collect())
}

/// The columns in an index: whether one comes first in an index of all rows, and
/// whether one holds the whole value, which can then be too long for it.
async fn indexed_columns(
    db: &mut PgConnection,
    oid: i64,
) -> Result<Vec<(String, bool, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.attname::text,
            bool_or(a.attnum = i.indkey[0] AND i.indisvalid AND i.indpred IS NULL
                AND m.amname IN ('btree', 'hash')),
            bool_or(m.amname NOT IN ('hash', 'gin'))
        FROM pg_index i
        JOIN pg_class c ON c.oid = i.indexrelid
        JOIN pg_am m ON m.oid = c.relam
        JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY (i.indkey::int2[])
        WHERE i.indrelid = $1::int8::oid
        GROUP BY 1",
    )
    .bind(oid)
    .fetch_all(db)
    .await
}

/// The foreign keys and checks. A simple check becomes a limit of its column instead.
async fn other_constraints(
    db: &mut PgConnection,
    oid: i64,
    columns: &mut [Column],
) -> Result<Vec<Constraint>, sqlx::Error> {
    #[derive(sqlx::FromRow)]
    struct Row {
        name: String,
        contype: String,
        used: Vec<String>,
        referred: Option<String>,
        referred_sql: Option<String>,
        referred_columns: Vec<String>,
        name_sql: String,
        definition: String,
        check_sql: Option<String>,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT c.conname::text AS name, c.contype::text AS contype,
            ARRAY(
                SELECT a.attname::text
                FROM unnest(c.conkey) WITH ORDINALITY AS k(number, position)
                JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = k.number
                ORDER BY k.position
            ) || ARRAY(
                -- The columns in the expressions and the `WHERE` of an `EXCLUDE`.
                SELECT a.attname::text
                FROM pg_depend d
                JOIN pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
                WHERE c.contype = 'x' AND d.classid = 'pg_class'::regclass
                    AND d.objid = c.conindid AND d.refclassid = 'pg_class'::regclass
                    AND d.refobjid = c.conrelid AND a.attnum > 0
            ) AS used,
            r.relname::text AS referred,
            quote_ident(n.nspname) || '.' || quote_ident(r.relname) AS referred_sql,
            ARRAY(
                SELECT a.attname::text
                FROM unnest(c.confkey) WITH ORDINALITY AS k(number, position)
                JOIN pg_attribute a ON a.attrelid = c.confrelid AND a.attnum = k.number
                ORDER BY k.position
            ) AS referred_columns,
            quote_ident(c.conname) AS name_sql, pg_get_constraintdef(c.oid) AS definition,
            pg_get_expr(c.conbin, c.conrelid) AS check_sql
        FROM pg_constraint c
        LEFT JOIN pg_class r ON r.oid = c.confrelid
        LEFT JOIN pg_namespace n ON n.oid = r.relnamespace
        WHERE c.conrelid = $1::int8::oid AND c.contype IN ('f', 'c', 'x')
            -- PostgreSQL 18 has constraints that it does not enforce.
            AND to_jsonb(c) ->> 'conenforced' IS DISTINCT FROM 'false'
        ORDER BY 1",
    )
    .bind(oid)
    .fetch_all(db)
    .await?;

    let mut constraints = Vec::new();
    for row in rows {
        let rule = match (row.contype.as_str(), row.referred, row.check_sql) {
            ("f", Some(table), _) => Rule::ForeignKey(Reference {
                table,
                sql: row.referred_sql.unwrap_or_default(),
                columns: row.referred_columns,
                constraint: row.name_sql,
                definition: row.definition,
            }),
            ("c", _, Some(sql)) => {
                if limit_columns(&sql, columns) {
                    continue;
                }
                Rule::Check(sql)
            }
            _ => Rule::Conflict,
        };
        constraints.push(Constraint {
            name: row.name,
            columns: row.used,
            rule,
        });
    }
    Ok(constraints)
}

/// Turns a check into limits of columns. Returns whether that says all of it.
fn limit_columns(sql: &str, columns: &mut [Column]) -> bool {
    let Some(limits) = limits(sql) else {
        return false;
    };
    let fits = limits.iter().all(|limit| {
        columns.iter().any(|column| {
            column.name == limit.column
                && match column.kind {
                    // PostgreSQL does not count the spaces at the end of a `char(n)`.
                    Kind::Text => limit.of_length && column.cast.as_deref() != Some("bpchar"),
                    Kind::I16 | Kind::I32 | Kind::I64 => !limit.of_length,
                    _ => false,
                }
        })
    });
    if fits {
        for limit in limits {
            for column in columns.iter_mut().filter(|c| c.name == limit.column) {
                column.min = column.min.max(limit.min);
                column.max = match (column.max, limit.max) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
            }
        }
    }
    fits
}
