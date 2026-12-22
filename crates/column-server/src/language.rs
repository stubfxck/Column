//! Перевод компонентов чата в строку для консоли. Клиент переводит сам; серверу нужен языковой
//! файл из jar ванили, без него в консоли видны ключи.

use std::collections::HashMap;

use column_protocol::text::{Content, Text};
use column_worldgen::data::DataDir;

#[derive(Debug, Default)]
pub struct Language {
    lines: HashMap<String, String>,
}

impl Language {
    pub fn load(data: &DataDir) -> Self {
        let file = data.root().join("assets/minecraft/lang/en_us.json");
        let lines = std::fs::read_to_string(file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self { lines }
    }

    pub fn render(&self, text: &Text) -> String {
        let mut out = match &text.content {
            Content::Literal(literal) => literal.clone(),
            Content::Translate(key, args) => {
                let args: Vec<String> = args.iter().map(|a| self.render(a)).collect();
                match self.lines.get(key) {
                    Some(line) => substitute(line, &args),
                    None if args.is_empty() => key.clone(),
                    None => format!("{key} [{}]", args.join(", ")),
                }
            }
        };
        for next in &text.extra {
            out.push_str(&self.render(next));
        }
        out
    }
}

/// Подстановки `%s` по порядку, `%1$s` по номеру и `%%`.
fn substitute(line: &str, args: &[String]) -> String {
    let mut out = String::new();
    let mut next = 0;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut number = 0usize;
        while let Some(digit) = chars.peek().and_then(|c| c.to_digit(10)) {
            number = number * 10 + digit as usize;
            chars.next();
        }
        if number > 0 && chars.peek() == Some(&'$') {
            chars.next();
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some(_) => {
                let at = if number > 0 {
                    number - 1
                } else {
                    next += 1;
                    next - 1
                };
                out.push_str(args.get(at).map_or("", String::as_str));
            }
            None => out.push('%'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitutes_arguments_in_any_order() {
        let args = ["a".to_string(), "b".to_string()];
        assert_eq!(substitute("%s to %s", &args), "a to b");
        assert_eq!(
            substitute("%2$s before %1$s, 100%%", &args),
            "b before a, 100%"
        );
    }
}
