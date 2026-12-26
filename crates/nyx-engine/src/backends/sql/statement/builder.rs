use super::patterns::{escape_glob, escape_like, glob_ignoring_case, regex_ignoring_case};
use crate::query::{Arithmetic, Change, Comparison, Direction, Filter, TextMatch};
use crate::record::{Row, Value};
use crate::schema::{Kind, Model, quote};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    Sqlite,
}

#[derive(Debug, Default)]
pub struct Statement {
    pub sql: String,
    pub parameters: Vec<(Value, Kind)>,
}

impl From<String> for Statement {
    fn from(sql: String) -> Self {
        Self { sql, parameters: Vec::new() }
    }
}

pub struct Builder<'model> {
    pub dialect: Dialect,
    pub model: &'model Model,
    statement: Statement,
}

impl<'model> Builder<'model> {
    pub fn new(dialect: Dialect, model: &'model Model) -> Self {
        Self { dialect, model, statement: Statement::default() }
    }

    pub fn finish(self) -> Statement {
        self.statement
    }

    pub fn push(&mut self, sql: &str) {
        self.statement.sql.push_str(sql);
    }

    pub fn table(&self) -> String {
        quote(&self.model.table)
    }

    pub fn column(&self, field: usize) -> String {
        quote(&self.model.fields[field].column)
    }

    pub fn all_columns(&self) -> String {
        self.model.quoted_columns(&(0..self.model.fields.len()).collect::<Vec<_>>())
    }

    fn kind(&self, field: usize) -> Kind {
        self.model.fields[field].kind
    }

    fn push_column(&mut self, field: usize) {
        let column = self.column(field);
        self.push(&column);
    }

    fn push_parameter(&mut self, value: Value, kind: Kind) {
        self.statement.parameters.push((value, kind));

        match self.dialect {
            Dialect::Postgres => {
                let position = self.statement.parameters.len();
                self.push(&format!("${position}"));
            }
            Dialect::Sqlite => self.push("?"),
        }
    }

    fn push_list<T>(&mut self, entries: impl IntoIterator<Item = T>, separator: &str, push: impl Fn(&mut Self, T)) {
        for (index, entry) in entries.into_iter().enumerate() {
            if index > 0 {
                self.push(separator);
            }

            push(self, entry);
        }
    }

    pub fn push_where(&mut self, filter: &Filter) {
        if *filter != Filter::All {
            self.push(" WHERE ");
            self.push_filter(filter);
        }
    }

    fn push_filter(&mut self, filter: &Filter) {
        match filter {
            Filter::All => self.push("1 = 1"),
            Filter::And(parts) => self.push_group(parts, " AND ", "1 = 1"),
            Filter::Or(parts) => self.push_group(parts, " OR ", "1 = 0"),
            Filter::Not(negated) => {
                self.push("NOT (");
                self.push_filter(negated);
                self.push(")");
            }
            Filter::Null { field, negated } => {
                self.push_column(*field);
                self.push(if *negated { " IS NOT NULL" } else { " IS NULL" });
            }
            Filter::Compare { field, comparison, value } => self.push_comparison(*field, *comparison, value),
            Filter::In { field, values, negated } => self.push_in(*field, values, *negated),
            Filter::Text { field, text_match, text, ignore_case } => {
                self.push_text_match(*field, *text_match, text, *ignore_case);
            }
        }
    }

    fn push_group(&mut self, parts: &[Filter], separator: &str, when_empty: &str) {
        if parts.is_empty() {
            self.push(when_empty);
            return;
        }

        self.push("(");
        self.push_list(parts, separator, Self::push_filter);
        self.push(")");
    }

    fn push_comparison(&mut self, field: usize, comparison: Comparison, value: &Value) {
        self.push_column(field);

        if comparison != Comparison::Equal {
            self.push_collation(field);
        }

        self.push(match comparison {
            Comparison::Equal => " = ",
            Comparison::Less => " < ",
            Comparison::LessOrEqual => " <= ",
            Comparison::Greater => " > ",
            Comparison::GreaterOrEqual => " >= ",
        });
        self.push_parameter(value.clone(), self.kind(field));
    }

    fn push_in(&mut self, field: usize, values: &[Value], negated: bool) {
        if values.is_empty() && !negated {
            self.push("1 = 0");
            return;
        }

        self.push_column(field);

        // Keeps the null semantics of the non-empty case: a null column never matches.
        if values.is_empty() {
            self.push(" IS NOT NULL");
            return;
        }

        let kind = self.kind(field);
        self.push(if negated { " NOT IN (" } else { " IN (" });
        self.push_list(values, ", ", |builder, value| builder.push_parameter(value.clone(), kind));
        self.push(")");
    }

