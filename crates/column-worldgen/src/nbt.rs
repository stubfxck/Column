//! Чтение NBT (в том числе сжатого gzip): шаблоны построек и данные чанков.

use std::io::Read;

use crate::data::Result;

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
        let bytes = self.take(n)?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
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
    }
}
