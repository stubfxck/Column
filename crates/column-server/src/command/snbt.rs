//! SNBT, запись NBT текстом в доводах команд: составные теги, списки, массивы, числа с
//! суффиксами, строки и `true`/`false`. Действий `bool()` и `uuid()` пока нет.

use column_worldgen::nbt::Tag;

use super::ParseError;
use super::reader::Reader;

/// Глубже вложенность не разбирается (`NbtAccounter` держит такой же предел).
const DEPTH: u32 = 512;

/// Довод `nbt_compound_tag`: любое значение, но годится только составное.
pub fn compound(r: &mut Reader) -> Result<Tag, ParseError> {
    match value(r, 0)? {
        tag @ Tag::Compound(_) => Ok(tag),
        _ => Err(r.error("argument.nbt.expected.compound")),
    }
}

fn expect(r: &mut Reader, wanted: char) -> Result<(), ParseError> {
    r.skip_spaces();
    if r.peek() == Some(wanted) {
        r.skip();
        return Ok(());
    }
    Err(ParseError::with(
        "parsing.expected",
        vec![wanted.to_string().into()],
        r.cursor(),
    ))
}

/// Есть ли дальше `wanted`; если есть, он прочитан.
fn took(r: &mut Reader, wanted: char) -> bool {
    r.skip_spaces();
    let found = r.peek() == Some(wanted);
    if found {
        r.skip();
    }
    found
}

fn value(r: &mut Reader, depth: u32) -> Result<Tag, ParseError> {
    if depth > DEPTH {
        return Err(r.error("argument.nbt.depth"));
    }
    r.skip_spaces();
    match r.peek() {
        Some('{') => {
            r.skip();
            let mut fields: Vec<(String, Tag)> = Vec::new();
            while !took(r, '}') {
                let key = key(r)?;
                expect(r, ':')?;
                let value = value(r, depth + 1)?;
                // повторный ключ заменяет значение
                fields.retain(|f| f.0 != key);
                fields.push((key, value));
                if !took(r, ',') {
                    expect(r, '}')?;
                    break;
                }
            }
            Ok(Tag::Compound(fields))
        }
        Some('[') => {
            r.skip();
            list(r, depth)
        }
        Some('"' | '\'') => Ok(Tag::String(quoted(r)?)),
        _ => bare(r),
    }
}

fn key(r: &mut Reader) -> Result<String, ParseError> {
    r.skip_spaces();
    let key = match r.peek() {
        Some('"' | '\'') => quoted(r)?,
        _ => r.unquoted().to_string(),
    };
    if key.is_empty() {
        return Err(r.error("snbt.parser.empty_key"));
    }
    Ok(key)
}

