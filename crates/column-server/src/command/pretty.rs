//! NBT в ответах команд: раскраска `TextComponentTagVisitor` и строки `StringTagVisitor`.

use column_protocol::text::Text;
use column_worldgen::nbt::Tag;

use super::args::java_float;

/// Дальше этой глубины содержимое сворачивается.
const DEPTH: usize = 64;
/// Больше стольких элементов массива не показывают.
const ARRAY: usize = 128;

/// `Double.toString`.
pub fn java_double(value: f64) -> String {
    if value != 0.0 && value.is_finite() && !(1.0e-3..1.0e7).contains(&value.abs()) {
        let text = format!("{value:e}").replace('e', "E");
        return match text.split_once('E') {
            Some((mantissa, power)) if !mantissa.contains('.') => format!("{mantissa}.0E{power}"),
            _ => text,
        };
    }
    let text = value.to_string();
    if text.contains('.') || !value.is_finite() {
        match value {
            f64::INFINITY => "Infinity".into(),
            f64::NEG_INFINITY => "-Infinity".into(),
            _ => text,
        }
    } else {
        text + ".0"
    }
}

/// `StringTag.quoteAndEscape`: кавычка та, которой нет первой в самой строке.
pub fn quoted(value: &str) -> String {
    let mut quote = None;
    let mut body = String::new();
    for c in value.chars() {
        match c {
            '\\' => body.push_str("\\\\"),
            '"' | '\'' => {
                let chosen = *quote.get_or_insert(if c == '"' { '\'' } else { '"' });
                if chosen == c {
                    body.push('\\');
                }
                body.push(c);
            }
            '\u{8}' => body.push_str("\\b"),
            '\t' => body.push_str("\\t"),
            '\n' => body.push_str("\\n"),
            '\u{c}' => body.push_str("\\f"),
            '\r' => body.push_str("\\r"),
            c if c < ' ' => body.push_str(&format!("\\x{:02x}", u32::from(c))),
            c => body.push(c),
        }
    }
    let quote = quote.unwrap_or('"');
    format!("{quote}{body}{quote}")
}

/// Число с буквой вида, как оно пишется в SNBT; у прочих тегов ничего.
pub fn number(tag: &Tag) -> Option<(String, &'static str)> {
    Some(match tag {
        Tag::Byte(v) => (v.to_string(), "b"),
        Tag::Short(v) => (v.to_string(), "s"),
        Tag::Int(v) => (v.to_string(), ""),
        Tag::Long(v) => (v.to_string(), "L"),
        Tag::Float(v) => (java_float(*v), "f"),
        Tag::Double(v) => (java_double(*v), "d"),
        _ => return None,
    })
}

/// Порядок ключей такой, в каком их обходит `HashMap` у Java.
fn ordered(fields: &[(String, Tag)]) -> Vec<&(String, Tag)> {
    let mut capacity = 16u32;
    while fields.len() as u32 > capacity / 4 * 3 {
        capacity *= 2;
    }
    let bucket = |name: &str| {
        let hash = name
            .encode_utf16()
            .fold(0i32, |h, unit| h.wrapping_mul(31).wrapping_add(i32::from(unit)));
        let hash = hash as u32;
        (hash ^ hash >> 16) & (capacity - 1)
    };
    let mut out: Vec<&(String, Tag)> = fields.iter().collect();
    out.sort_by_key(|(name, _)| bucket(name));
    out
}

fn plain(text: &str) -> Text {
    Text::literal(text)
}

fn value(out: Text, number: String) -> Text {
    out.append(plain(&number).colored("gold"))
}

fn mark(out: Text, letter: &str) -> Text {
    if letter.is_empty() {
        out
    } else {
        out.append(plain(letter).colored("red"))
    }
}

fn array(mut out: Text, letter: &str, suffix: &str, items: &[String]) -> Text {
    out = out.append(plain("["));
    out = mark(out, letter).append(plain(";"));
    for (i, item) in items.iter().take(ARRAY).enumerate() {
        out = value(out.append(plain(" ")), item.clone());
        out = mark(out, suffix);
        if i + 1 != items.len() {
            out = out.append(plain(","));
        }
    }
    if items.len() > ARRAY {
        out = out.append(plain("<...>").colored("gray"));
    }
    out.append(plain("]"))
}

/// Ключ или строка: кавычки обычным цветом, содержимое своим.
fn wrapped(out: Text, text: &str, color: &'static str) -> Text {
    let (quote, body) = text.split_at(1);
    let body = &body[..body.len() - 1];
    out.append(plain(quote))
        .append(plain(body).colored(color))
        .append(plain(quote))
}

fn simple(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

fn visit(out: Text, tag: &Tag, depth: usize) -> Text {
    if let Some((text, suffix)) = number(tag) {
        return mark(value(out, text), suffix);
    }
    match tag {
        Tag::String(text) => wrapped(out, &quoted(text), "green"),
        Tag::ByteArray(data) => {
            let items: Vec<String> = data.iter().map(|&b| (b as i8).to_string()).collect();
            array(out, "B", "b", &items)
        }
        Tag::IntArray(data) => {
            let items: Vec<String> = data.iter().map(ToString::to_string).collect();
            array(out, "I", "", &items)
        }
        Tag::LongArray(data) => {
            let items: Vec<String> = data.iter().map(ToString::to_string).collect();
            array(out, "L", "L", &items)
        }
        Tag::List(items) => {
            let mut out = out.append(plain("["));
            if !items.is_empty() && depth >= DEPTH {
                out = out.append(plain("<...>").colored("gray"));
            } else {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out = out.append(plain(", "));
                    }
                    out = visit(out, item, depth + 1);
                }
            }
            out.append(plain("]"))
        }
        Tag::Compound(fields) => {
            let mut out = out.append(plain("{"));
            if !fields.is_empty() && depth >= DEPTH {
                out = out.append(plain("<...>").colored("gray"));
            } else {
                for (i, (name, item)) in ordered(fields).into_iter().enumerate() {
                    if i > 0 {
                        out = out.append(plain(", "));
                    }
                    out = if simple(name) {
                        out.append(plain(name).colored("aqua"))
                    } else {
                        wrapped(out, &quoted(name), "aqua")
                    };
                    out = visit(out.append(plain(": ")), item, depth + 1);
                }
            }
            out.append(plain("}"))
        }
        _ => out,
    }
}

/// Тег так, как его показывает `/data get`.
pub fn pretty(tag: &Tag) -> Text {
    visit(plain(""), tag, 0)
}
