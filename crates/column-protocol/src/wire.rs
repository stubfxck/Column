//! Примитивы провода: целые в big-endian, `VarInt`, строки, `UUID`, позиции блоков, NBT.

use column_nbt::Tag;

use crate::Result;

/// Пишет один пакет: номер и тело.
#[derive(Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Пакет с номером `id`.
    pub fn packet(id: i32) -> Self {
        let mut w = Self::new();
        w.varint(id);
        w
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn i8(&mut self, v: i8) {
        self.buf.push(v as u8);
    }

    pub fn bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    pub fn u16(&mut self, v: u16) {
        self.bytes(&v.to_be_bytes());
    }

    pub fn i16(&mut self, v: i16) {
        self.bytes(&v.to_be_bytes());
    }

    pub fn i32(&mut self, v: i32) {
        self.bytes(&v.to_be_bytes());
    }

    pub fn i64(&mut self, v: i64) {
        self.bytes(&v.to_be_bytes());
    }

    pub fn f32(&mut self, v: f32) {
        self.bytes(&v.to_bits().to_be_bytes());
    }

    pub fn f64(&mut self, v: f64) {
        self.bytes(&v.to_bits().to_be_bytes());
    }

    pub fn bytes(&mut self, v: &[u8]) {
        self.buf.extend_from_slice(v);
    }

    pub fn varint(&mut self, v: i32) {
        write_varint(&mut self.buf, v);
    }

    pub fn varlong(&mut self, v: i64) {
        let mut v = v as u64;
        loop {
            if v < 0x80 {
                self.buf.push(v as u8);
                return;
            }
            self.buf.push(v as u8 | 0x80);
            v >>= 7;
        }
    }

    /// Длина и байты.
    pub fn byte_array(&mut self, v: &[u8]) {
        self.varint(v.len() as i32);
        self.bytes(v);
    }

    pub fn string(&mut self, v: &str) {
        self.byte_array(v.as_bytes());
    }

    /// `LpVec3`: три числа по 15 бит с общим множителем, нулевой вектор занимает один байт.
    pub fn lp_vec3(&mut self, v: [f64; 3]) {
        const LIMIT: f64 = 1.717_986_918_3e10;
        let v = v.map(|c| {
            if c.is_nan() {
                0.0
            } else {
                c.clamp(-LIMIT, LIMIT)
            }
        });
        let length = v.iter().fold(0.0f64, |m, c| m.max(c.abs()));
        if length < 3.051_944_088_384_301e-5 {
            self.u8(0);
            return;
        }
        let scale = length.ceil() as i64;
        let partial = scale & 3 != scale;
        let markers = if partial { scale & 3 | 4 } else { scale };
        let pack = |c: f64| ((c / scale as f64 * 0.5 + 0.5) * 32766.0).round() as i64;
        let bits = markers | pack(v[0]) << 3 | pack(v[1]) << 18 | pack(v[2]) << 33;
        self.u8(bits as u8);
        self.u8((bits >> 8) as u8);
        self.i32((bits >> 16) as i32);
        if partial {
            self.varint((scale >> 2) as i32);
        }
    }

    pub fn uuid(&mut self, v: u128) {
        self.bytes(&v.to_be_bytes());
    }

    /// Длина и длинные целые (`writeLongArray`, `writeBitSet`).
    pub fn long_array(&mut self, v: &[i64]) {
        self.varint(v.len() as i32);
        for &x in v {
            self.i64(x);
        }
    }

    pub fn position(&mut self, x: i32, y: i32, z: i32) {
        self.i64(pack_position(x, y, z));
    }

    pub fn nbt(&mut self, tag: &Tag) {
        column_nbt::write_network(tag, &mut self.buf);
    }

    /// Текст компонента чата: строка NBT читается клиентом как обычный текст.
    pub fn text(&mut self, text: &str) {
        self.nbt(&Tag::String(text.to_string()));
    }
}

pub fn write_varint(buf: &mut Vec<u8>, v: i32) {
    let mut v = v as u32;
    loop {
        if v < 0x80 {
            buf.push(v as u8);
            return;
        }
        buf.push(v as u8 | 0x80);
        v >>= 7;
    }
}

/// Позиция блока одним числом: `x` 26 бит, `z` 26 бит, `y` 12 бит.
pub fn pack_position(x: i32, y: i32, z: i32) -> i64 {
    ((i64::from(x) & 0x3FF_FFFF) << 38)
        | ((i64::from(z) & 0x3FF_FFFF) << 12)
        | (i64::from(y) & 0xFFF)
}

pub fn unpack_position(v: i64) -> (i32, i32, i32) {
    let x = (v >> 38) as i32;
    let y = (v << 52 >> 52) as i32;
    let z = (v << 26 >> 38) as i32;
    (x, y, z)
}

