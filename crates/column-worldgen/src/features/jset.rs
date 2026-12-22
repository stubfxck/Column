//! Множество позиций с порядком обхода `java.util.HashSet<BlockPos>`.
//!
//! Порядок итерации ванильных `HashSet` влияет на результат: от него зависит, в какой
//! последовательности декораторы деревьев расходуют случайные числа, а обход слоев листвы
//! задает итоговые расстояния. Поэтому повторена вся раскладка: хеш `Vec3i.hashCode`,
//! спрединг `h ^ (h >>> 16)`, цепочки в корзинах, удвоение таблицы при заполнении 0,75 и
//! превращение длинной цепочки (девять и более позиций при таблице от 64) в красно-черное
//! дерево. В дереве обход идет по связному списку `next`: новый узел встает сразу за своим
//! родителем, а корень переносится в начало корзины. Равных спрединг-хешей у разных
//! позиций внутри одного дерева нет, поэтому недетерминированный разбор ничьих
//! (`identityHashCode`) не нужен.

pub type Pos = (i32, i32, i32);

const NIL: u32 = u32::MAX;
const TREEIFY_THRESHOLD: usize = 8;
const UNTREEIFY_THRESHOLD: usize = 6;
const MIN_TREEIFY_CAPACITY: usize = 64;

#[derive(Debug, Clone)]
pub struct PosSet {
    table: Vec<Bin>,
    size: usize,
}

#[derive(Debug, Clone)]
enum Bin {
    Empty,
    List(Vec<Pos>),
    Tree(Tree),
}

#[derive(Debug, Clone)]
struct Node {
    key: Pos,
    hash: i32,
    parent: u32,
    left: u32,
    right: u32,
    prev: u32,
    next: u32,
    red: bool,
}

/// Корзина-дерево: узлы лежат в арене, `first` указывает на голову списка `next` (запись таблицы).
#[derive(Debug, Clone)]
struct Tree {
    nodes: Vec<Node>,
    first: u32,
}

impl Default for PosSet {
    fn default() -> Self {
        Self::new()
    }
}

fn spread(p: Pos) -> i32 {
    let h =
        p.1.wrapping_add(p.2.wrapping_mul(31))
            .wrapping_mul(31)
            .wrapping_add(p.0) as u32;
    (h ^ (h >> 16)) as i32
}

fn slot(hash: i32, len: usize) -> usize {
    hash as u32 as usize & (len - 1)
}

impl Tree {
    /// Дерево из цепочки ключей (`treeifyBin`): порядок цепочки сохраняется.
    fn from_chain(keys: &[Pos]) -> Self {
        let mut nodes: Vec<Node> = keys
            .iter()
            .enumerate()
            .map(|(i, &key)| Node {
                key,
                hash: spread(key),
                parent: NIL,
                left: NIL,
                right: NIL,
                prev: if i == 0 { NIL } else { i as u32 - 1 },
                next: if i + 1 == keys.len() {
                    NIL
                } else {
                    i as u32 + 1
                },
                red: false,
            })
            .collect();
        for n in &mut nodes {
            n.left = NIL;
            n.right = NIL;
        }
        let mut t = Self { nodes, first: 0 };
        t.treeify();
        t
    }

    fn n(&self, i: u32) -> &Node {
        &self.nodes[i as usize]
    }

    fn m(&mut self, i: u32) -> &mut Node {
        &mut self.nodes[i as usize]
    }

    fn chain(&self) -> Vec<Pos> {
        let mut out = Vec::new();
        let mut e = self.first;
        while e != NIL {
            out.push(self.n(e).key);
            e = self.n(e).next;
        }
        out
    }

    fn root_of(&self, mut x: u32) -> u32 {
        while self.n(x).parent != NIL {
            x = self.n(x).parent;
        }
        x
    }

