//! Содержимое пакета чанка: палитровые контейнеры секций, упакованные карты высот и слои света.

use crate::wire::Writer;

/// Пакует значения по `bits` бит в длинные целые; значение не переходит через границу слова.
pub fn pack(values: impl ExactSizeIterator<Item = u64>, bits: u32) -> Vec<i64> {
    let per_long = (64 / bits) as usize;
    let mut out = vec![0i64; values.len().div_ceil(per_long)];
    for (i, v) in values.enumerate() {
        out[i / per_long] |= (v << ((i % per_long) as u32 * bits)) as i64;
    }
    out
}

fn bits_for(distinct: usize) -> u32 {
    usize::BITS - (distinct - 1).leading_zeros()
}

/// Что лежит в контейнере: от этого зависят ширины палитры.
#[derive(Clone, Copy)]
pub enum Container {
    /// 4096 состояний блоков секции; `global`: число всех состояний.
    Blocks { global: usize },
    /// 64 биома секции (4x4x4); `global`: число биомов реестра.
    Biomes { global: usize },
}

/// Контейнер из одного значения: то же, что [`paletted`] пишет для одинаковых, без их перебора.
pub fn paletted_single(value: u32, w: &mut Writer) {
    w.u8(0);
    w.varint(value as i32);
}

/// Палитровый контейнер (`PalettedContainer.write`). Если вариант один, пишется только он.
/// Когда вариантов мало, идут палитра и номера в ней, когда много, номера из реестра напрямую.
pub fn paletted(values: &[u32], kind: Container, w: &mut Writer) {
    let mut palette: Vec<u32> = Vec::new();
    let mut indices = Vec::with_capacity(values.len());
    let mut last = (u32::MAX, 0);
    for &v in values {
        if v != last.0 {
            let at = palette.iter().position(|&p| p == v).unwrap_or_else(|| {
                palette.push(v);
                palette.len() - 1
            });
            last = (v, at);
        }
        indices.push(last.1 as u64);
    }
    if palette.len() == 1 {
        w.u8(0);
        w.varint(palette[0] as i32);
        return;
    }
    let needed = bits_for(palette.len());
    let (bits, direct) = match kind {
        Container::Blocks { global } if needed > 8 => (bits_for(global), true),
        Container::Blocks { .. } => (needed.max(4), false),
        Container::Biomes { global } if needed > 3 => (bits_for(global), true),
        Container::Biomes { .. } => (needed, false),
    };
    w.u8(bits as u8);
    let longs = if direct {
        pack(values.iter().map(|&v| u64::from(v)), bits)
    } else {
        w.varint(palette.len() as i32);
        for &p in &palette {
            w.varint(p as i32);
        }
        pack(indices.into_iter(), bits)
    };
    for l in longs {
        w.i64(l);
    }
}

/// Слой света секции: по полубайту на блок, младший полубайт первым.
pub fn light_layer(values: &[u8]) -> [u8; 2048] {
    let mut out = [0u8; 2048];
    for (i, pair) in values.chunks_exact(2).enumerate() {
        out[i] = (pair[0] & 0x0F) | (pair[1] << 4);
    }
    out
}

/// Свет чанка для пакета: секции от одной под миром до одной над ним.
#[derive(Default)]
pub struct Light {
    pub sky_mask: Vec<i64>,
    pub block_mask: Vec<i64>,
    pub empty_sky_mask: Vec<i64>,
    pub empty_block_mask: Vec<i64>,
    pub sky: Vec<[u8; 2048]>,
    pub block: Vec<[u8; 2048]>,
}

fn set_bit(mask: &mut Vec<i64>, bit: usize) {
    if mask.len() <= bit / 64 {
        mask.resize(bit / 64 + 1, 0);
    }
    mask[bit / 64] |= 1 << (bit % 64);
}

