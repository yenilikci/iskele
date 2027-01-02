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
    /// The columns that `PATCH` changes and other rows can stop it from.
    pub(crate) update_blocked: Vec<String>,
    /// The columns that the user left out.
    pub(crate) hidden: Vec<String>,
    /// One of them that a new row cannot do without.
    pub(crate) hidden_required: Option<String>,
    /// The column that says which user a row belongs to.
    pub(crate) owner: Option<String>,
    /// The columns that PostgreSQL computes, also the hidden ones, and those
    /// that each comes from.
    pub(crate) computed: Vec<(String, Vec<String>)>,
    /// The tables that inherit from this one, as SQL needs their names. A query
    /// of this table finds their rows, too.
    pub(crate) heirs: Vec<String>,
    /// Whether the API leaves `DELETE` out, because it would reach the rows of
    /// other users.
    pub(crate) no_delete: bool,
    /// The columns that `PATCH` leaves out for the same reason.
    pub(crate) fixed: Vec<String>,
}

impl Table {
    pub(crate) fn owner(&self) -> Option<&Column> {
        let name = self.owner.as_ref()?;
        self.columns.iter().find(|column| column.name == *name)
    }

    /// The column, and if PostgreSQL computes it, those that it comes from.
    pub(crate) fn sources<'a>(&'a self, column: &'a str) -> impl Iterator<Item = &'a str> {
        let computed = self.computed.iter().filter(move |(name, _)| name == column);
        computed
            .flat_map(|(_, sources)| sources)
            .map(String::as_str)
            .chain([column])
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
    Unique {
        /// Whether a foreign key cannot refer to the columns, because PostgreSQL
        /// can check the rule later.
        deferrable: bool,
    },
    /// A unique index on expressions or on a part of the rows, or an `EXCLUDE`.
    /// Only rows with the same values in these columns can conflict.
    Conflict(Vec<String>),
    /// The table that the row refers to.
    ForeignKey(String),
    /// The SQL of the rule.
    Check(String),
}

/// A foreign key between any two tables of the database. The names of the tables
/// and of the constraint are as SQL needs them.
#[derive(Debug, sqlx::FromRow)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each one is a fact of its own about the constraint"
)]
pub(crate) struct ForeignKey {
    pub(crate) name: String,
    pub(crate) table: String,
    pub(crate) columns: Vec<String>,
    pub(crate) columns_sql: Vec<String>,
    pub(crate) referred: String,
    /// In the order of `columns`.
    pub(crate) referred_columns: Vec<String>,
    pub(crate) referred_columns_sql: Vec<String>,
    /// As in `pg_constraint`: `a` is no action, `r` is `RESTRICT`, `c` is
    /// `CASCADE`, `n` is `SET NULL` and `d` is `SET DEFAULT`.
    pub(crate) on_delete: String,
    pub(crate) on_update: String,
    /// What `SET NULL` and `SET DEFAULT` set if the other row is deleted.
    pub(crate) set_columns: Vec<String>,
    /// Those of `columns` that have a default.
    pub(crate) defaults: Vec<String>,
    /// Since PostgreSQL 18, a constraint can be there only to be read.
    pub(crate) enforced: bool,
    /// Whether it is about a time, which needs PostgreSQL 18, too.
    pub(crate) period: bool,
    pub(crate) match_full: bool,
    pub(crate) deferrable: bool,
    pub(crate) deferred: bool,
    pub(crate) validated: bool,
    /// Whether PostgreSQL made it for a partition, from the one of the whole table.
    pub(crate) inherited: bool,
    /// Whether that is in the partition, so its table is a part of another one.
    pub(crate) in_partition: bool,
}

impl ForeignKey {
    /// Whether this is only a copy for a partition of the referred table. The
    /// key to the whole table is there, too.
    pub(crate) fn is_copy(&self) -> bool {
        self.inherited && !self.in_partition
    }
}

/// A unique index or an `EXCLUDE`, of any table.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct UniqueRule {
    /// The name as SQL needs it.
    pub(crate) table: String,
    /// The columns that it uses, also in an expression.
    pub(crate) columns: Vec<String>,
    /// Only rows with the same values in these columns can conflict.
    pub(crate) same: Vec<String>,
}

/// Before PostgreSQL 15, changing such a column can move the row to another
/// partition, and the foreign keys then see that it is deleted.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct Partitioned {
    /// The name as SQL needs it.
    pub(crate) table: String,
    pub(crate) columns: Vec<String>,
}

/// A column that PostgreSQL computes, and those that it comes from.
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct Computed {
    /// The name as SQL needs it.
    pub(crate) table: String,
    pub(crate) column: String,
    pub(crate) sources: Vec<String>,
}

/// How a change of one column or row reaches others, in the whole database. A
/// change can reach a published table through others that are not.
#[derive(Debug)]
pub(crate) struct Links {
    pub(crate) keys: Vec<ForeignKey>,
    pub(crate) computed: Vec<Computed>,
    pub(crate) rules: Vec<UniqueRule>,
    pub(crate) partitioned: Vec<Partitioned>,
}

