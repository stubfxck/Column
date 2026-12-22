//! Точки интереса в формате ванили (`poi/r.X.Z.mca`). Сервер ведет из них только порталы Нижнего
//! мира: по ним ищется выход. Чужие записи сохраняются.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use column_nbt::Tag;
use flate2::Compression;
use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::ZlibEncoder;

use crate::region::{self, RegionFile};
use crate::{DATA_VERSION, Result};

const PORTAL: &str = "minecraft:nether_portal";

type Pos = (i32, i32, i32);

fn text(e: impl std::fmt::Display) -> String {
    format!("poi: {e}")
}

fn read_chunk(region: &mut RegionFile, x: i32, z: i32) -> Result<Option<Tag>> {
    let Some((compression, data)) = region.read(x, z).map_err(text)? else {
        return Ok(None);
    };
    let mut plain = Vec::new();
    match compression {
        region::GZIP => GzDecoder::new(&data[..]).read_to_end(&mut plain),
        region::ZLIB => ZlibDecoder::new(&data[..]).read_to_end(&mut plain),
        region::PLAIN => (&data[..]).read_to_end(&mut plain),
        other => return Err(format!("poi: сжатие {other} не поддерживается")),
    }
    .map_err(text)?;
    column_nbt::parse(&plain).map(Some).map_err(text)
}

fn records(section: &Tag) -> &[Tag] {
    section
        .get("Records")
        .and_then(Tag::as_list)
        .unwrap_or_default()
}

fn portal(record: &Tag) -> bool {
    record.get("type").and_then(Tag::as_str) == Some(PORTAL)
}

/// Все порталы из файлов каталога `dir`; нет каталога, нет и порталов.
pub fn load_portals(dir: &Path) -> Result<BTreeSet<Pos>> {
    let mut out = BTreeSet::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(text(e)),
    };
    for entry in entries {
        let name = entry.map_err(text)?.file_name();
        let mut parts = name.to_str().unwrap_or_default().split('.');
        let (Some("r"), Some(rx), Some(rz), Some("mca")) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(rx), Ok(rz)) = (rx.parse::<i32>(), rz.parse::<i32>()) else {
            continue;
        };
        let Some(mut region) = RegionFile::open(dir, rx, rz, false).map_err(text)? else {
            continue;
        };
        for index in 0..1024 {
            let (x, z) = (rx * 32 + index % 32, rz * 32 + index / 32);
            let Some(tag) = read_chunk(&mut region, x, z)? else {
                continue;
            };
            let Some(Tag::Compound(sections)) = tag.get("Sections") else {
                continue;
            };
            for record in sections.iter().flat_map(|(_, s)| records(s)) {
                if let Some(Tag::IntArray(pos)) = record.get("pos")
                    && let [x, y, z] = pos[..]
                    && portal(record)
                {
                    out.insert((x, y, z));
                }
            }
        }
    }
    Ok(out)
}

fn compound(entries: Vec<(&str, Tag)>) -> Tag {
    Tag::Compound(
        entries
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    )
}

/// Заменяет порталы чанка в записи `old` на `portals`. Новые секции помечаются непроверенными:
/// ваниль сама найдет в них остальное.
fn rewrite(old: Option<Tag>, portals: &[Pos]) -> Tag {
    let mut sections: BTreeMap<i32, (bool, Vec<Tag>)> = BTreeMap::new();
    if let Some(Tag::Compound(saved)) = old.as_ref().and_then(|t| t.get("Sections")) {
        for (name, section) in saved {
            let Ok(y) = name.parse() else {
                continue;
            };
            let valid = matches!(section.get("Valid"), Some(Tag::Byte(1)));
            let others = records(section).iter().filter(|r| !portal(r));
            sections.insert(y, (valid, others.cloned().collect()));
        }
    }
    for &(x, y, z) in portals {
        sections.entry(y >> 4).or_default().1.push(compound(vec![
            ("pos", Tag::IntArray(vec![x, y, z])),
            ("type", Tag::String(PORTAL.into())),
            ("free_tickets", Tag::Int(0)),
        ]));
    }
    let sections = sections
        .into_iter()
        .map(|(y, (valid, records))| {
            let section = compound(vec![
                ("Valid", Tag::Byte(i8::from(valid))),
                ("Records", Tag::List(records)),
            ]);
            (y.to_string(), section)
        })
        .collect();
    compound(vec![
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("Sections", Tag::Compound(sections)),
    ])
}

/// Записывает порталы чанков `chunks`; `portals` это все порталы измерения.
pub fn save_portals(
    dir: &Path,
    chunks: &BTreeSet<(i32, i32)>,
    portals: &BTreeSet<Pos>,
) -> Result<()> {
    if chunks.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(text)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32);
    for &(cx, cz) in chunks {
        let inside: Vec<Pos> = portals
            .iter()
            .filter(|p| (p.0 >> 4, p.2 >> 4) == (cx, cz))
            .copied()
            .collect();
        let mut region = RegionFile::open(dir, cx >> 5, cz >> 5, true)
            .map_err(text)?
            .ok_or("poi: region-файл не создан")?;
        let tag = rewrite(read_chunk(&mut region, cx, cz)?, &inside);
        let mut plain = Vec::new();
        column_nbt::write_named(&tag, &mut plain);
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        let data = zlib
            .write_all(&plain)
            .and_then(|()| zlib.finish())
            .map_err(text)?;
        region
            .write(cx, cz, region::ZLIB, &data, now)
            .map_err(text)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portals_survive_and_foreign_records_stay() {
        let dir = std::env::temp_dir().join(format!("column-poi-{}", std::process::id()));
        let chunks = BTreeSet::from([(-1, 2), (40, 0)]);
        let portals = BTreeSet::from([(-3, 70, 33), (-3, 71, 33), (645, -12, 7)]);
        save_portals(&dir, &chunks, &portals).unwrap();
        assert_eq!(load_portals(&dir).unwrap(), portals);

        // чужая запись переживает перезапись порталов чанка
        let bed = compound(vec![("type", Tag::String("minecraft:home".into()))]);
        let section = compound(vec![
            ("Valid", Tag::Byte(1)),
            ("Records", Tag::List(vec![bed])),
        ]);
        let tag = rewrite(
            Some(compound(vec![("Sections", compound(vec![("4", section)]))])),
            &[(1, 70, 1)],
        );
        let kept = records(tag.get("Sections").unwrap().get("4").unwrap());
        assert_eq!(kept.len(), 2);

        save_portals(&dir, &chunks, &BTreeSet::new()).unwrap();
        assert_eq!(load_portals(&dir).unwrap(), BTreeSet::new());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
