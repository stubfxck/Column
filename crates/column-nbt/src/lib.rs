//! NBT: двоичный формат тегов Minecraft. Читается с диска (в том числе сжатый gzip), пишется
//! на диск (корень с именем) и в сеть (корень без имени, как с протокола 1.20.2).
//!
//! Строки в NBT это "модифицированный UTF-8" Java: нулевой символ кодируется двумя байтами,
//! символы вне основной плоскости идут парой суррогатов по три байта.

use std::io::Read;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<Tag>),
    Compound(Vec<(String, Tag)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    pub fn get(&self, key: &str) -> Option<&Tag> {
        match self {
            Tag::Compound(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Tag]> {
        match self {
            Tag::List(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Tag::String(s) => Some(s),
            _ => None,
        }
    }

    /// Числовой тег как `i32` (байт, короткое, целое).
    pub fn as_int(&self) -> Option<i32> {
        match self {
            Tag::Byte(v) => Some(*v as i32),
            Tag::Short(v) => Some(*v as i32),
            Tag::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_long(&self) -> Option<i64> {
        match self {
            Tag::Long(v) => Some(*v),
            other => other.as_int().map(i64::from),
        }
    }

    /// Номер типа тега в двоичном формате.
    pub fn kind(&self) -> u8 {
        match self {
            Tag::Byte(_) => 1,
            Tag::Short(_) => 2,
            Tag::Int(_) => 3,
            Tag::Long(_) => 4,
            Tag::Float(_) => 5,
            Tag::Double(_) => 6,
            Tag::ByteArray(_) => 7,
            Tag::String(_) => 8,
            Tag::List(_) => 9,
            Tag::Compound(_) => 10,
            Tag::IntArray(_) => 11,
            Tag::LongArray(_) => 12,
        }
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.data.len());
        let end = end.ok_or("NBT: неожиданный конец данных")?;
        let s = &self.data[self.at..end];
        self.at = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn len(&mut self) -> Result<usize> {
        let n = self.i32()?;
        usize::try_from(n).map_err(|_| "NBT: отрицательная длина".to_string())
    }

    fn string(&mut self) -> Result<String> {
        let n = self.i16()? as u16 as usize;
        Ok(decode_modified_utf8(self.take(n)?))
    }

    fn payload(&mut self, kind: u8, depth: u32) -> Result<Tag> {
        if depth > 512 {
            return Err("NBT: слишком глубокая вложенность".into());
        }
        Ok(match kind {
            1 => Tag::Byte(self.u8()? as i8),
            2 => Tag::Short(self.i16()?),
            3 => Tag::Int(self.i32()?),
            4 => Tag::Long(self.i64()?),
            5 => Tag::Float(f32::from_bits(self.i32()? as u32)),
            6 => Tag::Double(f64::from_bits(self.i64()? as u64)),
            7 => {
                let n = self.len()?;
                Tag::ByteArray(self.take(n)?.to_vec())
            }
            8 => Tag::String(self.string()?),
            9 => {
                let item = self.u8()?;
                let n = self.len()?;
                let mut v = Vec::with_capacity(n.min(1 << 16));
                for _ in 0..n {
                    v.push(self.payload(item, depth + 1)?);
                }
                Tag::List(v)
            }
            10 => {
                let mut entries = Vec::new();
                loop {
                    let k = self.u8()?;
                    if k == 0 {
                        break;
                    }
                    let name = self.string()?;
                    entries.push((name, self.payload(k, depth + 1)?));
                }
                Tag::Compound(entries)
            }
            11 => {
                let n = self.len()?;
                Tag::IntArray((0..n).map(|_| self.i32()).collect::<Result<_>>()?)
            }
            12 => {
                let n = self.len()?;
                Tag::LongArray((0..n).map(|_| self.i64()).collect::<Result<_>>()?)
            }
            other => return Err(format!("NBT: неизвестный тип тега {other}")),
        })
    }
}

fn decode_modified_utf8(bytes: &[u8]) -> String {
    if bytes.is_ascii() {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut units = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i] as u16;
        let tail = |k: usize| bytes.get(i + k).map_or(0, |&c| u16::from(c) & 0x3F);
        let (unit, len) = if b < 0x80 {
            (b, 1)
        } else if b & 0xE0 == 0xC0 {
            (((b & 0x1F) << 6) | tail(1), 2)
        } else {
            (((b & 0x0F) << 12) | (tail(1) << 6) | tail(2), 3)
        };
        units.push(unit);
        i += len;
    }
    String::from_utf16_lossy(&units)
}

fn write_string(s: &str, out: &mut Vec<u8>) {
    let at = out.len();
    out.extend_from_slice(&[0, 0]);
    for unit in s.encode_utf16() {
        match unit {
            0x0001..=0x007F => out.push(unit as u8),
            0 | 0x0080..=0x07FF => {
                out.push(0xC0 | (unit >> 6) as u8);
                out.push(0x80 | (unit & 0x3F) as u8);
            }
            _ => {
                out.push(0xE0 | (unit >> 12) as u8);
                out.push(0x80 | ((unit >> 6) & 0x3F) as u8);
                out.push(0x80 | (unit & 0x3F) as u8);
            }
        }
    }
    let len = (out.len() - at - 2) as u16;
    out[at..at + 2].copy_from_slice(&len.to_be_bytes());
}

fn write_payload(tag: &Tag, out: &mut Vec<u8>) {
    let length = |n: usize, out: &mut Vec<u8>| out.extend_from_slice(&(n as i32).to_be_bytes());
    match tag {
        Tag::Byte(v) => out.push(*v as u8),
        Tag::Short(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Float(v) => out.extend_from_slice(&v.to_bits().to_be_bytes()),
        Tag::Double(v) => out.extend_from_slice(&v.to_bits().to_be_bytes()),
        Tag::ByteArray(v) => {
            length(v.len(), out);
            out.extend_from_slice(v);
        }
        Tag::String(v) => write_string(v, out),
        Tag::List(v) => {
            out.push(v.first().map_or(0, Tag::kind));
            length(v.len(), out);
            for item in v {
                write_payload(item, out);
            }
        }
        Tag::Compound(entries) => {
            for (name, value) in entries {
                out.push(value.kind());
                write_string(name, out);
                write_payload(value, out);
            }
            out.push(0);
        }
        Tag::IntArray(v) => {
            length(v.len(), out);
            for x in v {
                out.extend_from_slice(&x.to_be_bytes());
            }
        }
        Tag::LongArray(v) => {
            length(v.len(), out);
            for x in v {
                out.extend_from_slice(&x.to_be_bytes());
            }
        }
    }
}

/// Сетевая форма: номер типа и содержимое, без имени корня.
pub fn write_network(tag: &Tag, out: &mut Vec<u8>) {
    out.push(tag.kind());
    write_payload(tag, out);
}

/// Дисковая форма: корень с пустым именем.
pub fn write_named(tag: &Tag, out: &mut Vec<u8>) {
    out.push(tag.kind());
    write_string("", out);
    write_payload(tag, out);
}

/// Длина сетевого тега без имени в начале `data`.
pub fn network_len(data: &[u8]) -> Result<usize> {
    let mut r = Reader { data, at: 0 };
    let kind = r.u8()?;
    if kind != 0 {
        r.payload(kind, 0)?;
    }
    Ok(r.at)
}

/// Корневой тег несжатого NBT (имя корня отбрасывается).
pub fn parse(data: &[u8]) -> Result<Tag> {
    let mut r = Reader { data, at: 0 };
    let kind = r.u8()?;
    if kind != 10 {
        return Err("NBT: корень не составной тег".into());
    }
    let _ = r.string()?;
    r.payload(kind, 0)
}

/// Значение без имени в корне, как оно ходит по сети: тип и тело.
pub fn parse_network(data: &[u8]) -> Result<Tag> {
    let mut r = Reader { data, at: 0 };
    let kind = r.u8()?;
    r.payload(kind, 0)
}

/// Корневой тег NBT, сжатого gzip (формат `.nbt` в данных ванили).
pub fn parse_gzip(data: &[u8]) -> Result<Tag> {
    let mut plain = Vec::new();
    flate2::read::GzDecoder::new(data)
        .read_to_end(&mut plain)
        .map_err(|e| format!("NBT: gzip: {e}"))?;
    parse(&plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_compound() {
        // {"a": 5b, "l": [1, 2], "s": "hi"}
        let mut b = vec![10, 0, 0];
        b.extend([1, 0, 1, b'a', 5]);
        b.extend([9, 0, 1, b'l', 3, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2]);
        b.extend([8, 0, 1, b's', 0, 2, b'h', b'i']);
        b.push(0);
        let t = parse(&b).unwrap();
        assert_eq!(t.get("a"), Some(&Tag::Byte(5)));
        assert_eq!(
            t.get("l").and_then(Tag::as_list),
            Some(&[Tag::Int(1), Tag::Int(2)][..])
        );
        assert_eq!(t.get("s").and_then(Tag::as_str), Some("hi"));
        let mut out = Vec::new();
        write_named(&t, &mut out);
        assert_eq!(out, b);
    }

    #[test]
    fn writes_java_strings() {
        // Нулевой символ дает C0 80, эмодзи два суррогата по три байта.
        let tag = Tag::String("a\0\u{1F600}".into());
        let mut out = Vec::new();
        write_network(&tag, &mut out);
        assert_eq!(
            out,
            [
                8, 0, 9, b'a', 0xC0, 0x80, 0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80
            ]
        );
        assert_eq!(decode_modified_utf8(&out[3..]), "a\0\u{1F600}");
    }
}