pub(crate) async fn links(db: &mut PgConnection) -> Result<Links, sqlx::Error> {
    Ok(Links {
        keys: foreign_keys(db).await?,
        computed: computed(db).await?,
        rules: unique_rules(db).await?,
        partitioned: partitioned(db).await?,
    })
}

async fn unique_rules(db: &mut PgConnection) -> Result<Vec<UniqueRule>, sqlx::Error> {
    sqlx::query_as(
        "SELECT quote_ident(n.nspname) || '.' || quote_ident(c.relname) AS table,
            ARRAY(
                SELECT a.attname::text FROM pg_attribute a
                WHERE a.attrelid = c.oid AND a.attnum = ANY (i.indkey::int2[])
                UNION
                SELECT a.attname::text
                FROM pg_depend d
                JOIN pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
                WHERE d.classid = 'pg_class'::regclass AND d.objid = i.indexrelid
                    AND d.refclassid = 'pg_class'::regclass AND d.refobjid = c.oid
                    AND a.attnum > 0
            ) AS columns,
            ARRAY(
                SELECT a.attname::text
                FROM unnest(i.indkey::int2[], x.conexclop) WITH ORDINALITY
                    AS k(number, operator, position)
                JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = k.number
                LEFT JOIN pg_operator o ON o.oid = k.operator
                WHERE k.position <= i.indnkeyatts AND (x.oid IS NULL OR o.oprname = '=')
            ) AS same
        FROM pg_index i
        JOIN pg_class c ON c.oid = i.indrelid JOIN pg_namespace n ON n.oid = c.relnamespace
        LEFT JOIN pg_constraint x ON x.conindid = i.indexrelid AND x.contype = 'x'
        WHERE (i.indisunique OR x.oid IS NOT NULL) AND c.relkind IN ('r', 'p')
            AND n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\\_%'
        ORDER BY 1",
    )
    .fetch_all(db)
    .await
}

async fn partitioned(db: &mut PgConnection) -> Result<Vec<Partitioned>, sqlx::Error> {
    sqlx::query_as(
        "SELECT quote_ident(n.nspname) || '.' || quote_ident(c.relname) AS table,
            ARRAY(
                SELECT a.attname::text FROM pg_attribute a
                WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
                    -- 0 is an expression, which can use any column.
                    AND (a.attnum = ANY (p.partattrs::int2[]) OR 0 = ANY (p.partattrs::int2[]))
            ) AS columns
        FROM pg_partitioned_table p
        JOIN pg_class c ON c.oid = p.partrelid JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE current_setting('server_version_num')::int < 150000
        ORDER BY 1",
    )
    .fetch_all(db)
    .await
}

async fn computed(db: &mut PgConnection) -> Result<Vec<Computed>, sqlx::Error> {
    sqlx::query_as(
        "SELECT quote_ident(n.nspname) || '.' || quote_ident(c.relname) AS table,
            a.attname::text AS column, array_agg(DISTINCT s.attname::text) AS sources
        FROM pg_attribute a
        JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace
        JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
        -- Since PostgreSQL 15 the expression depends on the columns, before it the column.
        JOIN pg_depend p ON p.classid = 'pg_attrdef'::regclass AND p.objid = d.oid
            OR p.classid = 'pg_class'::regclass AND p.objid = a.attrelid AND p.objsubid = a.attnum
        JOIN pg_attribute s ON s.attrelid = p.refobjid AND s.attnum = p.refobjsubid
        WHERE a.attgenerated <> '' AND p.refclassid = 'pg_class'::regclass
            AND p.refobjid = a.attrelid AND p.refobjsubid > 0 AND p.refobjsubid <> a.attnum
        GROUP BY 1, 2
        ORDER BY 1, 2",
    )
    .fetch_all(db)
    .await
}

