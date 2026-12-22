//! Кадры соединения: длина в `VarInt`. После включения сжатия добавляется длина распакованного
//! пакета (0, если пакет короче порога и не сжимался).

use std::io::{self, Read, Write};

use crate::wire::write_varint;

/// Самый длинный кадр: длина не больше трех байт `VarInt`.
pub const MAX_FRAME: usize = 2_097_151;
/// Самый длинный распакованный пакет.
pub const MAX_PACKET: usize = 8_388_608;

fn invalid(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).expect("запись в память");
    e.finish().expect("запись в память")
}

/// Кадр для пакета (номер и тело). `threshold`: порог сжатия, `None` до его включения.
pub fn encode(packet: &[u8], threshold: Option<usize>) -> Vec<u8> {
    let body = match threshold {
        None => return prefixed(packet),
        Some(t) if packet.len() < t => {
            let mut body = Vec::with_capacity(packet.len() + 1);
            write_varint(&mut body, 0);
            body.extend_from_slice(packet);
            body
        }
        Some(_) => {
            let mut body = Vec::new();
            write_varint(&mut body, packet.len() as i32);
            body.extend_from_slice(&zlib(packet));
            body
        }
    };
    prefixed(&body)
}

fn prefixed(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 3);
    write_varint(&mut out, body.len() as i32);
    out.extend_from_slice(body);
    out
}

fn read_varint(r: &mut impl Read, max_bytes: u32) -> io::Result<i32> {
    let mut v = 0u32;
    for i in 0..max_bytes {
        let mut b = [0u8];
        r.read_exact(&mut b)?;
        v |= u32::from(b[0] & 0x7F) << (7 * i);
        if b[0] & 0x80 == 0 {
            return Ok(v as i32);
        }
    }
    Err(invalid("слишком длинная длина кадра"))
}

/// Следующий пакет (номер и тело) из потока.
pub fn read(r: &mut impl Read, threshold: Option<usize>) -> io::Result<Vec<u8>> {
    let len = read_varint(r, 3)? as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(invalid(format!("неверная длина кадра {len}")));
    }
    let mut frame = vec![0; len];
    r.read_exact(&mut frame)?;
    if threshold.is_none() {
        return Ok(frame);
    }
    let mut rest = frame.as_slice();
    let plain = read_varint(&mut rest, 5)? as usize;
    if plain == 0 {
        return Ok(rest.to_vec());
    }
    if plain > MAX_PACKET || threshold.is_some_and(|t| plain < t) {
        return Err(invalid(format!("неверная длина сжатого пакета {plain}")));
    }
    let mut out = Vec::with_capacity(plain);
    flate2::read::ZlibDecoder::new(rest)
        .take(plain as u64 + 1)
        .read_to_end(&mut out)?;
    if out.len() != plain {
        return Err(invalid("длина распакованного пакета не совпала"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_with_and_without_compression() {
        let small = vec![5u8, 1, 2, 3];
        let big: Vec<u8> = (0..10_000u32).map(|i| (i % 7) as u8).collect();
        for threshold in [None, Some(256)] {
            let mut stream = Vec::new();
            stream.extend(encode(&small, threshold));
            stream.extend(encode(&big, threshold));
            let mut r = stream.as_slice();
            assert_eq!(read(&mut r, threshold).unwrap(), small);
            assert_eq!(read(&mut r, threshold).unwrap(), big);
            assert!(r.is_empty());
        }
        assert!(encode(&big, Some(256)).len() < 200);
    }
}