/// Читает тело пакета.
pub struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    pub fn remaining(&self) -> usize {
        self.data.len()
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.data.len() {
            return Err(format!(
                "пакет оборван: нужно {n} байт, есть {}",
                self.data.len()
            ));
        }
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("длина проверена"))
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }

    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    pub fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.array()?))
    }

    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.array()?))
    }

    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(u32::from_be_bytes(self.array()?)))
    }

    pub fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_bits(u64::from_be_bytes(self.array()?)))
    }

    /// `LpVec3.read`.
    pub fn lp_vec3(&mut self) -> Result<[f64; 3]> {
        let lowest = self.u8()?;
        if lowest == 0 {
            return Ok([0.0; 3]);
        }
        let middle = self.u8()?;
        let highest = u64::from(self.i32()? as u32);
        let bits = highest << 16 | u64::from(middle) << 8 | u64::from(lowest);
        let mut scale = u64::from(lowest & 3);
        if lowest & 4 != 0 {
            scale |= u64::from(self.varint()? as u32) << 2;
        }
        let part = |shift: u32| {
            let packed = (bits >> shift & 32767).min(32766) as f64;
            (packed * 2.0 / 32766.0 - 1.0) * scale as f64
        };
        Ok([part(3), part(18), part(33)])
    }

    pub fn varint(&mut self) -> Result<i32> {
        let mut v = 0u32;
        for i in 0..5 {
            let b = self.u8()?;
            v |= u32::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(v as i32);
            }
        }
        Err("VarInt длиннее пяти байт".into())
    }

    /// Строка не длиннее `max` символов.
    pub fn string(&mut self, max: usize) -> Result<String> {
        let len = usize::try_from(self.varint()?).map_err(|_| "отрицательная длина строки")?;
        if len > max * 3 {
            return Err(format!("строка длиннее {max} символов"));
        }
        let s = std::str::from_utf8(self.take(len)?).map_err(|_| "строка не в UTF-8")?;
        if s.encode_utf16().count() > max {
            return Err(format!("строка длиннее {max} символов"));
        }
        Ok(s.to_string())
    }

    pub fn uuid(&mut self) -> Result<u128> {
        Ok(u128::from_be_bytes(self.array()?))
    }

    pub fn position(&mut self) -> Result<(i32, i32, i32)> {
        Ok(unpack_position(self.i64()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Байты сняты с `LpVec3.write` ванили 26.2.
    #[test]
    fn lp_vec3_reads_back() {
        for v in [[0.0, 1.5, 0.0], [-0.25, 0.9, 0.3], [12.0, -3.5, 0.01]] {
            let mut w = Writer::default();
            w.lp_vec3(v);
            let bytes = w.into_vec();
            let read = Reader::new(&bytes).lp_vec3().unwrap();
            for (a, b) in read.iter().zip(v) {
                assert!((a - b).abs() < 1.0e-3, "{read:?} {v:?}");
            }
        }
    }

    #[test]
    fn lp_vec3_matches_vanilla() {
        let cases: [([f64; 3], &str); 7] = [
            ([0.0, 0.0, 0.0], "00"),
            ([1e-6, -1e-6, 0.0], "00"),
            ([0.1, -0.04, 0.25], "29339ffef5c2"),
            ([-1.0, 0.2, 1.0], "0100fffd3330"),
            ([3.5, -7.25, 0.001], "fcdf8002180202"),
            ([0.0, 100.5, -3.0], "fdff7c31feb519"),
            ([1_234_567.0, -0.5, 9.0], "f7ff7ffeffffa1eb12"),
        ];
        for (value, expected) in cases {
            let mut w = Writer::new();
            w.lp_vec3(value);
            let got: String = w.into_vec().iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(got, expected, "{value:?}");
        }
    }

    #[test]
    fn varint_round_trip() {
        for v in [
            0,
            1,
            127,
            128,
            255,
            25565,
            2_097_151,
            i32::MAX,
            -1,
            i32::MIN,
        ] {
            let mut w = Writer::new();
            w.varint(v);
            let bytes = w.into_vec();
            assert_eq!(Reader::new(&bytes).varint().unwrap(), v, "{bytes:02x?}");
        }
        let mut w = Writer::new();
        w.varint(-1);
        assert_eq!(w.into_vec(), [0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
    }

    #[test]
    fn position_round_trip() {
        for p in [(0, 0, 0), (1, -64, -1), (-30_000_000, 319, 29_999_999)] {
            assert_eq!(unpack_position(pack_position(p.0, p.1, p.2)), p);
        }
    }
}