    /// `TreeNode.treeify`: вставляет узлы цепочки по порядку, затем корень идет в начало.
    fn treeify(&mut self) {
        let mut root = NIL;
        let mut x = self.first;
        while x != NIL {
            let next = self.n(x).next;
            self.m(x).left = NIL;
            self.m(x).right = NIL;
            if root == NIL {
                self.m(x).parent = NIL;
                self.m(x).red = false;
                root = x;
            } else {
                let h = self.n(x).hash;
                let mut p = root;
                loop {
                    let ph = self.n(p).hash;
                    let dir = if ph > h { -1 } else { 1 };
                    let xp = p;
                    p = if dir <= 0 {
                        self.n(p).left
                    } else {
                        self.n(p).right
                    };
                    if p == NIL {
                        self.m(x).parent = xp;
                        if dir <= 0 {
                            self.m(xp).left = x;
                        } else {
                            self.m(xp).right = x;
                        }
                        root = self.balance_insertion(root, x);
                        break;
                    }
                }
            }
            x = next;
        }
        self.move_root_to_front(root);
    }

    fn move_root_to_front(&mut self, root: u32) {
        if root == NIL || root == self.first {
            return;
        }
        let first = self.first;
        self.first = root;
        let rp = self.n(root).prev;
        let rn = self.n(root).next;
        if rn != NIL {
            self.m(rn).prev = rp;
        }
        if rp != NIL {
            self.m(rp).next = rn;
        }
        if first != NIL {
            self.m(first).prev = root;
        }
        self.m(root).next = first;
        self.m(root).prev = NIL;
    }

    fn rotate_left(&mut self, mut root: u32, p: u32) -> u32 {
        if p == NIL {
            return root;
        }
        let r = self.n(p).right;
        if r == NIL {
            return root;
        }
        let rl = self.n(r).left;
        self.m(p).right = rl;
        if rl != NIL {
            self.m(rl).parent = p;
        }
        let pp = self.n(p).parent;
        self.m(r).parent = pp;
        if pp == NIL {
            root = r;
            self.m(r).red = false;
        } else if self.n(pp).left == p {
            self.m(pp).left = r;
        } else {
            self.m(pp).right = r;
        }
        self.m(r).left = p;
        self.m(p).parent = r;
        root
    }

    fn rotate_right(&mut self, mut root: u32, p: u32) -> u32 {
        if p == NIL {
            return root;
        }
        let l = self.n(p).left;
        if l == NIL {
            return root;
        }
        let lr = self.n(l).right;
        self.m(p).left = lr;
        if lr != NIL {
            self.m(lr).parent = p;
        }
        let pp = self.n(p).parent;
        self.m(l).parent = pp;
        if pp == NIL {
            root = l;
            self.m(l).red = false;
        } else if self.n(pp).right == p {
            self.m(pp).right = l;
        } else {
            self.m(pp).left = l;
        }
        self.m(l).right = p;
        self.m(p).parent = l;
        root
    }

    fn red(&self, i: u32) -> bool {
        i != NIL && self.n(i).red
    }

    fn balance_insertion(&mut self, mut root: u32, mut x: u32) -> u32 {
        self.m(x).red = true;
        loop {
            let mut xp = self.n(x).parent;
            if xp == NIL {
                self.m(x).red = false;
                return x;
            }
            let mut xpp = self.n(xp).parent;
            if !self.n(xp).red || xpp == NIL {
                return root;
            }
            if xp == self.n(xpp).left {
                let xppr = self.n(xpp).right;
                if self.red(xppr) {
                    self.m(xppr).red = false;
                    self.m(xp).red = false;
                    self.m(xpp).red = true;
                    x = xpp;
                } else {
                    if x == self.n(xp).right {
                        x = xp;
                        root = self.rotate_left(root, x);
                        xp = self.n(x).parent;
                        xpp = if xp == NIL { NIL } else { self.n(xp).parent };
                    }
                    if xp != NIL {
                        self.m(xp).red = false;
                        if xpp != NIL {
                            self.m(xpp).red = true;
                            root = self.rotate_right(root, xpp);
                        }
                    }
                }
            } else {
                let xppl = self.n(xpp).left;
                if self.red(xppl) {
                    self.m(xppl).red = false;
                    self.m(xp).red = false;
                    self.m(xpp).red = true;
                    x = xpp;
                } else {
                    if x == self.n(xp).left {
                        x = xp;
                        root = self.rotate_right(root, x);
                        xp = self.n(x).parent;
                        xpp = if xp == NIL { NIL } else { self.n(xp).parent };
                    }
                    if xp != NIL {
                        self.m(xp).red = false;
                        if xpp != NIL {
                            self.m(xpp).red = true;
                            root = self.rotate_left(root, xpp);
                        }
                    }
                }
            }
        }
    }