async fn foreign_keys(db: &mut PgConnection) -> Result<Vec<ForeignKey>, sqlx::Error> {
    sqlx::query_as(
        "SELECT quote_ident(c.conname) AS name,
            quote_ident(tn.nspname) || '.' || quote_ident(t.relname) AS table,
            own.names AS columns, own.sql AS columns_sql,
            quote_ident(rn.nspname) || '.' || quote_ident(r.relname) AS referred,
            other.names AS referred_columns, other.sql AS referred_columns_sql,
            c.confdeltype::text AS on_delete, c.confupdtype::text AS on_update,
            -- The older versions do not have these columns of the catalog.
            CASE WHEN jsonb_typeof(to_jsonb(c) -> 'confdelsetcols') = 'array' THEN ARRAY(
                SELECT a.attname::text
                FROM jsonb_array_elements_text(to_jsonb(c) -> 'confdelsetcols') AS s(number)
                JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = s.number::int2
            ) ELSE own.names END AS set_columns,
            ARRAY(
                SELECT a.attname::text
                FROM pg_attrdef d
                JOIN pg_attribute a ON a.attrelid = d.adrelid AND a.attnum = d.adnum
                WHERE d.adrelid = c.conrelid AND d.adnum = ANY (c.conkey)
            ) AS defaults,
            to_jsonb(c) ->> 'conenforced' IS DISTINCT FROM 'false' AS enforced,
            to_jsonb(c) ->> 'conperiod' IS NOT DISTINCT FROM 'true' AS period,
            c.confmatchtype = 'f' AS match_full,
            c.condeferrable AS deferrable, c.condeferred AS deferred,
            c.convalidated AS validated, c.conparentid <> 0 AS inherited,
            c.conparentid <> 0 AND t.relispartition AS in_partition
        FROM pg_constraint c
        JOIN pg_class t ON t.oid = c.conrelid JOIN pg_namespace tn ON tn.oid = t.relnamespace
        JOIN pg_class r ON r.oid = c.confrelid JOIN pg_namespace rn ON rn.oid = r.relnamespace
        CROSS JOIN LATERAL (
            SELECT array_agg(a.attname::text ORDER BY k.position) AS names,
                array_agg(quote_ident(a.attname) ORDER BY k.position) AS sql
            FROM unnest(c.conkey) WITH ORDINALITY AS k(number, position)
            JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = k.number
        ) own
        CROSS JOIN LATERAL (
            SELECT array_agg(a.attname::text ORDER BY k.position) AS names,
                array_agg(quote_ident(a.attname) ORDER BY k.position) AS sql
            FROM unnest(c.confkey) WITH ORDINALITY AS k(number, position)
            JOIN pg_attribute a ON a.attrelid = c.confrelid AND a.attnum = k.number
        ) other
        WHERE c.contype = 'f'
        ORDER BY 2, 1",
    )
    .fetch_all(db)
    .await
}

/// Whether `ON DELETE SET NULL` can name the columns that it sets.
pub(crate) async fn can_set_some(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT current_setting('server_version_num')::int >= 150000")
        .fetch_one(db)
        .await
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
    links: &Links,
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

    let computed = links.computed.iter().filter(|column| column.table == sql);
    let computed = computed
        .map(|column| (column.column.clone(), column.sources.clone()))
        .collect();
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

    Ok(Table {
        name: name.to_owned(),
        sql,
        comment,
        key,
        columns,
        constraints,
        delete_blocked: false,
        update_blocked: Vec::new(),
        hidden,
        hidden_required,
        owner: None,
        computed,
        heirs: heirs(db, oid).await?,
        no_delete: false,
        fixed: Vec::new(),
    })
}

/// The tables that inherit from this one, also through others.
async fn heirs(db: &mut PgConnection, oid: i64) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH RECURSIVE heirs(oid) AS (
            SELECT inhrelid FROM pg_inherits WHERE inhparent = $1::int8::oid
            UNION
            SELECT i.inhrelid FROM pg_inherits i JOIN heirs h ON i.inhparent = h.oid
        )
        SELECT quote_ident(n.nspname) || '.' || quote_ident(c.relname)
        FROM heirs h
        JOIN pg_class c ON c.oid = h.oid JOIN pg_namespace n ON n.oid = c.relnamespace
        ORDER BY 1",
    )
    .bind(oid)
    .fetch_all(db)
    .await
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
                matches!(index.rule, Rule::Unique { .. }) && index.columns.iter().all(fits)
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
    type Row = (String, bool, bool, bool, Vec<String>, Vec<String>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT c.relname::text, i.indisprimary, NOT i.indimmediate,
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
        .map(|(name, primary, deferrable, simple, mut columns, used)| {
            let rule = if simple {
                Rule::Unique { deferrable }
            } else {
                let same = columns.clone();
                columns.extend(used);
                Rule::Conflict(same)
            };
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
    type Row = (
        String,
        String,
        Vec<String>,
        Vec<String>,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT c.conname::text, c.contype::text,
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
            ),
            ARRAY(
                SELECT a.attname::text
                FROM unnest(c.conkey, c.conexclop) AS k(number, operator)
                JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = k.number
                JOIN pg_operator o ON o.oid = k.operator
                WHERE o.oprname = '='
            ),
            r.relname::text, pg_get_expr(c.conbin, c.conrelid)
        FROM pg_constraint c LEFT JOIN pg_class r ON r.oid = c.confrelid
        WHERE c.conrelid = $1::int8::oid AND c.contype IN ('f', 'c', 'x')
            -- PostgreSQL 18 has constraints that it does not enforce.
            AND to_jsonb(c) ->> 'conenforced' IS DISTINCT FROM 'false'
        ORDER BY 1",
    )
    .bind(oid)
    .fetch_all(db)
    .await?;

    let mut constraints = Vec::new();
    for (name, contype, used, same, referred, check) in rows {
        let rule = match (contype.as_str(), referred, check) {
            ("f", Some(table), _) => Rule::ForeignKey(table),
            ("c", _, Some(sql)) => {
                if limit_columns(&sql, columns) {
                    continue;
                }
                Rule::Check(sql)
            }
            _ => Rule::Conflict(same),
        };
        constraints.push(Constraint {
            name,
            columns: used,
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
            // Nobody sends a value for a column that only the database sets.
            column.name == limit.column
                && !column.read_only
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
