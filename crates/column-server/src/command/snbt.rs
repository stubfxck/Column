//! SNBT, запись NBT текстом в доводах команд. Повторяет разбор ванили (`SnbtGrammar`): та
//! записана грамматикой с откатами, а в ошибке называет первое, что не сошлось в самом дальнем
//! месте, докуда дошел разбор. Здесь то же рекурсивным спуском.

use column_protocol::text::Text;
use column_worldgen::nbt::Tag;

use super::ParseError;
use super::reader::Reader;

/// Глубже вложенность не разбирается, чтобы не кончился стек (`NbtAccounter` держит такой же
/// предел).
const DEPTH: u32 = 512;

/// Довод `nbt_compound_tag`: любое значение, но годится только составное.
pub fn compound(r: &mut Reader) -> Result<Tag, ParseError> {
    match any(r)? {
        tag @ Tag::Compound(_) => Ok(tag),
        _ => Err(r.error("argument.nbt.expected.compound")),
    }
}

/// Любое значение.
pub fn any(r: &mut Reader) -> Result<Tag, ParseError> {
    let mut parser = Parser {
        r,
        depth: 0,
        failure: None,
    };
    match parser.value() {
        Some(tag) => Ok(tag),
        None => {
            let failure = parser.failure.expect("неудача разбора называет причину");
            let args = failure.argument.map(Text::literal).into_iter().collect();
            Err(ParseError::with(failure.key, args, failure.at))
        }
    }
}

/// Первое, что не сошлось в самом дальнем месте.
struct Failure {
    at: usize,
    key: &'static str,
    argument: Option<String>,
}

/// Ширина целого по суффиксу.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Width {
    Byte,
    Short,
    Int,
    Long,
}

const WIDTHS: [([char; 2], Width); 4] = [
    (['b', 'B'], Width::Byte),
    (['s', 'S'], Width::Short),
    (['i', 'I'], Width::Int),
    (['l', 'L'], Width::Long),
];

/// Записанное целое до того, как стало тегом: тип в массиве зависит от самого массива.
struct Integer {
    minus: bool,
    radix: u32,
    digits: String,
    signed: Option<bool>,
    width: Option<Width>,
}

/// `Character.isWhitespace`: неразрывные пробелы не в счет.
fn blank(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{a0}' | '\u{2007}' | '\u{202f}' | '\u{85}')
        || matches!(c, '\u{1c}'..='\u{1f}')
}

fn starts_number(c: char) -> bool {
    matches!(c, '+' | '-' | '.' | '0'..='9')
}

struct Parser<'r, 'a> {
    r: &'r mut Reader<'a>,
    depth: u32,
    failure: Option<Failure>,
}