    fn balance_deletion(&mut self, mut root: u32, mut x: u32) -> u32 {
        loop {
            if x == NIL || x == root {
                return root;
            }
            let mut xp = self.n(x).parent;
            if xp == NIL {
                self.m(x).red = false;
                return x;
            }
            if self.n(x).red {
                self.m(x).red = false;
                return root;
            }
            if self.n(xp).left == x {
                let mut xpr = self.n(xp).right;
                if self.red(xpr) {
                    self.m(xpr).red = false;
                    self.m(xp).red = true;
                    root = self.rotate_left(root, xp);
                    xp = self.n(x).parent;
                    xpr = if xp == NIL { NIL } else { self.n(xp).right };
                }
                if xpr == NIL {
                    x = xp;
                } else {
                    let sl = self.n(xpr).left;
                    let mut sr = self.n(xpr).right;
                    if !self.red(sr) && !self.red(sl) {
                        self.m(xpr).red = true;
                        x = xp;
                    } else {
                        if !self.red(sr) {
                            if sl != NIL {
                                self.m(sl).red = false;
                            }
                            self.m(xpr).red = true;
                            root = self.rotate_right(root, xpr);
                            xp = self.n(x).parent;
                            xpr = if xp == NIL { NIL } else { self.n(xp).right };
                        }
                        if xpr != NIL {
                            let c = xp != NIL && self.n(xp).red;
                            self.m(xpr).red = c;
                            sr = self.n(xpr).right;
                            if sr != NIL {
                                self.m(sr).red = false;
                            }
                        }
                        if xp != NIL {
                            self.m(xp).red = false;
                            root = self.rotate_left(root, xp);
                        }
                        x = root;
                    }
                }
            } else {
                let mut xpl = self.n(xp).left;
                if self.red(xpl) {
                    self.m(xpl).red = false;
                    self.m(xp).red = true;
                    root = self.rotate_right(root, xp);
                    xp = self.n(x).parent;
                    xpl = if xp == NIL { NIL } else { self.n(xp).left };
                }
                if xpl == NIL {
                    x = xp;
                } else {
                    let mut sl = self.n(xpl).left;
                    let sr = self.n(xpl).right;
                    if !self.red(sl) && !self.red(sr) {
                        self.m(xpl).red = true;
                        x = xp;
                    } else {
                        if !self.red(sl) {
                            if sr != NIL {
                                self.m(sr).red = false;
                            }
                            self.m(xpl).red = true;
                            root = self.rotate_left(root, xpl);
                            xp = self.n(x).parent;
                            xpl = if xp == NIL { NIL } else { self.n(xp).left };
                        }
                        if xpl != NIL {
                            let c = xp != NIL && self.n(xp).red;
                            self.m(xpl).red = c;
                            sl = self.n(xpl).left;
                            if sl != NIL {
                                self.m(sl).red = false;
                            }
                        }
                        if xp != NIL {
                            self.m(xp).red = false;
                            root = self.rotate_right(root, xp);
                        }
                        x = root;
                    }
                }
            }
        }
    }

    fn find(&self, p: Pos, hash: i32) -> u32 {
        let mut n = if self.first == NIL {
            NIL
        } else {
            self.root_of(self.first)
        };
        while n != NIL {
            let nh = self.n(n).hash;
            if nh == hash && self.n(n).key == p {
                return n;
            }
            n = if nh > hash {
                self.n(n).left
            } else {
                self.n(n).right
            };
        }
        NIL
    }