    /// Case-sensitive matching is LIKE on Postgres and GLOB on `SQLite`, whose LIKE ignores ASCII
    /// case. Ignoring case never relies on the server's case rules, which differ by backend and
    /// locale: every character of the pattern becomes a class of its case variants, as a regular
    /// expression on Postgres and a GLOB on `SQLite`.
    fn push_text_match(&mut self, field: usize, text_match: TextMatch, text: &str, ignore_case: bool) {
        let is_open_start = matches!(text_match, TextMatch::Contains | TextMatch::EndsWith);
        let is_open_end = matches!(text_match, TextMatch::Contains | TextMatch::StartsWith);
        let wildcard = |is_open: bool, wildcard: &'static str| if is_open { wildcard } else { "" };

        let (operator, pattern, escape) = match (self.dialect, ignore_case) {
            (Dialect::Postgres, true) => {
                let start = wildcard(!is_open_start, "^");
                let end = wildcard(!is_open_end, "$");

                (" ~ ", format!("{start}{}{end}", regex_ignoring_case(text)), "")
            }
            (Dialect::Postgres, false) => {
                let start = wildcard(is_open_start, "%");
                let end = wildcard(is_open_end, "%");

                (" LIKE ", format!("{start}{}{end}", escape_like(text)), " ESCAPE '\\'")
            }
            (Dialect::Sqlite, _) => {
                let start = wildcard(is_open_start, "*");
                let end = wildcard(is_open_end, "*");
                let body = if ignore_case { glob_ignoring_case(text) } else { escape_glob(text) };

                (" GLOB ", format!("{start}{body}{end}"), "")
            }
        };

        self.push_column(field);
        self.push(operator);
        self.push_parameter(Value::Text(pattern), Kind::Text);
        self.push(escape);
    }

    /// Postgres orders and compares text by the database's locale unless told otherwise; the
    /// `C` collation is code point order, which every other backend uses.
    fn push_collation(&mut self, field: usize) {
        if self.dialect == Dialect::Postgres && self.kind(field) == Kind::Text {
            self.push(" COLLATE \"C\"");
        }
    }

    pub fn push_order(&mut self, order: &[(usize, Direction)]) {
        self.push(" ORDER BY ");
        self.push_list(order, ", ", |builder, &(field, direction)| {
            builder.push_column(field);
            builder.push_collation(field);
            // Nulls sort as the largest value everywhere, which is Postgres's default.
            builder.push(match direction {
                Direction::Ascending => " ASC NULLS LAST",
                Direction::Descending => " DESC NULLS FIRST",
            });
        });
    }

    /// `is_upsert` qualifies the current value with its table, since an upsert's `excluded` row
    /// has the same columns.
    pub fn push_assignments(&mut self, changes: &[Change], is_upsert: bool) {
        self.push_list(changes, ", ", |builder, change| {
            let field = change.field();
            let column = builder.column(field);
            let current = if is_upsert { format!("{}.{column}", builder.table()) } else { column.clone() };

            builder.push(&format!("{column} = "));

            match change {
                Change::Set(_, value) => builder.push_parameter(value.clone(), builder.kind(field)),
                Change::Arithmetic(_, arithmetic, operand) if builder.dialect == Dialect::Sqlite => {
                    builder.push_guarded_arithmetic(&current, builder.kind(field), *arithmetic, operand);
                }
                Change::Arithmetic(_, arithmetic, operand) => {
                    builder.push_arithmetic(&current, builder.kind(field), *arithmetic, operand);
                }
            }
        });
    }

    /// `SQLite` turns an integer overflow into a float and lets a float reach infinity; Postgres
    /// and the other backends fail instead. `abs()` of the smallest integer is `SQLite`'s only way
    /// to raise an error from an expression. It reads the column so it is not evaluated up front.
    fn push_guarded_arithmetic(&mut self, current: &str, kind: Kind, arithmetic: Arithmetic, operand: &Value) {
        let (guard_start, guard_end) = if kind == Kind::Int {
            ("typeof(".to_owned(), ") IN ('integer', 'null')")
        } else {
            (format!("{current} IS NULL OR abs("), ") <= 1.7976931348623157e308")
        };

        self.push("CASE WHEN ");
        self.push(&guard_start);
        self.push_arithmetic(current, kind, arithmetic, operand);
        self.push(guard_end);
        self.push(" THEN ");
        self.push_arithmetic(current, kind, arithmetic, operand);
        self.push(&format!(" ELSE abs(({current} IS NOT NULL) - 9223372036854775807 - 2) END"));
    }

    fn push_arithmetic(&mut self, current: &str, kind: Kind, arithmetic: Arithmetic, operand: &Value) {
        // `+ 0` turns a negative zero into zero: SQLite cannot store one, so none is stored.
        let (start, end) = if kind == Kind::Float { ("(", ") + 0") } else { ("", "") };
        let operator = match arithmetic {
            Arithmetic::Increment => '+',
            Arithmetic::Decrement => '-',
            Arithmetic::Multiply => '*',
            Arithmetic::Divide => '/',
        };

        self.push(&format!("{start}{current} {operator} "));
        self.push_parameter(operand.clone(), kind);
        self.push(end);
    }

    pub fn push_values(&mut self, fields: &[usize], rows: &[&Row]) {
        self.push_list(rows, ", ", |builder, row| {
            builder.push("(");
            builder.push_list(fields, ", ", |builder, &field| {
                builder.push_parameter(row[field].clone(), builder.kind(field));
            });
            builder.push(")");
        });
    }

    pub fn push_returning(&mut self) {
        let columns = self.all_columns();
        self.push(&format!(" RETURNING {columns}"));
    }
}
