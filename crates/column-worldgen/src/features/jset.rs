//! Множество позиций с порядком обхода `java.util.HashSet<BlockPos>`.
//!
//! Порядок итерации ванильных `HashSet` влияет на результат: от него зависит, в какой
//! последовательности декораторы деревьев расходуют случайные числа. Здесь повторена
//! раскладка по корзинам: хеш `Vec3i.hashCode`, спрединг `h ^ (h >>> 16)`, добавление в конец
//! цепочки, удвоение таблицы при превышении 0,75 заполнения. Превращение длинных цепочек в
//! деревья (девять и более позиций в одной корзине при таблице от 64) не воспроизводится:
//! для позиций дерева это практически недостижимо.

pub type Pos = (i32, i32, i32);

#[derive(Debug, Clone)]
pub struct PosSet {
    table: Vec<Vec<Pos>>,
    size: usize,
}

impl Default for PosSet {
    fn default() -> Self {
        Self::new()
    }
}

fn spread(p: Pos) -> u32 {
    let h =
        p.1.wrapping_add(p.2.wrapping_mul(31))
            .wrapping_mul(31)
            .wrapping_add(p.0) as u32;
    h ^ (h >> 16)
}

impl PosSet {
    pub fn new() -> Self {
        Self {
            table: vec![Vec::new(); 16],
            size: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    fn index(&self, p: Pos) -> usize {
        spread(p) as usize & (self.table.len() - 1)
    }

    pub fn contains(&self, p: Pos) -> bool {
        self.table[self.index(p)].contains(&p)
    }

    /// Возвращает `true`, если позиции ещё не было.
    pub fn insert(&mut self, p: Pos) -> bool {
        let i = self.index(p);
        let bin = &mut self.table[i];
        if bin.contains(&p) {
            return false;
        }
        bin.push(p);
        // `treeifyBin` при таблице меньше 64 вместо дерева удваивает таблицу.
        if bin.len() > 8 && self.table.len() < 64 {
            self.resize();
        }
        self.size += 1;
        if self.size > self.table.len() * 3 / 4 {
            self.resize();
        }
        true
    }

    fn resize(&mut self) {
        let mut table = vec![Vec::new(); self.table.len() * 2];
        let mask = table.len() - 1;
        for p in self.table.iter().flatten() {
            table[spread(*p) as usize & mask].push(*p);
        }
        self.table = table;
    }

    /// Первая позиция в порядке обхода (`iterator().next()`).
    pub fn first(&self) -> Option<Pos> {
        self.table.iter().find_map(|b| b.first().copied())
    }

    /// `HashSet.remove`: таблица не уменьшается.
    pub fn remove(&mut self, p: Pos) -> bool {
        let i = self.index(p);
        let bin = &mut self.table[i];
        match bin.iter().position(|q| *q == p) {
            Some(k) => {
                bin.remove(k);
                self.size -= 1;
                true
            }
            None => false,
        }
    }

    /// Обход в порядке `HashSet.iterator()`.
    pub fn iter(&self) -> impl Iterator<Item = Pos> + '_ {
        self.table.iter().flatten().copied()
    }

    pub fn to_vec(&self) -> Vec<Pos> {
        self.iter().collect()
    }
}
