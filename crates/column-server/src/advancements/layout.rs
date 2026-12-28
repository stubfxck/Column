//! Расстановка значков: дерево слева направо, глубина идет по `x`, а по `y` поддеревья не
//! налезают друг на друга и родитель стоит посередине детей. Алгоритм Бухгейма, Юнгера и
//! Лайперта, что и в `TreeNodePosition`; достижения без значка из дерева выпадают, их дети
//! поднимаются на их место.

use super::Advancement;

struct Node {
    /// Номер достижения.
    advancement: usize,
    parent: Option<usize>,
    children: Vec<usize>,
    /// Который по счету у родителя, с единицы.
    number: usize,
    depth: usize,
    y: f32,
    modifier: f32,
    change: f32,
    shift: f32,
    thread: Option<usize>,
    ancestor: usize,
}

struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    fn add(&mut self, advancement: usize, parent: Option<usize>, list: &[Advancement]) {
        let at = self.nodes.len();
        let (number, depth) = match parent {
            Some(parent) => {
                self.nodes[parent].children.push(at);
                let above = &self.nodes[parent];
                (above.children.len(), above.depth + 1)
            }
            None => (1, 0),
        };
        self.nodes.push(Node {
            advancement,
            parent,
            children: Vec::new(),
            number,
            depth,
            y: -1.0,
            modifier: 0.0,
            change: 0.0,
            shift: 0.0,
            thread: None,
            ancestor: at,
        });
        self.adopt(advancement, at, list);
    }

    /// Дети достижения становятся детьми узла; невидимые отдают ему своих.
    fn adopt(&mut self, advancement: usize, node: usize, list: &[Advancement]) {
        for &child in &list[advancement].children {
            if list[child].display.is_some() {
                self.add(child, Some(node), list);
            } else {
                self.adopt(child, node, list);
            }
        }
    }

    fn left_sibling(&self, v: usize) -> Option<usize> {
        let node = &self.nodes[v];
        let parent = node.parent?;
        let at = node.number.checked_sub(2)?;
        Some(self.nodes[parent].children[at])
    }

    fn first_walk(&mut self, v: usize) {
        let children = self.nodes[v].children.clone();
        let Some((&first, &last)) = children.first().zip(children.last()) else {
            self.nodes[v].y = match self.left_sibling(v) {
                Some(left) => self.nodes[left].y + 1.0,
                None => 0.0,
            };
            return;
        };
        let mut ancestor = first;
        for &child in &children {
            self.first_walk(child);
            ancestor = self.apportion(child, ancestor);
        }
        self.execute_shifts(v);
        let middle = (self.nodes[first].y + self.nodes[last].y) / 2.0;
        match self.left_sibling(v) {
            Some(left) => {
                let y = self.nodes[left].y + 1.0;
                self.nodes[v].y = y;
                self.nodes[v].modifier = y - middle;
            }
            None => self.nodes[v].y = middle,
        }
    }

    /// Следующий узел по левому краю поддерева.
    fn next_left(&self, v: usize) -> Option<usize> {
        let node = &self.nodes[v];
        node.thread.or_else(|| node.children.first().copied())
    }

    fn next_right(&self, v: usize) -> Option<usize> {
        let node = &self.nodes[v];
        node.thread.or_else(|| node.children.last().copied())
    }

    /// Раздвигает поддерево узла и все поддеревья левее него, пока их края не разойдутся.
    fn apportion(&mut self, v: usize, mut default_ancestor: usize) -> usize {
        let (Some(left), Some(parent)) = (self.left_sibling(v), self.nodes[v].parent) else {
            return default_ancestor;
        };
        // внутренние и внешние края правого и левого леса
        let (mut inner_right, mut outer_right) = (v, v);
        let mut inner_left = left;
        let mut outer_left = self.nodes[parent].children[0];
        let mut sum_inner_right = self.nodes[v].modifier;
        let mut sum_outer_right = sum_inner_right;
        let mut sum_inner_left = self.nodes[inner_left].modifier;
        let mut sum_outer_left = self.nodes[outer_left].modifier;
        while let Some((il, ir)) = self.next_right(inner_left).zip(self.next_left(inner_right)) {
            (inner_left, inner_right) = (il, ir);
            // внешние края не короче внутренних
            outer_left = self.next_left(outer_left).unwrap_or(outer_left);
            outer_right = self.next_right(outer_right).unwrap_or(outer_right);
            self.nodes[outer_right].ancestor = v;
            let shift =
                self.nodes[il].y + sum_inner_left - (self.nodes[ir].y + sum_inner_right) + 1.0;
            if shift > 0.0 {
                let from = self.nodes[il].ancestor;
                let from = if self.nodes[parent].children.contains(&from) {
                    from
                } else {
                    default_ancestor
                };
                self.move_subtree(from, v, shift);
                sum_inner_right += shift;
                sum_outer_right += shift;
            }
            sum_inner_left += self.nodes[il].modifier;
            sum_inner_right += self.nodes[ir].modifier;
            sum_outer_left += self.nodes[outer_left].modifier;
            sum_outer_right += self.nodes[outer_right].modifier;
        }
        match self.next_right(inner_left) {
            Some(next) if self.next_right(outer_right).is_none() => {
                self.nodes[outer_right].thread = Some(next);
                self.nodes[outer_right].modifier += sum_inner_left - sum_outer_right;
            }
            _ => {
                if let Some(next) = self.next_left(inner_right)
                    && self.next_left(outer_left).is_none()
                {
                    self.nodes[outer_left].thread = Some(next);
                    self.nodes[outer_left].modifier += sum_inner_right - sum_outer_left;
                }
                default_ancestor = v;
            }
        }
        default_ancestor
    }

    fn move_subtree(&mut self, left: usize, right: usize, shift: f32) {
        let between = self.nodes[right].number as f32 - self.nodes[left].number as f32;
        if between != 0.0 {
            self.nodes[right].change -= shift / between;
            self.nodes[left].change += shift / between;
        }
        let node = &mut self.nodes[right];
        node.shift += shift;
        node.y += shift;
        node.modifier += shift;
    }

    fn execute_shifts(&mut self, v: usize) {
        let (mut shift, mut change) = (0.0, 0.0);
        for i in (0..self.nodes[v].children.len()).rev() {
            let child = self.nodes[v].children[i];
            let node = &mut self.nodes[child];
            node.y += shift;
            node.modifier += shift;
            change += node.change;
            shift += node.shift + change;
        }
    }

    /// Накопленные сдвиги предков; возвращает самый верхний `y`.
    fn second_walk(&mut self, v: usize, sum: f32) -> f32 {
        self.nodes[v].y += sum;
        let mut top = self.nodes[v].y;
        let below = sum + self.nodes[v].modifier;
        for child in self.nodes[v].children.clone() {
            top = top.min(self.second_walk(child, below));
        }
        top
    }
}

/// Расставляет значки всех деревьев, у корня которых он есть.
pub(super) fn run(list: &mut [Advancement]) {
    for root in 0..list.len() {
        if list[root].parent.is_some() || list[root].display.is_none() {
            continue;
        }
        let mut tree = Tree { nodes: Vec::new() };
        tree.add(root, None, list);
        tree.first_walk(0);
        let top = tree.second_walk(0, 0.0);
        let lift = if top < 0.0 { -top } else { 0.0 };
        for node in &tree.nodes {
            if let Some(display) = &mut list[node.advancement].display {
                display.x = node.depth as f32;
                display.y = node.y + lift;
            }
        }
    }
}
