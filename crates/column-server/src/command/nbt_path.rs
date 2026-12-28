//! Путь по NBT (`NbtPathArgument`): разбор и действия над найденными узлами.

use column_worldgen::nbt::Tag;

use super::ParseError;
use super::reader::Reader;

/// Звено пути.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// Поле `name`.
    Child(String),
    /// Поле `name`, только если оно подходит под образец.
    Matched(String, Tag),
    /// Сам корень, если он подходит под образец.
    Root(Tag),
    /// `[]`: все элементы списка.
    All,
    /// `[номер]`, отрицательный считается с конца.
    Index(i32),
    /// `[{образец}]`: подходящие элементы списка.
    Matching(Tag),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    /// Как набран.
    pub text: String,
    nodes: Vec<Node>,
    /// Сколько знаков набранного занимают первые звенья: для сообщения о ненайденном.
    ends: Vec<usize>,
}

/// Часть пути, на которой ничего не нашлось.
pub type Missing = String;

fn invalid(r: &Reader) -> ParseError {
    r.error("arguments.nbtpath.node.invalid")
}

fn plain(c: char) -> bool {
    !matches!(c, ' ' | '"' | '\'' | '[' | ']' | '.' | '{' | '}')
}

fn overrun(r: &Reader) -> ParseError {
    let end = r.cursor();
    let text = format!("Index {end} out of bounds for length {end}");
    ParseError::with("command.exception", vec![text.into()], end)
}

fn expect(r: &mut Reader, symbol: char) -> Result<(), ParseError> {
    if r.peek() != Some(symbol) {
        let args = vec![symbol.to_string().into()];
        return Err(ParseError::with("parsing.expected", args, r.cursor()));
    }
    r.skip();
    Ok(())
}

fn object(r: &mut Reader, name: String) -> Result<Node, ParseError> {
    if name.is_empty() {
        return Err(invalid(r));
    }
    if r.peek() == Some('{') {
        return Ok(Node::Matched(name, super::snbt::compound(r)?));
    }
    Ok(Node::Child(name))
}

fn node(r: &mut Reader, first: bool) -> Result<Node, ParseError> {
    match r.peek() {
        Some('"' | '\'') => {
            let name = r.string()?;
            object(r, name)
        }
        Some('[') => {
            r.skip();
            match r.peek() {
                Some('{') => {
                    let pattern = super::snbt::compound(r)?;
                    expect(r, ']')?;
                    Ok(Node::Matching(pattern))
                }
                Some(']') => {
                    r.skip();
                    Ok(Node::All)
                }
                // ваниль читает здесь за концом строки и падает с исключением Java
                None => Err(overrun(r)),
                _ => {
                    let index = r.int()?;
                    expect(r, ']')?;
                    Ok(Node::Index(index))
                }
            }
        }
        Some('{') => {
            if !first {
                return Err(invalid(r));
            }
            Ok(Node::Root(super::snbt::compound(r)?))
        }
        _ => {
            let start = r.cursor();
            while r.peek().is_some_and(plain) {
                r.skip();
            }
            if r.cursor() == start {
                return Err(invalid(r));
            }
            let name = r.text()[start..r.cursor()].to_string();
            object(r, name)
        }
    }
}

pub fn parse(r: &mut Reader) -> Result<Path, ParseError> {
    let start = r.cursor();
    let mut nodes = Vec::new();
    let mut ends = Vec::new();
    while r.peek().is_some_and(|c| c != ' ') {
        nodes.push(node(r, nodes.is_empty())?);
        ends.push(r.cursor() - start);
        if let Some(next) = r.peek()
            && !matches!(next, ' ' | '[' | '{')
        {
            expect(r, '.')?;
        }
    }
    Ok(Path {
        text: r.text()[start..r.cursor()].to_string(),
        nodes,
        ends,
    })
}

/// `NbtUtils.compareNbt` с частичными списками: все из образца есть в теге.
pub fn matches(pattern: &Tag, tag: &Tag) -> bool {
    match (pattern, tag) {
        (Tag::Compound(wanted), Tag::Compound(_)) => wanted
            .iter()
            .all(|(name, value)| tag.get(name).is_some_and(|own| matches(value, own))),
        (Tag::List(wanted), Tag::List(own)) => {
            if wanted.is_empty() {
                return own.is_empty();
            }
            wanted
                .iter()
                .all(|value| own.iter().any(|item| matches(value, item)))
        }
        _ => pattern == tag,
    }
}

/// Равенство тегов без оглядки на порядок полей (`CompoundTag.equals`).
pub fn same(one: &Tag, other: &Tag) -> bool {
    match (one, other) {
        (Tag::Compound(a), Tag::Compound(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(name, value)| other.get(name).is_some_and(|own| same(value, own)))
        }
        (Tag::List(a), Tag::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y))
        }
        _ => one == other,
    }
}