impl<'a> Parser<'_, 'a> {
    fn mark(&self) -> usize {
        self.r.cursor()
    }

    fn rewind(&mut self, to: usize) {
        self.r.rewind(to);
    }

    /// Неудача в нынешнем месте.
    fn fail(&mut self, key: &'static str, argument: Option<String>) {
        let at = self.mark();
        if self.failure.as_ref().is_none_or(|f| at > f.at) {
            self.failure = Some(Failure { at, key, argument });
        }
    }

    fn space(&mut self) {
        while self.r.peek().is_some_and(blank) {
            self.r.skip();
        }
    }

    /// Что дальше после пробелов; указатель не сдвигается.
    fn ahead(&mut self) -> Option<char> {
        let mark = self.mark();
        self.space();
        let next = self.r.peek();
        self.rewind(mark);
        next
    }

    /// Один из названных знаков; при неудаче указатель остается, где был.
    fn eat(&mut self, accepted: &[char]) -> bool {
        let mark = self.mark();
        self.space();
        if self.r.peek().is_some_and(|c| accepted.contains(&c)) {
            self.r.skip();
            return true;
        }
        let shown: Vec<String> = accepted.iter().map(char::to_string).collect();
        self.fail("argument.literal.incorrect", Some(shown.join("|")));
        self.rewind(mark);
        false
    }

    fn take(&mut self, allowed: impl Fn(char) -> bool) -> &'a str {
        let rest = self.r.remaining();
        let start = self.mark();
        while self.r.peek().is_some_and(&allowed) {
            self.r.skip();
        }
        &rest[..self.mark() - start]
    }

    /// Цифры с подчеркиваниями внутри.
    fn numeral(&mut self, radix: u32, missing: &'static str) -> Option<String> {
        let mark = self.mark();
        self.space();
        let start = self.mark();
        let digits = self.take(|c| c == '_' || c.is_digit(radix));
        if digits.is_empty() {
            self.fail(missing, None);
        } else if digits.starts_with('_') || digits.ends_with('_') {
            self.rewind(start);
            self.fail("snbt.parser.underscore_not_allowed", None);
        } else {
            return Some(digits.to_string());
        }
        self.rewind(mark);
        None
    }

    fn decimal(&mut self) -> Option<String> {
        self.numeral(10, "snbt.parser.expected_decimal_numeral")
    }

    /// Знак, если есть: `true` у минуса.
    fn sign(&mut self) -> bool {
        !self.eat(&['+']) && self.eat(&['-'])
    }

    fn integer_suffix(&mut self) -> (Option<bool>, Option<Width>) {
        let mark = self.mark();
        for (prefix, signed) in [(['u', 'U'], false), (['s', 'S'], true)] {
            if self.eat(&prefix) {
                for (letters, width) in WIDTHS {
                    if self.eat(&letters) {
                        return (Some(signed), Some(width));
                    }
                }
            }
            self.rewind(mark);
        }
        for (letters, width) in WIDTHS {
            if self.eat(&letters) {
                return (None, Some(width));
            }
        }
        (None, None)
    }

    fn integer(&mut self) -> Option<Integer> {
        let start = self.mark();
        let minus = self.sign();
        let number = if self.eat(&['0']) {
            self.after_zero()
        } else {
            self.decimal().map(|digits| (10, digits))
        };
        let Some((radix, digits)) = number else {
            self.rewind(start);
            return None;
        };
        let (signed, width) = self.integer_suffix();
        Some(Integer {
            minus,
            radix,
            digits,
            signed,
            width,
        })
    }

    /// После ведущего нуля: `0x1F`, `0b01` или сам ноль.
    fn after_zero(&mut self) -> Option<(u32, String)> {
        let mark = self.mark();
        if self.eat(&['x', 'X']) {
            let hex = self.numeral(16, "snbt.parser.expected_hex_numeral");
            return hex.map(|digits| (16, digits));
        }
        if self.eat(&['b', 'B']) {
            if let Some(digits) = self.numeral(2, "snbt.parser.expected_binary_numeral") {
                return Some((2, digits));
            }
            // тогда `b` это суффикс байта после нуля
            self.rewind(mark);
        }
        if self.decimal().is_some() {
            self.fail("snbt.parser.leading_zero_not_allowed", None);
            return None;
        }
        Some((10, "0".to_string()))
    }

    /// Целое нужной ширины; иначе сообщение ровно то, что бросает Java.
    fn whole(&mut self, integer: &Integer, width: Width) -> Option<Tag> {
        let signed = integer.signed.unwrap_or(integer.radix == 10);
        if !signed && integer.minus {
            self.fail("snbt.parser.expected_non_negative_number", None);
            return None;
        }
        let sign = if integer.minus { "-" } else { "" };
        let text = format!("{sign}{}", integer.digits.replace('_', ""));
        match java_integer(&text, integer.radix, signed, width) {
            Ok(value) => Some(match width {
                Width::Byte => Tag::Byte(value as i8),
                Width::Short => Tag::Short(value as i16),
                Width::Int => Tag::Int(value as i32),
                Width::Long => Tag::Long(value),
            }),
            Err(message) => {
                self.fail("snbt.parser.number_parse_failure", Some(message));
                None
            }
        }
    }

    fn exponent(&mut self) -> Option<String> {
        let mark = self.mark();
        if self.eat(&['e', 'E']) {
            let sign = if self.sign() { "-" } else { "" };
            if let Some(digits) = self.decimal() {
                return Some(format!("e{sign}{digits}"));
            }
        }
        self.rewind(mark);
        None
    }

    /// `true` у `f`, `false` у `d`.
    fn float_suffix(&mut self) -> Option<bool> {
        if self.eat(&['f', 'F']) {
            Some(true)
        } else if self.eat(&['d', 'D']) {
            Some(false)
        } else {
            None
        }
    }

    /// Дробное: с точкой, с порядком или с суффиксом.
    fn float_text(&mut self) -> Option<(String, bool)> {
        let start = self.mark();
        let mut text = String::from(if self.sign() { "-" } else { "" });
        let digits = self.mark();
        if let Some(whole) = self.decimal()
            && self.eat(&['.'])
        {
            text += &whole;
            text.push('.');
            text += &self.decimal().unwrap_or_default();
            text += &self.exponent().unwrap_or_default();
            return Some((text, self.float_suffix() == Some(true)));
        }
        self.rewind(digits);
        if self.eat(&['.']) {
            // после точки без целой части другие записи уже не пробуются
            let Some(fraction) = self.decimal() else {
                self.rewind(start);
                return None;
            };
            text.push('.');
            text += &fraction;
            text += &self.exponent().unwrap_or_default();
            return Some((text, self.float_suffix() == Some(true)));
        }
        if let Some(whole) = self.decimal() {
            text += &whole;
            if let Some(exponent) = self.exponent() {
                text += &exponent;
                return Some((text, self.float_suffix() == Some(true)));
            }
            if let Some(float) = self.float_suffix() {
                return Some((text, float));
            }
        }
        self.rewind(start);
        None
    }

    fn float(&mut self) -> Option<Tag> {
        let start = self.mark();
        let (text, single) = self.float_text()?;
        let text = text.replace('_', "");
        let tag = if single {
            let value: Option<f32> = text.parse().ok().filter(|v: &f32| v.is_finite());
            value.map(Tag::Float)
        } else {
            let value: Option<f64> = text.parse().ok().filter(|v: &f64| v.is_finite());
            value.map(Tag::Double)
        };
        if tag.is_none() {
            self.fail("snbt.parser.infinity_not_allowed", None);
            self.rewind(start);
        }
        tag
    }

    fn value(&mut self) -> Option<Tag> {
        if self.depth >= DEPTH {
            self.fail("argument.nbt.depth", None);
            return None;
        }
        self.depth += 1;
        let tag = self.any_value();
        self.depth -= 1;
        tag
    }

    fn any_value(&mut self) -> Option<Tag> {
        if self.ahead().is_some_and(starts_number) {
            if let Some(tag) = self.float() {
                return Some(tag);
            }
            if let Some(integer) = self.integer() {
                let width = integer.width.unwrap_or(Width::Int);
                return self.whole(&integer, width);
            }
        }
        match self.ahead() {
            Some('"' | '\'') => self.quoted().map(Tag::String),
            Some('{') => self.map(),
            Some('[') => self.list(),
            _ => self.word(),
        }
    }

    fn quoted(&mut self) -> Option<String> {
        let start = self.mark();
        for (quote, other) in [('"', '\''), ('\'', '"')] {
            if self.eat(&[quote]) {
                let contents = self.contents(other);
                if self.eat(&[quote]) {
                    return Some(contents);
                }
                self.rewind(start);
                // после двойной кавычки одинарная уже не пробуется
                return None;
            }
        }
        None
    }

    /// Внутренность строки; чужая кавычка в ней обычный знак.
    fn contents(&mut self, other: char) -> String {
        let mut out = String::new();
        loop {
            let mark = self.mark();
            let plain = self.take(|c| !matches!(c, '"' | '\'' | '\\'));
            if !plain.is_empty() {
                out += plain;
                continue;
            }
            self.fail("snbt.parser.invalid_string_contents", None);
            if self.eat(&['\\'])
                && let Some(escaped) = self.escape()
            {
                out.push(escaped);
                continue;
            }
            self.rewind(mark);
            if self.eat(&[other]) {
                out.push(other);
                continue;
            }
            return out;
        }
    }

    fn escape(&mut self) -> Option<char> {
        const PLAIN: [(char, char); 9] = [
            ('b', '\u{8}'),
            ('s', ' '),
            ('t', '\t'),
            ('n', '\n'),
            ('f', '\u{c}'),
            ('r', '\r'),
            ('\\', '\\'),
            ('\'', '\''),
            ('"', '"'),
        ];
        for (letter, value) in PLAIN {
            if self.eat(&[letter]) {
                return Some(value);
            }
        }
        for (letter, size) in [('x', 2), ('u', 4), ('U', 8)] {
            let mark = self.mark();
            if !self.eat(&[letter]) {
                continue;
            }
            let rest = self.r.remaining();
            let start = self.mark();
            while self.mark() - start < size && self.r.peek().is_some_and(|c| c.is_ascii_hexdigit())
            {
                self.r.skip();
            }
            let hex = &rest[..self.mark() - start];
            if hex.len() < size {
                // место ошибки там, где начинались цифры
                self.rewind(start);
                self.fail("snbt.parser.expected_hex_escape", Some(size.to_string()));
                self.rewind(mark);
                continue;
            }
            let code = u32::from_str_radix(hex, 16).unwrap_or(u32::MAX);
            if code > 0x10_FFFF {
                let shown = format!("U+{code:08X}");
                self.fail("snbt.parser.invalid_codepoint", Some(shown));
                return None;
            }
            // половинки суррогатных пар строка Rust не держит
            return Some(char::from_u32(code).unwrap_or('\u{fffd}'));
        }
        if self.eat(&['N']) && self.eat(&['{']) {
            let name = self.take(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-'));
            if name.is_empty() {
                self.fail("snbt.parser.invalid_character_name", None);
            } else if self.eat(&['}']) {
                // таблицы имен Unicode у сервера нет
                self.fail("snbt.parser.invalid_character_name", None);
            }
        }
        None
    }

    /// Слово без кавычек после пробелов.
    fn unquoted(&mut self) -> Option<&'a str> {
        let mark = self.mark();
        self.space();
        let start = self.mark();
        let word = self.r.unquoted();
        if word.is_empty() {
            self.fail("snbt.parser.expected_unquoted_string", None);
            self.rewind(mark);
            return None;
        }
        debug_assert_eq!(start + word.len(), self.mark());
        Some(word)
    }

    /// Элементы через запятую, лишняя в конце допускается.
    fn separated<T>(&mut self, element: impl Fn(&mut Self) -> Option<T>) -> Vec<T> {
        let mut out = Vec::new();
        loop {
            if !out.is_empty() && !self.eat(&[',']) {
                return out;
            }
            let mark = self.mark();
            match element(self) {
                Some(found) => out.push(found),
                None => {
                    self.rewind(mark);
                    return out;
                }
            }
        }
    }

    /// Строка без кавычек, `true`, `false` или действие `bool()` и `uuid()`.
    fn word(&mut self) -> Option<Tag> {
        let start = self.mark();
        let word = self.unquoted()?;
        let mark = self.mark();
        let mut arguments = None;
        if self.eat(&['(']) {
            let items = self.separated(Self::value);
            if self.eat(&[')']) {
                arguments = Some(items);
            }
        }
        if arguments.is_none() {
            self.rewind(mark);
        }
        let tag = if word.starts_with(starts_number) {
            self.fail("snbt.parser.invalid_unquoted_start", None);
            None
        } else if let Some(arguments) = arguments {
            self.operation(word, &arguments)
        } else if word.eq_ignore_ascii_case("true") {
            Some(Tag::Byte(1))
        } else if word.eq_ignore_ascii_case("false") {
            Some(Tag::Byte(0))
        } else {
            Some(Tag::String(word.to_string()))
        };
        if tag.is_none() {
            self.rewind(start);
        }
        tag
    }

    fn operation(&mut self, name: &str, arguments: &[Tag]) -> Option<Tag> {
        match (name, arguments) {
            ("bool", [value]) => {
                // `getBooleanValue` смотрит только на младший байт числа
                let byte = match *value {
                    Tag::Byte(v) => Some(v),
                    Tag::Short(v) => Some(v as i8),
                    Tag::Int(v) => Some(v as i8),
                    Tag::Long(v) => Some(v as i8),
                    Tag::Float(v) => Some(v as i32 as i8),
                    Tag::Double(v) => Some(v as i32 as i8),
                    _ => None,
                };
                if byte.is_none() {
                    self.fail("snbt.parser.expected_number_or_boolean", None);
                }
                byte.map(|b| Tag::Byte(i8::from(b != 0)))
            }
            ("uuid", [value]) => {
                let uuid = value.as_str().and_then(java_uuid);
                if uuid.is_none() {
                    self.fail("snbt.parser.expected_string_uuid", None);
                }
                uuid.map(|u| Tag::IntArray([96, 64, 32, 0].map(|s| (u >> s) as i32).to_vec()))
            }
            _ => {
                let shown = format!("{name}/{}", arguments.len());
                self.fail("snbt.parser.no_such_operation", Some(shown));
                None
            }
        }
    }

    fn entry(&mut self) -> Option<(String, Tag)> {
        let start = self.mark();
        let key = match self.quoted() {
            Some(key) => key,
            None => self.unquoted()?.to_string(),
        };
        if self.eat(&[':'])
            && let Some(value) = self.value()
        {
            if !key.is_empty() {
                return Some((key, value));
            }
            self.fail("snbt.parser.empty_key", None);
        }
        self.rewind(start);
        None
    }

    fn map(&mut self) -> Option<Tag> {
        let start = self.mark();
        if !self.eat(&['{']) {
            return None;
        }
        let entries = self.separated(Self::entry);
        if !self.eat(&['}']) {
            self.rewind(start);
            return None;
        }
        let mut fields: Vec<(String, Tag)> = Vec::with_capacity(entries.len());
        for (key, value) in entries {
            // повторный ключ заменяет значение
            fields.retain(|f| f.0 != key);
            fields.push((key, value));
        }
        Some(Tag::Compound(fields))
    }

    /// Список или массив `[B;...]`, `[I;...]`, `[L;...]`.
    fn list(&mut self) -> Option<Tag> {
        let start = self.mark();
        if !self.eat(&['[']) {
            return None;
        }
        let mark = self.mark();
        let prefixes = [('B', Width::Byte), ('L', Width::Long), ('I', Width::Int)];
        let prefix = prefixes.into_iter().find(|&(c, _)| self.eat(&[c]));
        if let Some((_, kind)) = prefix
            && self.eat(&[';'])
        {
            let entries = self.separated(Self::integer);
            if self.eat(&[']']) {
                return self.array(kind, &entries);
            }
        } else {
            self.rewind(mark);
            let items = self.separated(Self::value);
            if self.eat(&[']']) {
                return Some(Tag::List(uniform(items)));
            }
        }
        self.rewind(start);
        None
    }

    fn array(&mut self, kind: Width, entries: &[Integer]) -> Option<Tag> {
        let mut values = Vec::with_capacity(entries.len());
        for entry in entries {
            let width = entry.width.unwrap_or(kind);
            let allowed = width == kind
                || match kind {
                    Width::Byte | Width::Short => false,
                    Width::Int => matches!(width, Width::Byte | Width::Short),
                    Width::Long => width != Width::Long,
                };
            if !allowed {
                self.fail("snbt.parser.invalid_array_element_type", None);
                return None;
            }
            values.push(self.whole(entry, width)?.as_long().unwrap_or(0));
        }
        Some(match kind {
            Width::Byte => Tag::ByteArray(values.into_iter().map(|v| v as u8).collect()),
            Width::Long => Tag::LongArray(values),
            _ => Tag::IntArray(values.into_iter().map(|v| v as i32).collect()),
        })
    }
}

