//! Разобранные узлы по порядку: так читаются команды с подкомандами.

use column_worldgen::nbt::Tag;

use super::board::Holder;
use super::nbt_path::Path;
use super::tree::Step;
use super::{Coords, Selector, Value};

const ARGUMENT: &str = "довод есть в дереве";

pub struct Line<'a> {
    path: &'a [Step],
    at: usize,
}

impl<'a> Line<'a> {
    pub fn new(path: &'a [Step], at: usize) -> Self {
        Self { path, at }
    }

    pub fn done(&self) -> bool {
        self.at == self.path.len()
    }

    /// Узлы, которые еще не читали.
    pub fn rest(&self) -> &'a [Step] {
        &self.path[self.at..]
    }

    /// Имя очередного узла, не читая его.
    pub fn peek(&self) -> &'static str {
        self.path[self.at].name
    }

    /// Имя очередного узла.
    pub fn word(&mut self) -> &'static str {
        let name = self.path[self.at].name;
        self.at += 1;
        name
    }

    pub fn value(&mut self) -> &'a Value {
        let value = self.path[self.at].value.as_ref().expect(ARGUMENT);
        self.at += 1;
        value
    }

    /// Следующий довод, если разбор на нем не кончился.
    pub fn optional(&mut self) -> Option<&'a Value> {
        (!self.done()).then(|| self.value())
    }

    pub fn selector(&mut self) -> Selector {
        match self.value() {
            Value::Selector(selector) => selector.clone(),
            _ => unreachable!("{ARGUMENT}"),
        }
    }

    pub fn coords(&mut self) -> Coords {
        match self.value() {
            Value::Coords(coords) => coords.clone(),
            _ => unreachable!("{ARGUMENT}"),
        }
    }

    pub fn text(&mut self) -> String {
        match self.value() {
            Value::Text(text) | Value::Function(text) => text.clone(),
            _ => unreachable!("{ARGUMENT}"),
        }
    }

    pub fn holder(&mut self) -> Holder {
        match self.value() {
            Value::Holder(holder) => holder.clone(),
            _ => unreachable!("{ARGUMENT}"),
        }
    }

    pub fn path(&mut self) -> Path {
        match self.value() {
            Value::Path(path) => path.clone(),
            _ => unreachable!("{ARGUMENT}"),
        }
    }

    pub fn tag(&mut self) -> Tag {
        match self.value() {
            Value::Nbt(tag) => tag.clone(),
            _ => unreachable!("{ARGUMENT}"),
        }
    }

    pub fn int(&mut self) -> i32 {
        match self.value() {
            Value::Int(value) => *value,
            _ => unreachable!("{ARGUMENT}"),
        }
    }

    pub fn double(&mut self) -> f64 {
        match self.value() {
            Value::Double(value) => *value,
            _ => unreachable!("{ARGUMENT}"),
        }
    }
}