/// Список или числовой массив как набор тегов.
pub fn elements(tag: &Tag) -> Option<Vec<Tag>> {
    match tag {
        Tag::List(items) => Some(items.clone()),
        Tag::ByteArray(items) => Some(items.iter().map(|&v| Tag::Byte(v as i8)).collect()),
        Tag::IntArray(items) => Some(items.iter().map(|&v| Tag::Int(v)).collect()),
        Tag::LongArray(items) => Some(items.iter().map(|&v| Tag::Long(v)).collect()),
        _ => None,
    }
}

/// Кладет набор тегов обратно в список того же рода; `false`, если тип элемента не подходит.
pub fn put_elements(tag: &mut Tag, items: Vec<Tag>) -> bool {
    let number = |item: &Tag| match item {
        Tag::Byte(v) => Some(i64::from(*v)),
        Tag::Short(v) => Some(i64::from(*v)),
        Tag::Int(v) => Some(i64::from(*v)),
        Tag::Long(v) => Some(*v),
        _ => None,
    };
    match tag {
        Tag::List(own) => *own = items,
        Tag::ByteArray(own) => {
            let Some(values) = items.iter().map(number).collect::<Option<Vec<_>>>() else {
                return false;
            };
            *own = values.into_iter().map(|v| v as u8).collect();
        }
        Tag::IntArray(own) => {
            let Some(values) = items.iter().map(number).collect::<Option<Vec<_>>>() else {
                return false;
            };
            *own = values.into_iter().map(|v| v as i32).collect();
        }
        Tag::LongArray(own) => {
            let Some(values) = items.iter().map(number).collect::<Option<Vec<_>>>() else {
                return false;
            };
            *own = values;
        }
        _ => return false,
    }
    true
}

/// Номер элемента с учетом отсчета с конца.
fn position(index: i32, len: usize) -> Option<usize> {
    let len = len as i64;
    let at = if index < 0 {
        len + i64::from(index)
    } else {
        i64::from(index)
    };
    (0..len).contains(&at).then_some(at as usize)
}

impl Node {
    /// `createPreferredParentTag`: что завести перед этим звеном.
    fn parent(&self) -> Tag {
        match self {
            Node::Child(_) | Node::Matched(..) | Node::Root(_) => Tag::Compound(Vec::new()),
            Node::All | Node::Index(_) | Node::Matching(_) => Tag::List(Vec::new()),
        }
    }