/// `Byte.parseByte`, `Integer.parseUnsignedInt` и остальные: значение или текст исключения.
fn java_integer(text: &str, radix: u32, signed: bool, width: Width) -> Result<i64, String> {
    let suffix = if radix == 10 {
        String::new()
    } else {
        format!(" under radix {radix}")
    };
    let malformed = || format!("For input string: \"{text}\"{suffix}");
    let out_of_range = || format!("Value out of range. Value:\"{text}\" Radix:{radix}");
    if signed {
        return match width {
            Width::Byte | Width::Short => {
                let value = i32::from_str_radix(text, radix).map_err(|_| malformed())?;
                let limit = if width == Width::Byte { 0x80 } else { 0x8000 };
                let fits = (-limit..limit).contains(&value);
                fits.then_some(i64::from(value)).ok_or_else(out_of_range)
            }
            Width::Int => i32::from_str_radix(text, radix)
                .map(i64::from)
                .map_err(|_| malformed()),
            Width::Long => i64::from_str_radix(text, radix).map_err(|_| malformed()),
        };
    }
    let exceeds = |kind: &str| format!("String value {text} exceeds range of unsigned {kind}.");
    match width {
        Width::Byte | Width::Short => {
            let value = i32::from_str_radix(text, radix).map_err(|_| malformed())?;
            let bits = if width == Width::Byte { 8 } else { 16 };
            let fits = value >> bits == 0;
            fits.then_some(i64::from(value))
                .ok_or_else(|| format!("out of range: {value}"))
        }
        Width::Int => {
            if text.len() <= 5 || (radix == 10 && text.len() <= 9) {
                let value = i32::from_str_radix(text, radix).map_err(|_| malformed())?;
                return Ok(i64::from(value));
            }
            let value = i64::from_str_radix(text, radix).map_err(|_| malformed())?;
            u32::try_from(value)
                .map(|v| i64::from(v as i32))
                .map_err(|_| exceeds("int"))
        }
        Width::Long => u64::from_str_radix(text, radix)
            .map(|v| v as i64)
            .map_err(|_| exceeds("long")),
    }
}

