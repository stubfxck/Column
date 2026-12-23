//! Файл региона Anvil: 32x32 чанка. В начале две таблицы по 1024 записи (место в секторах по
//! 4 КиБ и время записи), дальше данные чанков. Чанк, которому мало 255 секторов, лежит в
//! отдельном файле `c.X.Z.mcc`.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use column_nbt::Tag;
use flate2::Compression;
use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::ZlibEncoder;

const SECTOR: usize = 4096;
/// Флаг в байте сжатия: данные чанка в отдельном файле.
const EXTERNAL: u8 = 128;
pub(crate) const GZIP: u8 = 1;
pub(crate) const ZLIB: u8 = 2;
pub(crate) const PLAIN: u8 = 3;

pub(crate) struct RegionFile {
    file: File,
    dir: PathBuf,
    /// Место чанка: первый сектор << 8 | число секторов; 0, если чанка нет.
    locations: [u32; 1024],
    /// Занятые секторы.
    used: Vec<bool>,
}

fn entry(x: i32, z: i32) -> usize {
    ((x & 31) + (z & 31) * 32) as usize
}

fn sectors(location: u32) -> std::ops::Range<usize> {
    let start = (location >> 8) as usize;
    start..start + (location & 255) as usize
}

fn broken(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

impl RegionFile {
    /// Открывает `r.X.Z.mca`; `None`, если файла нет и `create` не задан.
    pub fn open(dir: &Path, rx: i32, rz: i32, create: bool) -> io::Result<Option<Self>> {
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(dir.join(format!("r.{rx}.{rz}.mca")));
        let mut file = match opened {
            Ok(file) => file,
            Err(e) if !create && e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let len = file.metadata()?.len();
        let mut header = Vec::with_capacity(2 * SECTOR);
        Read::by_ref(&mut file)
            .take(2 * SECTOR as u64)
            .read_to_end(&mut header)?;
        header.resize(2 * SECTOR, 0);
        let mut region = Self {
            file,
            dir: dir.to_path_buf(),
            locations: [0; 1024],
            used: vec![true; 2],
        };
        for (i, &bytes) in header[..SECTOR].as_chunks::<4>().0.iter().enumerate() {
            let location = u32::from_be_bytes(bytes);
            let place = sectors(location);
            // Испорченные записи отбрасываются, как в ванили.
            if place.start < 2 || place.is_empty() || (place.start * SECTOR) as u64 >= len {
                continue;
            }
            region.locations[i] = location;
            region.mark(place, true);
        }
        Ok(Some(region))
    }

    fn mark(&mut self, place: std::ops::Range<usize>, used: bool) {
        if self.used.len() < place.end {
            self.used.resize(place.end, false);
        }
        self.used[place].fill(used);
    }

    /// Первое свободное место из `count` секторов подряд.
    fn allocate(&mut self, count: usize) -> usize {
        let mut start = 2;
        while start < self.used.len() {
            let end = (start + count).min(self.used.len());
            match self.used[start..end].iter().rposition(|&u| u) {
                Some(taken) => start += taken + 1,
                None => break,
            }
        }
        self.mark(start..start + count, true);
        start
    }

    fn external(&self, x: i32, z: i32) -> PathBuf {
        self.dir.join(format!("c.{x}.{z}.mcc"))
    }

    /// Номер сжатия и сжатые данные чанка с координатами `(x, z)`.
    pub fn read(&mut self, x: i32, z: i32) -> io::Result<Option<(u8, Vec<u8>)>> {
        let place = sectors(self.locations[entry(x, z)]);
        if place.is_empty() {
            return Ok(None);
        }
        self.file
            .seek(SeekFrom::Start((place.start * SECTOR) as u64))?;
        let mut data = Vec::with_capacity(place.len() * SECTOR);
        Read::by_ref(&mut self.file)
            .take((place.len() * SECTOR) as u64)
            .read_to_end(&mut data)?;
        if data.len() < 5 {
            return Err(broken("обрезанный заголовок чанка"));
        }
        let len = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
        let compression = data[4];
        if compression & EXTERNAL != 0 {
            let data = std::fs::read(self.external(x, z))?;
            return Ok(Some((compression & !EXTERNAL, data)));
        }
        if len == 0 || 4 + len > data.len() {
            return Err(broken("обрезанные данные чанка"));
        }
        data.truncate(4 + len);
        data.drain(..5);
        Ok(Some((compression, data)))
    }

    /// Пишет чанк на свободное место; старое освобождается только после записи заголовка, поэтому
    /// оборванная запись не портит прежнюю версию.
    pub fn write(
        &mut self,
        x: i32,
        z: i32,
        compression: u8,
        data: &[u8],
        time: u32,
    ) -> io::Result<()> {
        let external = data.len() + 5 > 255 * SECTOR;
        let temp = self.dir.join(format!("c.{x}.{z}.mcc.tmp"));
        let mut record = Vec::new();
        if external {
            std::fs::write(&temp, data)?;
            record.extend(1u32.to_be_bytes());
            record.push(compression | EXTERNAL);
        } else {
            record.extend((data.len() as u32 + 1).to_be_bytes());
            record.push(compression);
            record.extend_from_slice(data);
        }
        let count = record.len().div_ceil(SECTOR);
        record.resize(count * SECTOR, 0);
        let start = self.allocate(count);
        let i = entry(x, z);
        let location = (start as u32) << 8 | count as u32;
        let written = self
            .write_at(start * SECTOR, &record)
            .and_then(|()| self.write_at(i * 4, &location.to_be_bytes()))
            .and_then(|()| self.write_at(SECTOR + i * 4, &time.to_be_bytes()));
        if let Err(e) = written {
            self.mark(start..start + count, false);
            return Err(e);
        }
        let old = std::mem::replace(&mut self.locations[i], location);
        self.mark(sectors(old), false);
        if external {
            std::fs::rename(&temp, self.external(x, z))
        } else {
            match std::fs::remove_file(self.external(x, z)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }

    /// Забывает чанк: запись из заголовка стирается, ее сектора свободны.
    pub fn remove(&mut self, x: i32, z: i32) -> io::Result<()> {
        let i = entry(x, z);
        if self.locations[i] == 0 {
            return Ok(());
        }
        self.write_at(i * 4, &[0; 4])?;
        self.write_at(SECTOR + i * 4, &[0; 4])?;
        let old = std::mem::take(&mut self.locations[i]);
        self.mark(sectors(old), false);
        match std::fs::remove_file(self.external(x, z)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Корень NBT чанка с координатами `(x, z)`.
    pub fn read_tag(&mut self, x: i32, z: i32) -> io::Result<Option<Tag>> {
        let Some((compression, data)) = self.read(x, z)? else {
            return Ok(None);
        };
        let mut plain = Vec::new();
        match compression {
            GZIP => GzDecoder::new(&data[..]).read_to_end(&mut plain)?,
            ZLIB => ZlibDecoder::new(&data[..]).read_to_end(&mut plain)?,
            PLAIN => (&data[..]).read_to_end(&mut plain)?,
            _ => return Err(broken("неизвестное сжатие")),
        };
        column_nbt::parse(&plain)
            .map(Some)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
    }

    /// Пишет корень NBT чанка сжатым zlib.
    pub fn write_tag(&mut self, x: i32, z: i32, tag: &Tag) -> io::Result<()> {
        let mut plain = Vec::new();
        column_nbt::write_named(tag, &mut plain);
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(&plain)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as u32);
        self.write(x, z, ZLIB, &zlib.finish()?, now)
    }

    fn write_at(&mut self, at: usize, data: &[u8]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(at as u64))?;
        self.file.write_all(data)
    }

    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_chunks_across_rewrites() {
        let dir = std::env::temp_dir().join(format!("column-region-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(RegionFile::open(&dir, 0, 0, false).unwrap().is_none());
        // Последний не влезает в 255 секторов и уходит в отдельный файл.
        let chunks: Vec<((i32, i32), Vec<u8>)> = vec![
            ((0, 0), vec![1; 100]),
            ((31, 31), vec![2; 9000]),
            ((1, 0), vec![3; 2_000_000]),
        ];
        {
            let mut region = RegionFile::open(&dir, 0, 0, true).unwrap().unwrap();
            for ((x, z), data) in &chunks {
                region.write(*x, *z, ZLIB, data, 7).unwrap();
            }
            // Выросший чанк переезжает, его место достается следующему.
            region.write(0, 0, ZLIB, &[4; 5000], 8).unwrap();
            region.write(2, 0, PLAIN, &[5; 10], 9).unwrap();
        }
        assert!(dir.join("c.1.0.mcc").is_file());
        let mut region = RegionFile::open(&dir, 0, 0, false).unwrap().unwrap();
        assert_eq!(region.read(0, 0).unwrap(), Some((ZLIB, vec![4; 5000])));
        assert_eq!(
            region.read(31, 31).unwrap(),
            Some((ZLIB, chunks[1].1.clone()))
        );
        assert_eq!(
            region.read(1, 0).unwrap(),
            Some((ZLIB, chunks[2].1.clone()))
        );
        assert_eq!(region.read(2, 0).unwrap(), Some((PLAIN, vec![5; 10])));
        assert_eq!(region.read(3, 0).unwrap(), None);
        assert_eq!(sectors(region.locations[entry(2, 0)]), 2..3);
        let len = std::fs::metadata(dir.join("r.0.0.mca")).unwrap().len();
        assert_eq!(len % SECTOR as u64, 0);
        region.write(1, 0, ZLIB, &[6; 3], 10).unwrap();
        assert!(!dir.join("c.1.0.mcc").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
