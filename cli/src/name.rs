//! Turns the names of a database into Rust names.

/// Types that generated code uses, so a row cannot have their names.
const TAKEN: [&str; 26] = [
    "App",
    "Box",
    "Created",
    "Default",
    "Deserialize",
    "Err",
    "From",
    "Json",
    "JsonSchema",
    "ListError",
    "NoContent",
    "None",
    "Ok",
    "Option",
    "Path",
    "PgPool",
    "Problem",
    "Query",
    "Result",
    "Router",
    "Serialize",
    "Some",
    "State",
    "String",
    "Validate",
    "Vec",
];

const KEYWORDS: [&str; 52] = [
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate",
    "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl",
    "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
    "return", "self", "static", "struct", "super", "trait", "true", "try", "type", "typeof",
    "union", "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

/// A field, function or module name: `createdAt` becomes `created_at`, and
/// `type` becomes `type_`.
pub(crate) fn snake(name: &str) -> String {
    let mut snake = String::new();
    let mut after_lower = false;
    for c in name.chars() {
        if c.is_uppercase() && after_lower {
            snake.push('_');
        }
        after_lower = c.is_lowercase() || c.is_numeric();
        if c.is_alphanumeric() {
            snake.extend(c.to_lowercase());
        } else if !snake.ends_with('_') {
            snake.push('_');
        }
    }
    if KEYWORDS.contains(&snake.as_str()) {
        snake.push('_');
    }
    if snake.starts_with(char::is_numeric) || snake.trim_matches('_').is_empty() {
        snake.insert(0, 'n');
    }
    snake
}

/// The name of a type: `order_items` becomes `OrderItems`.
pub(crate) fn type_name(name: &str) -> String {
    let mut name = pascal(name);
    if TAKEN.contains(&name.as_str()) {
        name.push_str("Row");
    }
    name
}

/// The name of an enum variant.
pub(crate) fn pascal(name: &str) -> String {
    let mut pascal = String::new();
    for word in snake(name).split('_') {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            pascal.extend(first.to_uppercase());
            pascal.push_str(chars.as_str());
        }
    }
    if pascal == "Self" {
        pascal.push('_');
    }
    pascal
}

/// The name of one row: `categories` becomes `category`. It only has to read
/// well, so words that this gets wrong are no problem.
pub(crate) fn singular(name: &str) -> String {
    let end = |ending: &str| name.strip_suffix(ending);
    if let Some(stem) = end("ies").filter(|stem| stem.len() > 1) {
        return format!("{stem}y");
    }
    for ending in ["sses", "xes", "ches", "shes"] {
        if name.ends_with(ending) {
            return name[..name.len() - 2].to_owned();
        }
    }
    if ["ss", "us", "is", "news"].iter().any(|e| name.ends_with(e)) {
        return name.to_owned();
    }
    end("s").unwrap_or(name).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_rust_names() {
        for (name, expected) in [
            ("created_at", "created_at"),
            ("createdAt", "created_at"),
            ("Page Count", "page_count"),
            ("say \"hi\"", "say_hi_"),
            ("type", "type_"),
            ("3d", "n3d"),
            ("+", "n_"),
            ("açıklama", "açıklama"),
        ] {
            assert_eq!(snake(name), expected);
        }
        assert_eq!(pascal("order_items"), "OrderItems");
        assert_eq!(pascal("none"), "None");
        assert_eq!(pascal("self"), "Self_");
        assert_eq!(type_name("state"), "StateRow");
    }

    #[test]
    fn makes_singulars() {
        for (name, expected) in [
            ("books", "book"),
            ("categories", "category"),
            ("addresses", "address"),
            ("boxes", "box"),
            ("status", "status"),
            ("staff", "staff"),
        ] {
            assert_eq!(singular(name), expected);
        }
    }
}
