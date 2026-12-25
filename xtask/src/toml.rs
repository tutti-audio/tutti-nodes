//! The part of TOML that a manifest and a lockfile are written in, read to a flat
//! list of keys and values.

/// A value, as far as a gate reads one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Value {
    /// A string of any of the four forms, without its quotes.
    Text(String),
    /// `true` or `false`.
    Bool(bool),
    /// A number or a date, as written.
    Bare(String),
    /// An array, whole.
    Array(Vec<Value>),
}

/// One key of a document with its whole path: the table it is in, then the key.
/// A dotted key, a table header and an inline table give the same path, and the
/// n-th `[[name]]` table is `name`, then n counted from 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) path: Vec<String>,
    pub(crate) value: Value,
}

/// Every key of `text`, in order.
///
/// # Errors
///
/// The line at which `text` is not the TOML this reads.
pub(crate) fn parse(text: &str) -> Result<Vec<Entry>, String> {
    let mut reader = Reader { rest: text, text };
    let mut entries = Vec::new();
    let mut table: Vec<String> = Vec::new();
    let mut arrays: Vec<Vec<String>> = Vec::new();
    loop {
        reader.skip_blank_lines();
        if reader.rest.is_empty() {
            return Ok(entries);
        }
        if reader.eat("[[") {
            let name = reader.key()?;
            reader.expect("]]")?;
            let index = arrays.iter().filter(|a| **a == name).count();
            arrays.push(name.clone());
            table = name;
            table.push(index.to_string());
        } else if reader.eat("[") {
            table = reader.key()?;
            reader.expect("]")?;
        } else {
            let mut path = table.clone();
            path.extend(reader.key()?);
            reader.expect("=")?;
            reader.value_into(path, &mut entries)?;
        }
        reader.end_of_line()?;
    }
}

/// What is left to read, and the whole, to say where a fault is.
struct Reader<'a> {
    rest: &'a str,
    text: &'a str,
}

