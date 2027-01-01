//! Reads the SQL of a table: the simple `CHECK` rules, so that they become
//! validation rules, and the defaults that are a clock.

use sqlparser::ast::{
    BinaryOperator, DateTimeField, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments,
    UnaryOperator, Value,
};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

/// A limit on a number, or on the length of a text. Both ends are included.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Limit {
    pub(crate) column: String,
    pub(crate) of_length: bool,
    pub(crate) min: Option<i64>,
    pub(crate) max: Option<i64>,
}

/// The limits that a rule consists of. `None` if there is anything else in it:
/// then only the database can check the rule.
pub(crate) fn limits(sql: &str) -> Option<Vec<Limit>> {
    let mut limits = Vec::new();
    collect(&parse(sql)?, &mut limits)?;
    Some(limits)
}

/// Whether a default is the current time, also in another type or time zone.
/// A time that is only based on it, such as `now() + '7 days'` or the first day
/// of this month, is not: a client can have a reason to choose another one.
pub(crate) fn is_clock(sql: &str) -> bool {
    // `sqlparser` does not know this time zone, which is new in PostgreSQL 17.
    parse(&sql.replace(" AT LOCAL", "")).is_some_and(|expr| clock(&expr))
}

fn clock(expr: &Expr) -> bool {
    const CLOCKS: [&str; 9] = [
        "now",
        "current_timestamp",
        "current_date",
        "current_time",
        "localtimestamp",
        "localtime",
        "clock_timestamp",
        "statement_timestamp",
        "transaction_timestamp",
    ];
    match plain(expr) {
        Expr::AtTimeZone { timestamp, .. } => clock(timestamp),
        Expr::Extract {
            field: DateTimeField::Epoch,
            expr,
            ..
        } => clock(expr),
        Expr::Function(function) => {
            let name = function.name.to_string().to_lowercase();
            // PostgreSQL writes `AT TIME ZONE` like this, too.
            let in_zone = || matches!(arguments(function).as_slice(), [_, time] if clock(time));
            CLOCKS.contains(&name.as_str()) || (name == "timezone" && in_zone())
        }
        _ => false,
    }
}

fn parse(sql: &str) -> Option<Expr> {
    Parser::new(&PostgreSqlDialect {})
        .try_with_sql(sql)
        .and_then(|mut parser| parser.parse_expr())
        .ok()
}

/// The arguments of a function. Empty if one of them is not an expression.
fn arguments(function: &Function) -> Vec<&Expr> {
    let FunctionArguments::List(list) = &function.args else {
        return Vec::new();
    };
    let expr = |argument| match argument {
        &FunctionArg::Unnamed(FunctionArgExpr::Expr(ref expr)) => Some(expr),
        _ => None,
    };
    let all: Option<_> = list.args.iter().map(expr).collect();
    all.unwrap_or_default()
}

fn collect(expr: &Expr, limits: &mut Vec<Limit>) -> Option<()> {
    let Expr::BinaryOp { left, op, right } = plain(expr) else {
        return None;
    };
    if *op == BinaryOperator::And {
        collect(left, limits)?;
        return collect(right, limits);
    }

    let (subject, number, flipped) = match (number(left), number(right)) {
        (None, Some(number)) => (left, number, false),
        (Some(number), None) => (right, number, true),
        _ => return None,
    };
    let (min, max) = match (op, flipped) {
        (BinaryOperator::GtEq, false) | (BinaryOperator::LtEq, true) => (Some(number), None),
        (BinaryOperator::Gt, false) | (BinaryOperator::Lt, true) => {
            (Some(number.checked_add(1)?), None)
        }
        (BinaryOperator::LtEq, false) | (BinaryOperator::GtEq, true) => (None, Some(number)),
        (BinaryOperator::Lt, false) | (BinaryOperator::Gt, true) => {
            (None, Some(number.checked_sub(1)?))
        }
        _ => return None,
    };
    let (column, of_length) = subject_of(subject)?;
    limits.push(Limit {
        column,
        of_length,
        min,
        max,
    });
    Some(())
}