/// `UUID.fromString`: пять шестнадцатеричных частей, лишние старшие разряды отбрасываются.
fn java_uuid(text: &str) -> Option<u128> {
    if text.len() > 36 {
        return None;
    }
    let parts: Vec<&str> = text.split('-').collect();
    let widths = [32, 16, 16, 16, 48];
    if parts.len() != widths.len() {
        return None;
    }
    let mut out = 0u128;
    for (part, bits) in parts.into_iter().zip(widths) {
        let value = i64::from_str_radix(part, 16).ok()? as u128;
        out = out << bits | value & ((1 << bits) - 1);
    }
    Some(out)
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
            compound @ Tag::Compound(_) => compound,
            other => Tag::Compound(vec![(String::new(), other)]),
        })
        .collect()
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
             k:[I;5],l:[L;6l],m:true,n:{},o:[1,two],p:0xFF,q:-1.0e2d,r:bool(2),\
             s:uuid(\"1-2-3-4-5\"),t:1_000,u:0b101,v:200ub,w:'a\\x41\"',x:.5,y:0b,}",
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
        assert_eq!(field("r"), Tag::Byte(1));
        assert_eq!(
            field("s"),
            Tag::IntArray(vec![1, 0x0002_0003, 0x0004_0000, 5])
        );
        assert_eq!(field("t"), Tag::Int(1000));
        assert_eq!(field("u"), Tag::Int(5));
        assert_eq!(field("v"), Tag::Byte(-56));
        assert_eq!(field("w"), Tag::String("aA\"".into()));
        assert_eq!(field("x"), Tag::Double(0.5));
        assert_eq!(field("y"), Tag::Byte(0));
    }

    #[test]
    fn rejects_what_is_not_a_compound() {
        for text in [
            "", "abc", "1", "{a}", "{a:}", "{a:1", "{a:999b}", "[1]", "{a:01}",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
