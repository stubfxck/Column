//! Чтение командной строки по правилам Brigadier: слова, строки в кавычках, числа,
//! идентификаторы и жадный остаток.

use super::ParseError;

#[derive(Clone)]
pub struct Reader<'a> {
    text: &'a str,
    at: usize,
}

/// Из чего состоит слово без кавычек (`StringReader.isAllowedInUnquotedString`).
fn unquoted(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+')
}

impl<'a> Reader<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { text, at: 0 }
    }

    pub fn text(&self) -> &'a str {
        self.text
    }

    pub fn cursor(&self) -> usize {
        self.at
    }

    pub fn rewind(&mut self, to: usize) {
        self.at = to;
    }

    pub fn can_read(&self) -> bool {
        self.at < self.text.len()
    }

    pub fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    /// Все, что еще не прочитано, не сдвигая указатель.
    pub fn remaining(&self) -> &'a str {
        &self.text[self.at..]
    }

    /// `skipWhitespace`
    pub fn skip_spaces(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.skip();
        }
    }

    pub fn skip(&mut self) {
        if let Some(c) = self.peek() {
            self.at += c.len_utf8();
        }
    }

    pub fn error(&self, key: &str) -> ParseError {
        ParseError::new(key, self.at)
    }

    fn take(&mut self, allowed: impl Fn(char) -> bool) -> &'a str {
        let start = self.at;
        while self.peek().is_some_and(&allowed) {
            self.skip();
        }
        &self.text[start..self.at]
    }

    /// Слово до пробела: так читаются названия команд и их части.
    pub fn word(&mut self) -> &'a str {
        self.take(|c| c != ' ')
    }

    pub fn unquoted(&mut self) -> &'a str {
        self.take(unquoted)
    }

    /// Строка в кавычках с `\` перед кавычкой и обратной чертой или слово без кавычек.
    pub fn string(&mut self) -> Result<String, ParseError> {
        let Some(quote @ ('"' | '\'')) = self.peek() else {
            return Ok(self.unquoted().to_string());
        };
        self.skip();
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.skip();
            if c == quote {
                return Ok(out);
            }
            if c == '\\' {
                match self.peek() {
                    Some(next) if next == quote || next == '\\' => {
                        out.push(next);
                        self.skip();
                    }
                    other => {
                        let bad = other.map(String::from).unwrap_or_default();
                        let args = vec![bad.into()];
                        return Err(ParseError::with("parsing.quote.escape", args, self.at));
                    }
                }
            } else {
                out.push(c);
            }
        }
        Err(self.error("parsing.quote.expected.end"))
    }

    fn number(&mut self) -> &'a str {
        self.take(|c| c.is_ascii_digit() || c == '.' || c == '-')
    }

    pub fn int(&mut self) -> Result<i32, ParseError> {
        let start = self.at;
        let text = self.number();
        if text.is_empty() {
            return Err(self.error("parsing.int.expected"));
        }
        text.parse().map_err(|_| {
            self.at = start;
            ParseError::with("parsing.int.invalid", vec![text.into()], start)
        })
    }

    pub fn double(&mut self) -> Result<f64, ParseError> {
        let start = self.at;
        let text = self.number();
        if text.is_empty() {
            return Err(self.error("parsing.double.expected"));
        }
        text.parse().map_err(|_| {
            self.at = start;
            ParseError::with("parsing.double.invalid", vec![text.into()], start)
        })
    }

    pub fn float(&mut self) -> Result<f32, ParseError> {
        let start = self.at;
        let text = self.number();
        if text.is_empty() {
            return Err(self.error("parsing.float.expected"));
        }
        text.parse().map_err(|_| {
            self.at = start;
            ParseError::with("parsing.float.invalid", vec![text.into()], start)
        })
    }

    /// `пространство:путь`; без пространства подставляется `minecraft`.
    pub fn identifier(&mut self) -> Result<String, ParseError> {
        let start = self.at;
        let text = self.take(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | ':' | '/' | '-')
        });
        let (space, path) = text.split_once(':').unwrap_or(("minecraft", text));
        // пустой путь ваниль допускает, такой записи потом просто нет в реестре
        if path.contains(':') || space.contains('/') || space == ".." {
            self.at = start;
            return Err(self.error("argument.id.invalid"));
        }
        let space = if space.is_empty() { "minecraft" } else { space };
        Ok(format!("{space}:{path}"))
    }

    /// Все до конца строки.
    pub fn rest(&mut self) -> &'a str {
        let rest = &self.text[self.at..];
        self.at = self.text.len();
        rest
    }
}