    fn get<'t>(&self, tag: &'t Tag, out: &mut Vec<std::borrow::Cow<'t, Tag>>) {
        use std::borrow::Cow;
        match (self, tag) {
            (Node::Child(name), _) => out.extend(tag.get(name).map(Cow::Borrowed)),
            (Node::Matched(name, pattern), _) => {
                let found = tag.get(name).filter(|own| matches(pattern, own));
                out.extend(found.map(Cow::Borrowed));
            }
            (Node::Root(pattern), Tag::Compound(_)) => {
                if matches(pattern, tag) {
                    out.push(Cow::Borrowed(tag));
                }
            }
            (Node::All, Tag::List(items)) => out.extend(items.iter().map(Cow::Borrowed)),
            (Node::All, _) => out.extend(elements(tag).into_iter().flatten().map(Cow::Owned)),
            (Node::Index(index), Tag::List(items)) => {
                let at = position(*index, items.len());
                out.extend(at.map(|at| Cow::Borrowed(&items[at])));
            }
            (Node::Index(index), _) => {
                if let Some(mut items) = elements(tag)
                    && let Some(at) = position(*index, items.len())
                {
                    out.push(Cow::Owned(items.swap_remove(at)));
                }
            }
            (Node::Matching(pattern), Tag::List(items)) => {
                let found = items.iter().filter(|item| matches(pattern, item));
                out.extend(found.map(Cow::Borrowed));
            }
            _ => {}
        }
    }

    /// Звено заводит недостающее и отдает узлы под собой.
    fn descend(&self, tag: &mut Tag, child: &Tag, visit: &mut dyn FnMut(&mut Tag)) {
        match self {
            Node::Child(name) => {
                if let Tag::Compound(fields) = tag {
                    let at = match fields.iter().position(|f| f.0 == *name) {
                        Some(at) => at,
                        None => {
                            fields.push((name.clone(), child.clone()));
                            fields.len() - 1
                        }
                    };
                    visit(&mut fields[at].1);
                }
            }
            Node::Matched(name, pattern) => {
                if let Tag::Compound(fields) = tag {
                    match fields.iter().position(|f| f.0 == *name) {
                        Some(at) => {
                            if matches(pattern, &fields[at].1) {
                                visit(&mut fields[at].1);
                            }
                        }
                        None => {
                            fields.push((name.clone(), pattern.clone()));
                            let at = fields.len() - 1;
                            visit(&mut fields[at].1);
                        }
                    }
                }
            }
            Node::Root(pattern) => {
                if matches!(tag, Tag::Compound(_)) && matches(pattern, tag) {
                    visit(tag);
                }
            }
            Node::All => match tag {
                Tag::List(items) => {
                    if items.is_empty() {
                        items.push(child.clone());
                    }
                    items.iter_mut().for_each(visit);
                }
                _ => {
                    if let Some(mut items) = elements(tag) {
                        items.iter_mut().for_each(visit);
                        put_elements(tag, items);
                    }
                }
            },
            Node::Index(index) => match tag {
                Tag::List(items) => {
                    if let Some(at) = position(*index, items.len()) {
                        visit(&mut items[at]);
                    }
                }
                _ => {
                    if let Some(mut items) = elements(tag)
                        && let Some(at) = position(*index, items.len())
                    {
                        visit(&mut items[at]);
                        put_elements(tag, items);
                    }
                }
            },
            Node::Matching(pattern) => {
                if let Tag::List(items) = tag {
                    if !items.iter().any(|item| matches(pattern, item)) {
                        items.push(pattern.clone());
                    }
                    let found = items.iter_mut().filter(|item| matches(pattern, item));
                    found.for_each(visit);
                }
            }
        }
    }

    /// Записывает значение на место, названное этим звеном; сколько мест изменилось.
    fn set(&self, tag: &mut Tag, value: &Tag) -> usize {
        match self {
            Node::Child(name) => {
                let Tag::Compound(fields) = tag else {
                    return 0;
                };
                match fields.iter_mut().find(|f| f.0 == *name) {
                    Some(field) => {
                        let changed = !same(&field.1, value);
                        field.1 = value.clone();
                        usize::from(changed)
                    }
                    None => {
                        fields.push((name.clone(), value.clone()));
                        1
                    }
                }
            }
            Node::Matched(name, pattern) => {
                let Tag::Compound(fields) = tag else {
                    return 0;
                };
                let field = fields.iter_mut().find(|f| f.0 == *name);
                match field.filter(|f| matches(pattern, &f.1)) {
                    Some(field) if !same(&field.1, value) => {
                        field.1 = value.clone();
                        1
                    }
                    _ => 0,
                }
            }
            Node::Root(_) => 0,
            Node::All => {
                let Some(items) = elements(tag) else {
                    return 0;
                };
                let size = items.len();
                let changed = match size {
                    0 => 1,
                    _ => size - items.iter().filter(|item| same(item, value)).count(),
                };
                if changed == 0 || !put_elements(tag, vec![value.clone(); size.max(1)]) {
                    return 0;
                }
                changed
            }
            Node::Index(index) => {
                let Some(mut items) = elements(tag) else {
                    return 0;
                };
                let Some(at) = position(*index, items.len()) else {
                    return 0;
                };
                if same(&items[at], value) {
                    return 0;
                }
                items[at] = value.clone();
                usize::from(put_elements(tag, items))
            }
            Node::Matching(pattern) => {
                let Tag::List(items) = tag else {
                    return 0;
                };
                if items.is_empty() {
                    items.push(value.clone());
                    return 1;
                }
                let mut changed = 0;
                for item in items.iter_mut() {
                    if matches(pattern, item) && !same(item, value) {
                        *item = value.clone();
                        changed += 1;
                    }
                }
                changed
            }
        }
    }

    /// Убирает названное этим звеном; сколько убрано.
    fn remove(&self, tag: &mut Tag) -> usize {
        match self {
            Node::Child(name) => {
                let Tag::Compound(fields) = tag else {
                    return 0;
                };
                let before = fields.len();
                fields.retain(|f| f.0 != *name);
                before - fields.len()
            }
            Node::Matched(name, pattern) => {
                let Tag::Compound(fields) = tag else {
                    return 0;
                };
                let before = fields.len();
                fields.retain(|f| f.0 != *name || !matches(pattern, &f.1));
                before - fields.len()
            }
            Node::Root(_) => 0,
            Node::All => {
                let size = elements(tag).map_or(0, |items| items.len());
                if size > 0 {
                    put_elements(tag, Vec::new());
                }
                size
            }
            Node::Index(index) => {
                let Some(mut items) = elements(tag) else {
                    return 0;
                };
                let Some(at) = position(*index, items.len()) else {
                    return 0;
                };
                items.remove(at);
                usize::from(put_elements(tag, items))
            }
            Node::Matching(pattern) => {
                let Tag::List(items) = tag else {
                    return 0;
                };
                let before = items.len();
                items.retain(|item| !matches(pattern, item));
                before - items.len()
            }
        }
    }

    /// Обходит уже имеющиеся узлы под этим звеном, ничего не заводя.
    fn each(&self, tag: &mut Tag, visit: &mut dyn FnMut(&mut Tag)) {
        match self {
            Node::Child(name) | Node::Matched(name, _) => {
                let Tag::Compound(fields) = tag else {
                    return;
                };
                let pattern = match self {
                    Node::Matched(_, pattern) => Some(pattern),
                    _ => None,
                };
                let found = fields.iter_mut().find(|f| f.0 == *name);
                if let Some(field) = found
                    && pattern.is_none_or(|p| matches(p, &field.1))
                {
                    visit(&mut field.1);
                }
            }
            Node::Root(pattern) => {
                if matches!(tag, Tag::Compound(_)) && matches(pattern, tag) {
                    visit(tag);
                }
            }
            Node::All | Node::Index(_) | Node::Matching(_) => {
                if let Tag::List(items) = tag {
                    match self {
                        Node::All => items.iter_mut().for_each(visit),
                        Node::Index(index) => {
                            if let Some(at) = position(*index, items.len()) {
                                visit(&mut items[at]);
                            }
                        }
                        Node::Matching(pattern) => {
                            let found = items.iter_mut().filter(|i| matches(pattern, i));
                            found.for_each(visit);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// Спускается по всем звеньям, кроме последнего, заводя недостающие; `deepest` до какого звена
/// удалось дойти.
fn parents(
    tag: &mut Tag,
    nodes: &[Node],
    at: usize,
    deepest: &mut usize,
    apply: &mut dyn FnMut(&mut Tag),
) {
    *deepest = (*deepest).max(at);
    if at + 1 == nodes.len() {
        apply(tag);
        return;
    }
    let child = nodes[at + 1].parent();
    nodes[at].descend(tag, &child, &mut |found| {
        parents(found, nodes, at + 1, deepest, apply);
    });
}

fn walk(tag: &mut Tag, nodes: &[Node], apply: &mut dyn FnMut(&mut Tag)) {
    match nodes {
        [] | [_] => apply(tag),
        [first, rest @ ..] => first.each(tag, &mut |found| walk(found, rest, apply)),
    }
}

impl Path {
    /// Найденные теги или часть пути, на которой ничего нет.
    pub fn get<'t>(&self, tag: &'t Tag) -> Result<Vec<std::borrow::Cow<'t, Tag>>, Missing> {
        use std::borrow::Cow;
        let mut found = vec![Cow::Borrowed(tag)];
        for (node, &end) in self.nodes.iter().zip(&self.ends) {
            let mut next = Vec::new();
            for one in found {
                match one {
                    Cow::Borrowed(tag) => node.get(tag, &mut next),
                    Cow::Owned(tag) => {
                        let mut inner = Vec::new();
                        node.get(&tag, &mut inner);
                        next.extend(inner.into_iter().map(|c| Cow::Owned(c.into_owned())));
                    }
                }
            }
            if next.is_empty() {
                return Err(self.text[..end].to_string());
            }
            found = next;
        }
        Ok(found)
    }

    pub fn count(&self, tag: &Tag) -> usize {
        self.get(tag).map_or(0, |found| found.len())
    }

    /// Все теги по пути, заводя недостающие звенья; последнее заводится значением `empty`.
    pub fn each_or_create(
        &self,
        tag: &mut Tag,
        empty: &Tag,
        apply: &mut dyn FnMut(&mut Tag),
    ) -> Result<(), Missing> {
        let Some(last) = self.nodes.last() else {
            apply(tag);
            return Ok(());
        };
        let mut deepest = 0;
        let mut reached = false;
        parents(tag, &self.nodes, 0, &mut deepest, &mut |parent| {
            reached = true;
            last.descend(parent, empty, apply);
        });
        if reached {
            Ok(())
        } else {
            Err(self.text[..self.ends[deepest]].to_string())
        }
    }

    /// Записывает значение во все места по пути; сколько изменилось.
    pub fn set(&self, tag: &mut Tag, value: &Tag) -> Result<usize, Missing> {
        let Some(last) = self.nodes.last() else {
            return Ok(0);
        };
        let mut deepest = 0;
        let mut reached = false;
        let mut changed = 0;
        parents(tag, &self.nodes, 0, &mut deepest, &mut |parent| {
            reached = true;
            changed += last.set(parent, value);
        });
        if reached {
            Ok(changed)
        } else {
            Err(self.text[..self.ends[deepest]].to_string())
        }
    }

    /// Убирает все по пути; сколько убрано.
    pub fn remove(&self, tag: &mut Tag) -> usize {
        let Some(last) = self.nodes.last() else {
            return 0;
        };
        let mut removed = 0;
        walk(tag, &self.nodes, &mut |parent| removed += last.remove(parent));
        removed
    }
}