    /// `putTreeVal` для отсутствующего ключа: узел встает в список сразу за родителем.
    fn insert(&mut self, p: Pos, hash: i32) {
        let mut cur = self.root_of(self.first);
        let root = cur;
        loop {
            let dir = if self.n(cur).hash > hash { -1 } else { 1 };
            let xp = cur;
            cur = if dir <= 0 {
                self.n(cur).left
            } else {
                self.n(cur).right
            };
            if cur == NIL {
                let xpn = self.n(xp).next;
                let x = self.nodes.len() as u32;
                self.nodes.push(Node {
                    key: p,
                    hash,
                    parent: xp,
                    left: NIL,
                    right: NIL,
                    prev: xp,
                    next: xpn,
                    red: false,
                });
                if dir <= 0 {
                    self.m(xp).left = x;
                } else {
                    self.m(xp).right = x;
                }
                self.m(xp).next = x;
                if xpn != NIL {
                    self.m(xpn).prev = x;
                }
                let new_root = self.balance_insertion(root, x);
                self.move_root_to_front(new_root);
                return;
            }
        }
    }

    /// `removeTreeNode`: `movable = true` у `HashSet.remove` (корень идет в начало, мелкое
    /// дерево становится цепочкой), `false` у `Iterator.remove`.
    fn remove(&mut self, target: u32, movable: bool) -> RemoveResult {
        let succ = self.n(target).next;
        let pred = self.n(target).prev;
        let mut first = self.first;
        let old_first = first;
        if pred == NIL {
            self.first = succ;
            first = succ;
        } else {
            self.m(pred).next = succ;
        }
        if succ != NIL {
            self.m(succ).prev = pred;
        }
        if first == NIL {
            return RemoveResult::Empty;
        }
        // `root = first` берется до того, как голова списка сдвинулась.
        let mut root = old_first;
        if self.n(root).parent != NIL {
            root = self.root_of(root);
        }
        let rl = if root == NIL { NIL } else { self.n(root).left };
        if root == NIL
            || (movable && (self.n(root).right == NIL || rl == NIL || self.n(rl).left == NIL))
        {
            return RemoveResult::Untreeified(self.chain());
        }
        let p = target;
        let pl = self.n(p).left;
        let pr = self.n(p).right;
        let replacement = if pl != NIL && pr != NIL {
            let mut s = pr;
            while self.n(s).left != NIL {
                s = self.n(s).left;
            }
            let c = self.n(s).red;
            self.m(s).red = self.n(p).red;
            self.m(p).red = c;
            let sr = self.n(s).right;
            let pp = self.n(p).parent;
            if s == pr {
                self.m(p).parent = s;
                self.m(s).right = p;
            } else {
                let sp = self.n(s).parent;
                self.m(p).parent = sp;
                if sp != NIL {
                    if s == self.n(sp).left {
                        self.m(sp).left = p;
                    } else {
                        self.m(sp).right = p;
                    }
                }
                self.m(s).right = pr;
                if pr != NIL {
                    self.m(pr).parent = s;
                }
            }
            self.m(p).left = NIL;
            self.m(p).right = sr;
            if sr != NIL {
                self.m(sr).parent = p;
            }
            self.m(s).left = pl;
            if pl != NIL {
                self.m(pl).parent = s;
            }
            self.m(s).parent = pp;
            if pp == NIL {
                root = s;
            } else if p == self.n(pp).left {
                self.m(pp).left = s;
            } else {
                self.m(pp).right = s;
            }
            if sr != NIL { sr } else { p }
        } else if pl != NIL {
            pl
        } else if pr != NIL {
            pr
        } else {
            p
        };
        if replacement != p {
            let pp = self.n(p).parent;
            self.m(replacement).parent = pp;
            if pp == NIL {
                root = replacement;
                self.m(replacement).red = false;
            } else if p == self.n(pp).left {
                self.m(pp).left = replacement;
            } else {
                self.m(pp).right = replacement;
            }
            let n = self.m(p);
            n.left = NIL;
            n.right = NIL;
            n.parent = NIL;
        }
        let r = if self.n(p).red {
            root
        } else {
            self.balance_deletion(root, replacement)
        };
        if replacement == p {
            let pp = self.n(p).parent;
            self.m(p).parent = NIL;
            if pp != NIL {
                if p == self.n(pp).left {
                    self.m(pp).left = NIL;
                } else if p == self.n(pp).right {
                    self.m(pp).right = NIL;
                }
            }
        }
        if movable {
            self.move_root_to_front(r);
        }
        RemoveResult::Kept
    }
}