fn quoted(r: &mut Reader) -> Result<String, ParseError> {
    let quote = r.peek();
    r.skip();
    let mut out = String::new();
    while let Some(c) = r.peek() {
        r.skip();
        if Some(c) == quote {
            return Ok(out);
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(next) = r.peek() else {
            break;
        };
        r.skip();
        out.push(match next {
            'b' => '\u{8}',
            's' => ' ',
            't' => '\t',
            'n' => '\n',
            'f' => '\u{c}',
            'r' => '\r',
            '\\' | '"' | '\'' => next,
            _ => return Err(r.error("parsing.quote.escape")),
        });
    }
    Err(r.error("parsing.quote.expected.end"))
}

/// Список или массив, открывающая скобка уже прочитана.
fn list(r: &mut Reader, depth: u32) -> Result<Tag, ParseError> {
    r.skip_spaces();
    let typed = ["B;", "I;", "L;"]
        .into_iter()
        .find(|p| r.remaining().starts_with(p));
    if typed.is_some() {
        r.skip();
        r.skip();
    }
    let mut items = Vec::new();
    while !took(r, ']') {
        items.push(value(r, depth + 1)?);
        if !took(r, ',') {
            expect(r, ']')?;
            break;
        }
    }
    let wrong = |r: &Reader| r.error("snbt.parser.invalid_array_element_type");
    let whole = |tag: &Tag| tag.as_long().ok_or_else(|| wrong(r));
    Ok(match typed {
        Some("B;") => {
            let bytes: Result<Vec<_>, _> = items.iter().map(whole).collect();
            Tag::ByteArray(bytes?.into_iter().map(|v| v as u8).collect())
        }
        Some("I;") => {
            let ints: Result<Vec<_>, _> = items.iter().map(whole).collect();
            Tag::IntArray(ints?.into_iter().map(|v| v as i32).collect())
        }
        Some(_) => {
            let longs: Result<Vec<_>, _> = items.iter().map(whole).collect();
            Tag::LongArray(longs?)
        }
        None => Tag::List(uniform(items)),
    })
}

/// В списке разных типов все, кроме составных, заворачивается в составной с пустым ключом.
fn uniform(items: Vec<Tag>) -> Vec<Tag> {
    let mixed = items
        .windows(2)
        .any(|pair| pair[0].kind() != pair[1].kind());
    if !mixed {
        return items;
    }
    items
        .into_iter()
        .map(|item| match item {
            Tag::Compound(_) => item,
            other => Tag::Compound(vec![(String::new(), other)]),
        })
        .collect()
}

/// Слово без кавычек: число, `true`, `false` или строка.
fn bare(r: &mut Reader) -> Result<Tag, ParseError> {
    let start = r.cursor();
    let word = r.unquoted();
    let Some(first) = word.chars().next() else {
        return Err(r.error("snbt.parser.expected_unquoted_string"));
    };
    if first.is_ascii_digit() || matches!(first, '-' | '+' | '.') {
        return number(word).ok_or_else(|| ParseError::new("snbt.parser.invalid_number", start));
    }
    Ok(match word {
        "true" => Tag::Byte(1),
        "false" => Tag::Byte(0),
        _ => Tag::String(word.to_string()),
    })
}

fn number(word: &str) -> Option<Tag> {
    let text = word.replace('_', "");
    let (sign, body) = match text.as_bytes().first()? {
        b'-' => (-1i128, &text[1..]),
        b'+' => (1, &text[1..]),
        _ => (1, &text[..]),
    };
    let lower = body.to_ascii_lowercase();
    let radix = match lower.get(..2) {
        Some("0x") => 16,
        // `0b` само по себе это нулевой байт
        Some("0b") if lower[2..].starts_with(['0', '1']) => 2,
        _ => 10,
    };
    let mut digits = if radix == 10 { &lower[..] } else { &lower[2..] };

    if radix == 10 && (lower.contains(['.', 'e']) || lower.ends_with(['f', 'd'])) {
        let float = lower.ends_with('f');
        let body = lower.strip_suffix(['f', 'd']).unwrap_or(&lower);
        if !body.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            return None;
        }
        let value = sign as f64 * body.parse::<f64>().ok()?;
        return Some(if float {
            Tag::Float(value as f32)
        } else {
            Tag::Double(value)
        });
    }

    // в шестнадцатеричной записи `b` это цифра, суффиксу байта нужен знак `s` или `u`
    let mut width = None;
    let marked = |d: &str| d.ends_with(['s', 'u']);
    if let Some(last @ ('b' | 's' | 'i' | 'l')) = digits.chars().last() {
        let rest = &digits[..digits.len() - 1];
        if radix != 16 || last != 'b' || marked(rest) {
            width = Some(last);
            digits = rest;
        }
    }
    let unsigned = digits.ends_with('u');
    if marked(digits) {
        digits = &digits[..digits.len() - 1];
    }
    // двоичные и шестнадцатеричные без знака по умолчанию
    let unsigned = unsigned || radix != 10;
    if digits.is_empty() || digits.starts_with(['+', '-']) {
        return None;
    }
    let value = sign * i128::from_str_radix(digits, radix).ok()?;
    let bits = match width {
        Some('b') => 8,
        Some('s') => 16,
        Some('l') => 64,
        _ => 32,
    };
    let (low, high) = if unsigned && sign > 0 {
        (0, (1i128 << bits) - 1)
    } else {
        (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
    };
    if value < low || value > high {
        return None;
    }
    Some(match bits {
        8 => Tag::Byte(value as i8),
        16 => Tag::Short(value as i16),
        64 => Tag::Long(value as i64),
        _ => Tag::Int(value as i32),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Tag, ParseError> {
        compound(&mut Reader::new(text))
    }

    #[test]
    fn reads_values_of_every_kind() {
        let got = parse(
            "{a:1b, b:2s,c:3,d:4L,e:1.5f,f:2.5,g:\"q\\\"x\",h:word,i:[1,2],j:[B;1b,0b],\
             k:[I;5],l:[L;6l],m:true,n:{},o:[1,two],p:0xFF,q:-1.0e2d,}",
        )
        .unwrap();
        let field = |name: &str| got.get(name).cloned().unwrap();
        assert_eq!(field("a"), Tag::Byte(1));
        assert_eq!(field("b"), Tag::Short(2));
        assert_eq!(field("c"), Tag::Int(3));
        assert_eq!(field("d"), Tag::Long(4));
        assert_eq!(field("e"), Tag::Float(1.5));
        assert_eq!(field("f"), Tag::Double(2.5));
        assert_eq!(field("g"), Tag::String("q\"x".into()));
        assert_eq!(field("h"), Tag::String("word".into()));
        assert_eq!(field("i"), Tag::List(vec![Tag::Int(1), Tag::Int(2)]));
        assert_eq!(field("j"), Tag::ByteArray(vec![1, 0]));
        assert_eq!(field("k"), Tag::IntArray(vec![5]));
        assert_eq!(field("l"), Tag::LongArray(vec![6]));
        assert_eq!(field("m"), Tag::Byte(1));
        assert_eq!(field("n"), Tag::Compound(Vec::new()));
        let wrapped = |tag: Tag| Tag::Compound(vec![(String::new(), tag)]);
        assert_eq!(
            field("o"),
            Tag::List(vec![
                wrapped(Tag::Int(1)),
                wrapped(Tag::String("two".into()))
            ])
        );
        assert_eq!(field("p"), Tag::Int(255));
        assert_eq!(field("q"), Tag::Double(-100.0));
    }

    #[test]
    fn rejects_what_is_not_a_compound() {
        for text in ["", "abc", "1", "{a}", "{a:}", "{a:1", "{a:999b}", "[1]"] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