/// Removes the parentheses and casts that PostgreSQL adds.
fn plain(expr: &Expr) -> &Expr {
    match expr {
        Expr::Nested(inner) | Expr::Cast { expr: inner, .. } => plain(inner),
        other => other,
    }
}

fn number(expr: &Expr) -> Option<i64> {
    match plain(expr) {
        Expr::Value(value) => match &value.value {
            Value::Number(text, _) | Value::SingleQuotedString(text) => text.parse().ok(),
            _ => None,
        },
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr,
        } => number(expr)?.checked_neg(),
        _ => None,
    }
}

/// The column, and whether the rule is about its length.
fn subject_of(expr: &Expr) -> Option<(String, bool)> {
    match plain(expr) {
        Expr::Identifier(column) => Some((column.value.clone(), false)),
        Expr::Function(function) => {
            let name = function.name.to_string();
            if !["length", "char_length", "character_length"].contains(&name.as_str()) {
                return None;
            }
            let [argument] = arguments(function)[..] else {
                return None;
            };
            match plain(argument) {
                Expr::Identifier(column) => Some((column.value.clone(), true)),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limit(column: &str, of_length: bool, min: Option<i64>, max: Option<i64>) -> Limit {
        Limit {
            column: column.to_owned(),
            of_length,
            min,
            max,
        }
    }

    // The texts are what `pg_get_expr` returns.
    #[test]
    fn reads_limits() {
        for (sql, expected) in [
            (
                "((stars >= 1) AND (stars <= 5))",
                vec![
                    limit("stars", false, Some(1), None),
                    limit("stars", false, None, Some(5)),
                ],
            ),
            (
                "(length((title)::text) > 0)",
                vec![limit("title", true, Some(1), None)],
            ),
            (
                "(a > '-5'::integer)",
                vec![limit("a", false, Some(-4), None)],
            ),
            ("((0)::numeric < d)", vec![limit("d", false, Some(1), None)]),
            (
                "(\"Page Count\" < 10)",
                vec![limit("Page Count", false, None, Some(9))],
            ),
        ] {
            assert_eq!(limits(sql), Some(expected), "{sql}");
        }
    }

    // These, too, are what `pg_get_expr` returns.
    #[test]
    fn finds_clocks() {
        for sql in [
            "now()",
            "CURRENT_TIMESTAMP",
            "CURRENT_TIMESTAMP(3)",
            "CURRENT_DATE",
            "CURRENT_TIME",
            "LOCALTIME",
            "LOCALTIMESTAMP",
            "clock_timestamp()",
            "(now())::date",
            "timezone('utc'::text, now())",
            "(now() AT TIME ZONE 'utc'::text)",
            "(now() AT LOCAL)",
            "(EXTRACT(epoch FROM now()))::bigint",
        ] {
            assert!(is_clock(sql), "{sql}");
        }
        for sql in [
            "(now() + '7 days'::interval)",
            "date_trunc('month'::text, now())",
            "(EXTRACT(year FROM now()))::integer",
            "'2020-01-01'::date",
            "timezone('utc'::text, '2020-01-01 00:00:00'::timestamp without time zone)",
            "gen_random_uuid()",
            "'now()'::text",
        ] {
            assert!(!is_clock(sql), "{sql}");
        }
    }

    #[test]
    fn leaves_other_rules_to_the_database() {
        for sql in [
            "(sale_price < price)",
            "((stars IS NULL) OR (stars > 0))",
            "((stars >= 1) AND (stars <> 3))",
            "(status = ANY (ARRAY['a'::text, 'b'::text]))",
            "(c >= (0.5)::double precision)",
            "(lower(name) > '1'::text)",
            "((a + 1) > 0)",
            "(NOT hidden)",
        ] {
            assert_eq!(limits(sql), None, "{sql}");
        }
    }
}
