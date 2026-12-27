//! Reads the simple `CHECK` rules, so that they become validation rules.

use sqlparser::ast::{
    BinaryOperator, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, UnaryOperator, Value,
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
    let expr = Parser::new(&PostgreSqlDialect {})
        .try_with_sql(sql)
        .and_then(|mut parser| parser.parse_expr())
        .ok()?;
    let mut limits = Vec::new();
    collect(&expr, &mut limits)?;
    Some(limits)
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
            let FunctionArguments::List(list) = &function.args else {
                return None;
            };
            let [FunctionArg::Unnamed(FunctionArgExpr::Expr(argument))] = list.args.as_slice()
            else {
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
