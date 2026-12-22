//! Чанки мира для службы генерации: читаются из region-файлов, выгруженные пишет фоновый поток.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use column_worldgen::service::{ChunkPos, ChunkStore, StoredChunk};
use flate2::Compression;
use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::ZlibEncoder;

use crate::Result;
use crate::chunk::ChunkFormat;
use crate::region::{self, RegionFile};

/// Сколько region-файлов держать открытыми.
const OPEN_REGIONS: usize = 256;

type Regions = HashMap<(i32, i32), Arc<Mutex<RegionFile>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Queue {
    /// Чанки, еще не записанные на диск: чтение берет их отсюда.
    chunks: HashMap<ChunkPos, Arc<StoredChunk>>,
    order: VecDeque<ChunkPos>,
    closed: bool,
}

struct Inner {
    dir: PathBuf,
    format: ChunkFormat,
    queue: Mutex<Queue>,
    wake: Condvar,
    regions: Mutex<Regions>,
    /// Чанки, которые не удалось прочитать: их не перезаписываем.
    broken: Mutex<HashSet<ChunkPos>>,
    time: AtomicI64,
}

pub struct WorldStore {
    inner: Arc<Inner>,
    writer: Mutex<Option<JoinHandle<()>>>,
}

impl WorldStore {
    /// `dir` это каталог region-файлов (см. [`crate::WorldDir::region_dir`]).
    pub fn new(dir: PathBuf, format: ChunkFormat) -> Result<Self> {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let inner = Arc::new(Inner {
            dir,
            format,
            queue: Mutex::default(),
            wake: Condvar::new(),
            regions: Mutex::default(),
            broken: Mutex::default(),
            time: AtomicI64::new(0),
        });
        let worker = inner.clone();
        let writer = std::thread::Builder::new()
            .name("world-writer".into())
            .spawn(move || worker.write_loop())
            .map_err(|e| format!("поток записи мира: {e}"))?;
        Ok(Self {
            inner,
            writer: Mutex::new(Some(writer)),
        })
    }

    /// Игровое время, которое получают чанки при записи (`LastUpdate`).
    pub fn set_time(&self, time: i64) {
        self.inner.time.store(time, Ordering::Relaxed);
    }

    /// Сколько чанков ждут записи.
    pub fn pending(&self) -> usize {
        lock(&self.inner.queue).chunks.len()
    }

    /// Дожидается записи всего, что стоит в очереди, и сбрасывает файлы на диск. Возвращает,
    /// сколько чанков записать не удалось. После этого сохранять нельзя.
    pub fn close(&self) -> usize {
        lock(&self.inner.queue).closed = true;
        self.inner.wake.notify_all();
        if let Some(writer) = lock(&self.writer).take() {
            let _ = writer.join();
            for region in lock(&self.inner.regions).values() {
                if let Err(e) = lock(region).sync() {
                    eprintln!("region-файл не сброшен на диск: {e}");
                }
            }
        }
        self.pending()
    }
}

impl Drop for WorldStore {
    fn drop(&mut self) {
        self.close();
    }
}

impl ChunkStore for WorldStore {
    fn load(&self, pos: ChunkPos) -> Option<StoredChunk> {
        if let Some(waiting) = lock(&self.inner.queue).chunks.get(&pos) {
            return Some(StoredChunk::clone(waiting));
        }
        self.inner.read(pos).unwrap_or_else(|e| {
            eprintln!("чанк {pos:?} не прочитан, он построен заново и не будет сохранен: {e}");
            lock(&self.inner.broken).insert(pos);
            None
        })
    }

    fn save(&self, chunk: StoredChunk) {
        let pos = (chunk.chunk.x, chunk.chunk.z);
        if lock(&self.inner.broken).contains(&pos) {
            return;
        }
        let mut queue = lock(&self.inner.queue);
        if queue.chunks.insert(pos, Arc::new(chunk)).is_none() {
            queue.order.push_back(pos);
        }
        drop(queue);
        self.inner.wake.notify_one();
    }
}

impl Inner {
    fn write_loop(&self) {
        let mut failures = 0;
        let mut queue = lock(&self.queue);
        loop {
            let Some(pos) = queue.order.pop_front() else {
                if queue.closed {
                    return;
                }
                queue = self
                    .wake
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let chunk = queue.chunks[&pos].clone();
            drop(queue);
            let written = self.write(pos, &chunk);
            if let Err(e) = &written {
                eprintln!("чанк {pos:?} не записан: {e}");
                std::thread::sleep(Duration::from_secs(1));
            }
            queue = lock(&self.queue);
            failures = if written.is_ok() { 0 } else { failures + 1 };
            // Пока шла запись, мог прийти более новый вариант: он пишется следующим заходом.
            if written.is_ok() && Arc::ptr_eq(&queue.chunks[&pos], &chunk) {
                queue.chunks.remove(&pos);
            } else {
                queue.order.push_back(pos);
            }
            // При выключении не крутиться вечно, если диск не пишет.
            if queue.closed && failures > 10 {
                return;
            }
        }
    }

    /// Открытый region-файл чанка; `None`, если файла нет и `create` не задан.
    fn region(&self, (x, z): ChunkPos, create: bool) -> Result<Option<Arc<Mutex<RegionFile>>>> {
        let key = (x >> 5, z >> 5);
        let mut regions = lock(&self.regions);
        if let Some(region) = regions.get(&key) {
            return Ok(Some(region.clone()));
        }
        let opened = RegionFile::open(&self.dir, key.0, key.1, create)
            .map_err(|e| format!("region {key:?}: {e}"))?;
        let Some(file) = opened else {
            return Ok(None);
        };
        if regions.len() >= OPEN_REGIONS {
            regions.retain(|_, r| Arc::strong_count(r) > 1);
        }
        let region = Arc::new(Mutex::new(file));
        regions.insert(key, region.clone());
        Ok(Some(region))
    }

    fn read(&self, pos: ChunkPos) -> Result<Option<StoredChunk>> {
        let Some(region) = self.region(pos, false)? else {
            return Ok(None);
        };
        let found = lock(&region)
            .read(pos.0, pos.1)
            .map_err(|e| e.to_string())?;
        let Some((compression, data)) = found else {
            return Ok(None);
        };
        let mut plain = Vec::new();
        match compression {
            region::GZIP => GzDecoder::new(&data[..]).read_to_end(&mut plain),
            region::ZLIB => ZlibDecoder::new(&data[..]).read_to_end(&mut plain),
            region::PLAIN => (&data[..]).read_to_end(&mut plain),
            other => return Err(format!("сжатие {other} не поддерживается")),
        }
        .map_err(|e| format!("распаковка: {e}"))?;
        let stored = self.format.decode(&column_nbt::parse(&plain)?)?;
        if let Some(s) = &stored
            && (s.chunk.x, s.chunk.z) != pos
        {
            return Err(format!("записан чанк ({}, {})", s.chunk.x, s.chunk.z));
        }
        Ok(stored)
    }

    fn write(&self, pos: ChunkPos, chunk: &StoredChunk) -> Result<()> {
        let mut plain = Vec::new();
        let tag = self.format.encode(chunk, self.time.load(Ordering::Relaxed));
        column_nbt::write_named(&tag, &mut plain);
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        let data = zlib
            .write_all(&plain)
            .and_then(|()| zlib.finish())
            .map_err(|e| format!("сжатие: {e}"))?;
        let region = self.region(pos, true)?.ok_or("region-файл не создан")?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as u32);
        lock(&region)
            .write(pos.0, pos.1, region::ZLIB, &data, now)
            .map_err(|e| e.to_string())
    }
}