impl Reader<'_> {
    fn fault(&self) -> String {
        let read = self.text.len() - self.rest.len();
        let line = self.text[..read].matches('\n').count() + 1;
        format!("line {line} is not TOML this reads")
    }

    fn skip_spaces(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t']);
    }

    fn skip_comment(&mut self) {
        if self.rest.starts_with('#') {
            let end = self.rest.find('\n').unwrap_or(self.rest.len());
            self.rest = &self.rest[end..];
        }
    }

    fn skip_blank_lines(&mut self) {
        loop {
            let before = self.rest.len();
            self.rest = self.rest.trim_start_matches([' ', '\t', '\r', '\n']);
            self.skip_comment();
            if self.rest.len() == before {
                return;
            }
        }
    }

    fn eat(&mut self, token: &str) -> bool {
        self.skip_spaces();
        match self.rest.strip_prefix(token) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn expect(&mut self, token: &str) -> Result<(), String> {
        if self.eat(token) {
            Ok(())
        } else {
            Err(self.fault())
        }
    }

    fn end_of_line(&mut self) -> Result<(), String> {
        self.skip_spaces();
        self.skip_comment();
        if self.rest.is_empty() || self.rest.starts_with('\n') || self.rest.starts_with("\r\n") {
            Ok(())
        } else {
            Err(self.fault())
        }
    }

    /// A key, dotted or not, each part bare or quoted.
    fn key(&mut self) -> Result<Vec<String>, String> {
        let mut parts = Vec::new();
        loop {
            self.skip_spaces();
            if self.rest.starts_with(['"', '\'']) {
                parts.push(self.text_value()?);
            } else {
                let end = self
                    .rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
                    .unwrap_or(self.rest.len());
                if end == 0 {
                    return Err(self.fault());
                }
                parts.push(self.rest[..end].to_owned());
                self.rest = &self.rest[end..];
            }
            if !self.eat(".") {
                return Ok(parts);
            }
        }
    }

    /// A string at the start of what is left, in any of the four forms. An escape
    /// is kept as it is written: no gate reads a string that has one.
    fn text_value(&mut self) -> Result<String, String> {
        for quote in ["\"\"\"", "'''", "\"", "'"] {
            let Some(body) = self.rest.strip_prefix(quote) else {
                continue;
            };
            let mut escaped = false;
            for (at, c) in body.char_indices() {
                if !escaped && body[at..].starts_with(quote) {
                    self.rest = &body[at + quote.len()..];
                    return Ok(body[..at].to_owned());
                }
                if c == '\n' && quote.len() == 1 {
                    break;
                }
                escaped = !escaped && c == '\\' && quote.starts_with('"');
            }
            return Err(self.fault());
        }
        Err(self.fault())
    }

    /// The value at `path`: one entry, or one for each key of an inline table.
    fn value_into(&mut self, path: Vec<String>, entries: &mut Vec<Entry>) -> Result<(), String> {
        self.skip_spaces();
        if self.eat("{") {
            if self.eat("}") {
                return Ok(());
            }
            loop {
                let mut inner = path.clone();
                inner.extend(self.key()?);
                self.expect("=")?;
                self.value_into(inner, entries)?;
                if self.eat("}") {
                    return Ok(());
                }
                self.expect(",")?;
            }
        }
        let value = self.value()?;
        entries.push(Entry { path, value });
        Ok(())
    }

    fn value(&mut self) -> Result<Value, String> {
        self.skip_spaces();
        if self.rest.starts_with(['"', '\'']) {
            return self.text_value().map(Value::Text);
        }
        if self.eat("[") {
            let mut items = Vec::new();
            loop {
                self.skip_blank_lines();
                if self.eat("]") {
                    return Ok(Value::Array(items));
                }
                if self.rest.starts_with('{') {
                    // An inline table in an array: no gate reads one, so only its keys are
                    // checked for form.
                    self.value_into(Vec::new(), &mut Vec::new())?;
                } else {
                    items.push(self.value()?);
                }
                self.skip_blank_lines();
                if !self.eat(",") {
                    self.expect("]")?;
                    return Ok(Value::Array(items));
                }
            }
        }
        let end = self
            .rest
            .find([',', ']', '}', '#', '\n', '\r', ' ', '\t'])
            .unwrap_or(self.rest.len());
        let word = &self.rest[..end];
        let value = match word {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ if word.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '+') => {
                Value::Bare(word.to_owned())
            }
            _ => return Err(self.fault()),
        };
        self.rest = &self.rest[end..];
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &[&str], value: Value) -> Entry {
        Entry {
            path: path.iter().map(|p| (*p).to_owned()).collect(),
            value,
        }
    }

    fn text(value: &str) -> Value {
        Value::Text(value.to_owned())
    }

    #[test]
    fn a_header_a_dotted_key_and_an_inline_table_give_one_path() {
        let path = ["dependencies", "a", "workspace"];
        for form in [
            "[dependencies]\na = { workspace = true }",
            "[dependencies]\na.workspace = true",
            "[dependencies.a]\nworkspace = true",
        ] {
            assert_eq!(parse(form).unwrap(), [entry(&path, Value::Bool(true))]);
        }
    }

    #[test]
    fn quoted_headers_comments_arrays_and_array_tables_are_read() {
        let read = parse(concat!(
            "# [not-a-table]\n",
            "[target.'cfg(not(target_family = \"wasm\"))'.dependencies]\n",
            "a = \"#1\" # after\n",
            "list = [\n  \"x\", # one\n  \"y\",\n]\n",
            "[[package]]\nversion = 4\n",
            "[[package]]\nname = '''b'''\n",
        ))
        .unwrap();
        let target = "cfg(not(target_family = \"wasm\"))";
        assert_eq!(
            read,
            [
                entry(&["target", target, "dependencies", "a"], text("#1")),
                entry(
                    &["target", target, "dependencies", "list"],
                    Value::Array(vec![text("x"), text("y")])
                ),
                entry(&["package", "0", "version"], Value::Bare("4".to_owned())),
                entry(&["package", "1", "name"], text("b")),
            ]
        );
    }

    #[test]
    fn an_escaped_quote_does_not_end_a_string() {
        let read = parse("a = \"x\\\"y\\\\\"").unwrap();
        assert_eq!(read, [entry(&["a"], text("x\\\"y\\\\"))]);
    }

    #[test]
    fn what_it_cannot_read_is_a_fault_with_its_line() {
        for (bad, line) in [
            ("[a]\nb = ", 2),
            ("b = \"open\n", 1),
            ("\n\nb c", 3),
            ("a = 1 b = 2", 1),
            ("[a\n", 1),
            ("a = nope", 1),
        ] {
            assert_eq!(
                parse(bad),
                Err(format!("line {line} is not TOML this reads")),
                "{bad:?}"
            );
        }
    }
}