impl Light {
    /// В `sky` и `block` секции по 4096 значений снизу вверх. Секция из одних нулей передается
    /// только битом в маске пустых.
    pub fn from_values<'a>(
        sky: impl IntoIterator<Item = &'a [u8; 4096]>,
        block: impl IntoIterator<Item = &'a [u8; 4096]>,
    ) -> Self {
        let mut light = Self::default();
        for (i, section) in sky.into_iter().enumerate() {
            if *section == [0; 4096] {
                set_bit(&mut light.empty_sky_mask, i);
            } else {
                set_bit(&mut light.sky_mask, i);
                light.sky.push(light_layer(section));
            }
        }
        for (i, section) in block.into_iter().enumerate() {
            if *section == [0; 4096] {
                set_bit(&mut light.empty_block_mask, i);
            } else {
                set_bit(&mut light.block_mask, i);
                light.block.push(light_layer(section));
            }
        }
        light
    }

    /// Только секции из масок `sky_sections` и `block_sections` (бит i: секция i) для пакета
    /// обновления света.
    pub fn from_sections<'a>(
        sky: impl IntoIterator<Item = &'a [u8; 4096]>,
        block: impl IntoIterator<Item = &'a [u8; 4096]>,
        sky_sections: u64,
        block_sections: u64,
    ) -> Self {
        let mut light = Self::default();
        for (i, section) in sky.into_iter().enumerate() {
            if sky_sections >> i & 1 == 0 {
                continue;
            }
            if *section == [0; 4096] {
                set_bit(&mut light.empty_sky_mask, i);
            } else {
                set_bit(&mut light.sky_mask, i);
                light.sky.push(light_layer(section));
            }
        }
        for (i, section) in block.into_iter().enumerate() {
            if block_sections >> i & 1 == 0 {
                continue;
            }
            if *section == [0; 4096] {
                set_bit(&mut light.empty_block_mask, i);
            } else {
                set_bit(&mut light.block_mask, i);
                light.block.push(light_layer(section));
            }
        }
        light
    }

    pub fn write(&self, w: &mut Writer) {
        w.long_array(&self.sky_mask);
        w.long_array(&self.block_mask);
        w.long_array(&self.empty_sky_mask);
        w.long_array(&self.empty_block_mask);
        for layers in [&self.sky, &self.block] {
            w.varint(layers.len() as i32);
            for layer in layers {
                w.byte_array(layer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Reader;

    fn unpack(longs: &[i64], bits: u32, n: usize) -> Vec<u64> {
        let per = (64 / bits) as usize;
        let mask = (1u64 << bits) - 1;
        (0..n)
            .map(|i| (longs[i / per] as u64 >> ((i % per) as u32 * bits)) & mask)
            .collect()
    }

    fn decode(bytes: &[u8], n: usize, direct_from: u32) -> Vec<u32> {
        let mut r = Reader::new(bytes);
        let bits = u32::from(r.u8().unwrap());
        if bits == 0 {
            return vec![r.varint().unwrap() as u32; n];
        }
        let palette: Option<Vec<u32>> = (bits < direct_from).then(|| {
            let len = r.varint().unwrap();
            (0..len).map(|_| r.varint().unwrap() as u32).collect()
        });
        let longs: Vec<i64> = (0..n.div_ceil((64 / bits) as usize))
            .map(|_| r.i64().unwrap())
            .collect();
        assert_eq!(r.remaining(), 0);
        unpack(&longs, bits, n)
            .into_iter()
            .map(|v| palette.as_ref().map_or(v as u32, |p| p[v as usize]))
            .collect()
    }

    #[test]
    fn paletted_containers_round_trip() {
        for distinct in [1u32, 2, 16, 17, 33, 200, 256, 257, 4096] {
            let values: Vec<u32> = (0..4096u32).map(|i| (i * 7 % distinct) * 3).collect();
            let mut w = Writer::new();
            paletted(&values, Container::Blocks { global: 30_000 }, &mut w);
            assert_eq!(
                decode(&w.into_vec(), 4096, 9),
                values,
                "{distinct} вариантов"
            );
        }
        for distinct in [1u32, 2, 4, 8, 9, 60] {
            let values: Vec<u32> = (0..64u32).map(|i| i % distinct).collect();
            let mut w = Writer::new();
            paletted(&values, Container::Biomes { global: 66 }, &mut w);
            assert_eq!(decode(&w.into_vec(), 64, 4), values, "{distinct} биомов");
        }
    }

    #[test]
    fn heightmap_packing() {
        let values: Vec<u64> = (0..256).map(|i| (i * 3) % 385).collect();
        let longs = pack(values.iter().copied(), 9);
        assert_eq!(longs.len(), 37);
        assert_eq!(unpack(&longs, 9, 256), values);
    }
}