enum RemoveResult {
    Empty,
    Untreeified(Vec<Pos>),
    Kept,
}

impl Bin {
    fn push_order(&self, out: &mut Vec<Pos>) {
        match self {
            Bin::Empty => {}
            Bin::List(v) => out.extend_from_slice(v),
            Bin::Tree(t) => out.extend(t.chain()),
        }
    }
}

impl PosSet {
    pub fn new() -> Self {
        Self {
            table: vec![Bin::Empty; 16],
            size: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    pub fn contains(&self, p: Pos) -> bool {
        let h = spread(p);
        match &self.table[slot(h, self.table.len())] {
            Bin::Empty => false,
            Bin::List(v) => v.contains(&p),
            Bin::Tree(t) => t.find(p, h) != NIL,
        }
    }

    /// Возвращает `true`, если позиции еще не было.
    pub fn insert(&mut self, p: Pos) -> bool {
        let h = spread(p);
        let i = slot(h, self.table.len());
        match &mut self.table[i] {
            bin @ Bin::Empty => *bin = Bin::List(vec![p]),
            Bin::List(v) => {
                if v.contains(&p) {
                    return false;
                }
                v.push(p);
                // Новый узел девятый или дальше: `treeifyBin`.
                if v.len() > TREEIFY_THRESHOLD {
                    if self.table.len() < MIN_TREEIFY_CAPACITY {
                        self.resize();
                    } else if let Bin::List(v) = &self.table[i] {
                        let tree = Tree::from_chain(v);
                        self.table[i] = Bin::Tree(tree);
                    }
                }
            }
            Bin::Tree(t) => {
                if t.find(p, h) != NIL {
                    return false;
                }
                t.insert(p, h);
            }
        }
        self.size += 1;
        if self.size > self.table.len() * 3 / 4 {
            self.resize();
        }
        true
    }

    fn resize(&mut self) {
        let old_len = self.table.len();
        let mut table = vec![Bin::Empty; old_len * 2];
        for (i, bin) in std::mem::take(&mut self.table).into_iter().enumerate() {
            match bin {
                Bin::Empty => {}
                Bin::List(v) => {
                    let (mut lo, mut hi) = (Vec::new(), Vec::new());
                    for p in v {
                        if spread(p) as u32 as usize & old_len == 0 {
                            lo.push(p);
                        } else {
                            hi.push(p);
                        }
                    }
                    if !lo.is_empty() {
                        table[i] = Bin::List(lo);
                    }
                    if !hi.is_empty() {
                        table[i + old_len] = Bin::List(hi);
                    }
                }
                Bin::Tree(t) => Self::split_tree(t, &mut table, i, old_len),
            }
        }
        self.table = table;
    }

    /// `TreeNode.split`: делит дерево на две корзины, мелкие превращает в цепочки.
    fn split_tree(t: Tree, table: &mut [Bin], index: usize, bit: usize) {
        let (mut lo, mut hi) = (Vec::new(), Vec::new());
        for p in t.chain() {
            if spread(p) as u32 as usize & bit == 0 {
                lo.push(p);
            } else {
                hi.push(p);
            }
        }
        let (lc, hc) = (lo.len(), hi.len());
        let mut keep = Some(t);
        let mut put = |keys: Vec<Pos>, at: usize, other: bool, keep: &mut Option<Tree>| {
            if keys.is_empty() {
                return;
            }
            table[at] = if keys.len() <= UNTREEIFY_THRESHOLD {
                Bin::List(keys)
            } else if !other {
                // Все узлы остались в одной корзине: дерево переносится как есть.
                Bin::Tree(keep.take().unwrap())
            } else {
                Bin::Tree(Tree::from_chain(&keys))
            };
        };
        put(lo, index, hc > 0, &mut keep);
        put(hi, index + bit, lc > 0, &mut keep);
    }

    /// Первая позиция в порядке обхода (`iterator().next()`).
    pub fn first(&self) -> Option<Pos> {
        self.table.iter().find_map(|b| match b {
            Bin::Empty => None,
            Bin::List(v) => v.first().copied(),
            Bin::Tree(t) => Some(t.n(t.first).key),
        })
    }

    /// `HashSet.remove`: таблица не уменьшается.
    pub fn remove(&mut self, p: Pos) -> bool {
        self.remove_with(p, true)
    }

    /// `iterator.next()` и `iterator.remove()`: достает первую позицию обхода.
    pub fn pop_first(&mut self) -> Option<Pos> {
        let p = self.first()?;
        self.remove_with(p, false);
        Some(p)
    }

    fn remove_with(&mut self, p: Pos, movable: bool) -> bool {
        let h = spread(p);
        let i = slot(h, self.table.len());
        match &mut self.table[i] {
            Bin::Empty => return false,
            Bin::List(v) => match v.iter().position(|q| *q == p) {
                Some(k) => {
                    v.remove(k);
                    if v.is_empty() {
                        self.table[i] = Bin::Empty;
                    }
                }
                None => return false,
            },
            Bin::Tree(t) => {
                let node = t.find(p, h);
                if node == NIL {
                    return false;
                }
                match t.remove(node, movable) {
                    RemoveResult::Empty => self.table[i] = Bin::Empty,
                    RemoveResult::Untreeified(keys) => {
                        let keys: Vec<Pos> = keys.into_iter().filter(|q| *q != p).collect();
                        self.table[i] = if keys.is_empty() {
                            Bin::Empty
                        } else {
                            Bin::List(keys)
                        };
                    }
                    RemoveResult::Kept => {}
                }
            }
        }
        self.size -= 1;
        true
    }

    /// Обход в порядке `HashSet.iterator()`.
    pub fn iter(&self) -> impl Iterator<Item = Pos> + '_ {
        let mut out = Vec::with_capacity(self.size);
        for b in &self.table {
            b.push_order(&mut out);
        }
        out.into_iter()
    }

    pub fn to_vec(&self) -> Vec<Pos> {
        self.iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_remove_keeps_membership() {
        let mut set = PosSet::new();
        let mut keys = Vec::new();
        for x in 0..14 {
            for y in 0..9 {
                for z in 0..14 {
                    keys.push((x * 3 - 5, y + 60, z * 2 - 9));
                }
            }
        }
        for k in &keys {
            assert!(set.insert(*k));
        }
        assert!(!set.insert(keys[7]));
        assert_eq!(set.len(), keys.len());
        for k in &keys {
            assert!(set.contains(*k));
        }
        assert_eq!(set.iter().count(), keys.len());
        for (i, k) in keys.iter().enumerate() {
            if i % 3 != 0 {
                assert!(set.remove(*k));
            }
        }
        for (i, k) in keys.iter().enumerate() {
            assert_eq!(set.contains(*k), i % 3 == 0);
        }
        assert_eq!(set.iter().count(), set.len());
        while set.pop_first().is_some() {}
        assert!(set.is_empty());
    }

    /// (зерно, размер, свертка порядка обхода) от `java.util.HashSet`.
    const EXPECTED: &[(i32, usize, i64)] = &[
        (1, 166, 5346956756983439507),
        (2, 168, 6987956380529857566),
        (3, 131, -5080015489403570869),
        (4, 157, -7151980877969948042),
        (5, 191, -727668434473711207),
        (6, 182, -1193771285014404226),
        (7, 160, 7009259886644901520),
        (8, 155, 6269029802717402349),
        (9, 129, 6601123779271779465),
        (10, 177, 5261300585051375613),
        (11, 124, -2992162130380197843),
        (12, 169, 552595450788046152),
        (13, 188, 7839542363140940788),
        (14, 180, 4779193163591778682),
        (15, 105, -1507458084386665327),
        (16, 123, 4217580862644295783),
        (17, 157, -2304410414404161398),
        (18, 187, -9164072325937889572),
        (19, 192, -6852686253116739578),
        (20, 206, -5052815029073068100),
        (21, 197, 5159965112879000017),
        (22, 145, -2561221225748304034),
        (23, 195, -7026084398342007210),
        (24, 171, 9137521638822179511),
        (25, 204, -759497306750851121),
        (26, 130, 5517597528687893631),
        (27, 181, 1011954869512288633),
        (28, 195, -4457503429889851353),
        (29, 182, 7846385164222259787),
        (30, 157, 3851026481483503368),
        (31, 154, 8691758004119184895),
        (32, 175, -7106361197573380822),
        (33, 120, 7678065693873616155),
        (34, 159, 5769287402116278690),
        (35, 169, 3305692939384561057),
        (36, 187, 5993943863215332276),
        (37, 138, 2347326611372597020),
        (38, 129, 1826870413649171545),
        (39, 141, 7156033684873334520),
        (40, 174, 3713946772300973910),
        (41, 138, -7489504295124238297),
        (42, 156, 1092054868514063854),
        (43, 123, 7903311389104386235),
        (44, 156, -2900341446784488974),
        (45, 154, -4825313864833456171),
        (46, 167, -8777219330302827673),
        (47, 138, 3738698103711462898),
        (48, 158, -8053614936533144575),
        (49, 125, 396177059675638561),
        (50, 196, -4290015446632990733),
        (51, 198, 2397287371967289491),
        (52, 154, 3702636915468035653),
        (53, 128, 7668793476660391013),
        (54, 135, 8237818585650366357),
        (55, 182, -3549150641830424317),
        (56, 154, -4516721077984306222),
        (57, 135, 3868771675614142210),
        (58, 130, -231084319828324504),
        (59, 168, -1500047973529413858),
        (60, 173, 5021454868694300053),
    ];

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
    }

    fn fold(acc: i64, p: Pos) -> i64 {
        acc.wrapping_mul(1000003) ^ (p.0 as i64 * 961 + p.1 as i64 * 31 + p.2 as i64 + 7)
    }

    /// Сверка с настоящим `HashSet<BlockPos>` из JDK: те же вставки, удаления первого
    /// элемента и обход (в том числе при превращении корзин в деревья).
    #[test]
    fn matches_java_hash_set() {
        let mut all = Vec::new();
        for x in 0..31 {
            for y in 0..31 {
                for z in 0..31 {
                    all.push((x, y, z));
                }
            }
        }
        for (seed, want_len, want) in EXPECTED {
            let mut rng = Lcg((*seed as u64).wrapping_mul(0x9E3779B97F4A7C15));
            let mut set = PosSet::new();
            let mut acc = 1i64;
            for _ in 0..6 {
                let r = (rng.next() % 256) as u32;
                let class: Vec<Pos> = all
                    .iter()
                    .copied()
                    .filter(|p| spread(*p) as u32 & 255 == r)
                    .collect();
                let take = 10 + rng.next() % 25;
                for _ in 0..take {
                    set.insert(class[(rng.next() % class.len() as u64) as usize]);
                }
                for _ in 0..20 {
                    set.insert(all[(rng.next() % all.len() as u64) as usize]);
                }
                let removes = rng.next() % 40;
                for _ in 0..removes {
                    if set.is_empty() {
                        break;
                    }
                    if rng.next() % 3 == 0 {
                        set.remove(all[(rng.next() % all.len() as u64) as usize]);
                    } else {
                        let p = set.pop_first().unwrap();
                        acc = fold(acc, p);
                    }
                }
            }
            for p in set.iter() {
                acc = fold(acc, p);
            }
            assert_eq!((set.len(), acc), (*want_len, *want), "seed {seed}");
        }
    }
}
