//! Функции (`.mcfunction`): разбор строк, макросы `$(имя)`, библиотека из наборов данных и
//! отложенные вызовы `/schedule`.

use std::collections::BTreeMap;
use std::sync::Arc;

use column_protocol::text::Text;
use column_worldgen::nbt::Tag;

use crate::command::Command;
use crate::command::pretty::{number, quoted};
use crate::datapacks::{self, Pack};

/// Разбор одной строки с правами функций; ошибка одной фразой.
pub type Parse<'a> = dyn Fn(&str) -> Result<Command, String> + 'a;

pub struct Function {
    pub id: String,
    lines: Vec<Line>,
}

enum Line {
    Ready(Arc<Command>),
    Macro(Template),
}

/// Строка макроса: текст между доводами и их имена.
struct Template {
    segments: Vec<String>,
    variables: Vec<String>,
}

impl Template {
    fn new(line: &str) -> Result<Self, String> {
        let mut segments = Vec::new();
        let mut variables = Vec::new();
        let mut start = 0;
        let mut from = 0;
        while let Some(at) = line[from..].find("$(").map(|i| i + from) {
            let Some(end) = line[at..].find(')').map(|i| i + at) else {
                return Err("Unterminated macro variable".into());
            };
            let name = &line[at + 2..end];
            if !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                return Err(format!("Invalid macro variable name '{name}'"));
            }
            segments.push(line[start..at].to_string());
            variables.push(name.to_string());
            start = end + 1;
            from = start;
        }
        if variables.is_empty() {
            return Err("No variables in macro".into());
        }
        segments.push(line[start..].to_string());
        Ok(Self {
            segments,
            variables,
        })
    }

    fn substitute(&self, values: &[String]) -> String {
        let mut out = String::new();
        for (i, segment) in self.segments.iter().enumerate() {
            out.push_str(segment);
            if let Some(value) = values.get(i) {
                out.push_str(value);
            }
        }
        out
    }
}

/// `CommandFunction.fromLines`.
pub fn compile(id: &str, text: &str, parse: &Parse) -> Result<Function, String> {
    let mut lines = Vec::new();
    let mut source = text.lines().enumerate();
    while let Some((at, first)) = source.next() {
        let mut line = first.trim().to_string();
        // черта в конце склеивает строку со следующей
        while line.ends_with('\\') {
            let Some((_, next)) = source.next() else {
                return Err("Line continuation at end of file".into());
            };
            line.pop();
            line.push_str(next.trim());
        }
        let number = at + 1;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('/') {
            return Err(format!(
                "Unknown or invalid command '{line}' on line {number} (do not use a slash)"
            ));
        }
        lines.push(match line.strip_prefix('$') {
            Some(rest) => Line::Macro(
                Template::new(rest)
                    .map_err(|e| format!("Can't parse function line {number}: {e}"))?,
            ),
            None => Line::Ready(Arc::new(parse(&line).map_err(|e| {
                format!("Whilst parsing command on line {number}: {e}")
            })?)),
        });
    }
    Ok(Function {
        id: id.to_string(),
        lines,
    })
}

impl Function {
    pub fn is_macro(&self) -> bool {
        self.lines.iter().any(|l| matches!(l, Line::Macro(_)))
    }

    /// Команды функции с подставленными доводами.
    pub fn instantiate(
        &self,
        arguments: Option<&Tag>,
        parse: &Parse,
    ) -> Result<Vec<Arc<Command>>, Text> {
        let name = || Text::literal(self.id.as_str());
        let mut commands = Vec::with_capacity(self.lines.len());
        for line in &self.lines {
            let template = match line {
                Line::Ready(command) => {
                    commands.push(Arc::clone(command));
                    continue;
                }
                Line::Macro(template) => template,
            };
            let Some(arguments) = arguments else {
                let key = "commands.function.error.missing_arguments";
                return Err(Text::translate(key, vec![name()]));
            };
            let mut values = Vec::with_capacity(template.variables.len());
            for variable in &template.variables {
                let Some(value) = arguments.get(variable) else {
                    let key = "commands.function.error.missing_argument";
                    let args = vec![name(), Text::literal(variable.as_str())];
                    return Err(Text::translate(key, args));
                };
                values.push(stringify(value));
            }
            let text = template.substitute(&values);
            let command = parse(&text).map_err(|e| {
                let args = vec![name(), Text::literal(text.as_str()), Text::literal(e)];
                Text::translate("commands.function.error.parse", args)
            })?;
            commands.push(Arc::new(command));
        }
        Ok(commands)
    }
}

/// Функции и их теги из включенных наборов.
#[derive(Default)]
pub struct Library {
    pub functions: BTreeMap<String, Arc<Function>>,
    pub tags: BTreeMap<String, Vec<String>>,
}

impl Library {
    /// Вместе с библиотекой отдает, какие функции и почему не загрузились.
    pub fn load(packs: &[&Pack], parse: &Parse) -> (Self, Vec<String>) {
        let mut functions = BTreeMap::new();
        let mut broken = Vec::new();
        for (id, (pack, path)) in datapacks::resources(packs, "function", ".mcfunction") {
            let Some(text) = pack.read(&path).and_then(|b| String::from_utf8(b).ok()) else {
                broken.push(format!("{id}: файл не читается"));
                continue;
            };
            match compile(&id, &text, parse) {
                Ok(function) => {
                    functions.insert(id, Arc::new(function));
                }
                Err(e) => broken.push(format!("{id}: {e}")),
            }
        }
        let exists = |id: &str| functions.contains_key(id);
        let tags = datapacks::tags(packs, "function", &exists);
        (Self { functions, tags }, broken)
    }

    /// Функция по имени или все функции тега `#имя`.
    pub fn find(&self, name: &str) -> Result<Vec<Arc<Function>>, Text> {
        if let Some(tag) = name.strip_prefix('#') {
            let Some(ids) = self.tags.get(tag) else {
                let args = vec![Text::literal(tag)];
                return Err(Text::translate("arguments.function.tag.unknown", args));
            };
            return Ok(ids
                .iter()
                .filter_map(|id| self.functions.get(id).cloned())
                .collect());
        }
        match self.functions.get(name) {
            Some(function) => Ok(vec![Arc::clone(function)]),
            None => {
                let args = vec![Text::literal(name)];
                Err(Text::translate("arguments.function.unknown", args))
            }
        }
    }
}

/// Отложенные вызовы (`TimerQueue`): по времени мира, при равном в порядке постановки.
#[derive(Default)]
pub struct Schedule {
    /// Имя тега начинается с `#`.
    events: BTreeMap<(i64, u64), String>,
    next: u64,
    pub changed: bool,
}

impl Schedule {
    pub fn load(data: &Tag) -> Self {
        let mut schedule = Self::default();
        let Some(Tag::List(events)) = data.get("events") else {
            return schedule;
        };
        for event in events {
            let time = event.get("trigger_time").and_then(Tag::as_long);
            let id = event.get("id").and_then(Tag::as_str);
            if let (Some(time), Some(id)) = (time, id) {
                schedule.add(id, time, true);
            }
        }
        schedule.changed = false;
        schedule
    }

    pub fn save(&self) -> Tag {
        let events = self.events.iter().map(|(&(time, _), id)| {
            let (kind, name) = match id.strip_prefix('#') {
                Some(tag) => ("minecraft:function_tag", tag),
                None => ("minecraft:function", id.as_str()),
            };
            let callback = vec![
                ("type".to_string(), Tag::String(kind.into())),
                ("id".to_string(), Tag::String(name.into())),
            ];
            Tag::Compound(vec![
                ("trigger_time".into(), Tag::Long(time)),
                ("id".into(), Tag::String(id.clone())),
                ("callback".into(), Tag::Compound(callback)),
            ])
        });
        Tag::Compound(vec![("events".into(), Tag::List(events.collect()))])
    }

    /// Имена отложенных вызовов, по разу.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.events.values().map(String::as_str)
    }

    /// Без `append` прежние вызовы с этим именем пропадают.
    pub fn add(&mut self, id: &str, time: i64, append: bool) {
        if !append {
            self.remove(id);
        }
        if self.events.iter().any(|(&(at, _), name)| at == time && name == id) {
            return;
        }
        self.next += 1;
        self.events.insert((time, self.next), id.to_string());
        self.changed = true;
    }

    /// Сколько вызовов отменено.
    pub fn remove(&mut self, id: &str) -> usize {
        let before = self.events.len();
        self.events.retain(|_, name| name != id);
        let removed = before - self.events.len();
        self.changed |= removed > 0;
        removed
    }

    /// Вызовы, чье время пришло.
    pub fn due(&mut self, now: i64) -> Vec<String> {
        let mut due = Vec::new();
        while let Some(entry) = self.events.first_entry() {
            if entry.key().0 > now {
                break;
            }
            due.push(entry.remove());
            self.changed = true;
        }
        due
    }
}

/// Дробное в макросе: без степеней и лишних нулей, не больше 15 знаков.
fn plain(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let text = format!("{value:.15}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn stringify(tag: &Tag) -> String {
    match tag {
        Tag::Byte(v) => v.to_string(),
        Tag::Short(v) => v.to_string(),
        Tag::Long(v) => v.to_string(),
        Tag::Float(v) => plain(f64::from(*v)),
        Tag::Double(v) => plain(*v),
        Tag::String(v) => v.clone(),
        other => snbt(other),
    }
}

/// `StringTagVisitor`: ключи по алфавиту, без пробелов.
pub fn snbt(tag: &Tag) -> String {
    fn joined(items: impl Iterator<Item = String>) -> String {
        items.collect::<Vec<_>>().join(",")
    }
    if let Some((text, suffix)) = number(tag) {
        return text + suffix;
    }
    match tag {
        Tag::String(v) => quoted(v),
        Tag::ByteArray(v) => format!("[B;{}]", joined(v.iter().map(|b| format!("{b}B")))),
        Tag::IntArray(v) => format!("[I;{}]", joined(v.iter().map(ToString::to_string))),
        Tag::LongArray(v) => format!("[L;{}]", joined(v.iter().map(|n| format!("{n}L")))),
        Tag::List(v) => format!("[{}]", joined(v.iter().map(snbt))),
        Tag::Compound(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            let entry = |(name, value): &(String, Tag)| {
                let starts = |c: char| c.is_ascii_alphabetic() || c == '.' || c == '_';
                let goes_on = |c: char| c.is_ascii_alphanumeric() || "._+-".contains(c);
                let bare = name.starts_with(starts)
                    && name.chars().all(goes_on)
                    && !name.eq_ignore_ascii_case("true")
                    && !name.eq_ignore_ascii_case("false");
                let name = match bare {
                    true => name.clone(),
                    false => quoted(name),
                };
                format!("{name}:{}", snbt(value))
            };
            format!("{{{}}}", joined(fields.into_iter().map(entry)))
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use column_worldgen::nbt::Tag;

    use super::{compile, snbt};
    use crate::command::Command;

    fn parse(line: &str) -> Result<Command, String> {
        match line {
            "seed" => Ok(Command::Seed),
            "say 1.5 2 {a:1b}" => Ok(Command::Seed),
            other => Err(format!("unknown {other}")),
        }
    }

    #[test]
    fn reads_lines_and_macros() {
        let function = compile("a:b", "# note\n\n  seed  \nse\\\n  ed\n", &parse).unwrap();
        assert!(!function.is_macro());
        assert_eq!(function.instantiate(None, &parse).unwrap().len(), 2);
        assert!(compile("a:b", "/seed", &parse).is_err());
        assert!(compile("a:b", "say", &parse).is_err());
        assert!(compile("a:b", "$seed", &parse).is_err());
        assert!(compile("a:b", "seed \\", &parse).is_err());

        let macro_ = compile("a:b", "$say $(x) $(y) $(z)", &parse).unwrap();
        assert!(macro_.is_macro());
        assert!(macro_.instantiate(None, &parse).is_err());
        let arguments = Tag::Compound(vec![
            ("x".into(), Tag::Float(1.5)),
            ("y".into(), Tag::Double(2.0)),
            (
                "z".into(),
                Tag::Compound(vec![("a".into(), Tag::Byte(1))]),
            ),
        ]);
        assert!(macro_.instantiate(Some(&arguments), &parse).is_ok());
    }

    #[test]
    fn keeps_the_schedule() {
        let mut schedule = super::Schedule::default();
        schedule.add("a:b", 10, false);
        schedule.add("#a:c", 5, true);
        schedule.add("a:b", 20, true);
        let mut loaded = super::Schedule::load(&schedule.save());
        assert_eq!(loaded.due(4), Vec::<String>::new());
        assert_eq!(loaded.due(10), ["#a:c", "a:b"]);
        assert_eq!(loaded.remove("a:b"), 1);
        assert_eq!(loaded.due(100), Vec::<String>::new());
    }

    #[test]
    fn writes_compact_snbt() {
        let tag = Tag::Compound(vec![
            ("b".into(), Tag::String("say \"hi\"".into())),
            ("a b".into(), Tag::List(vec![Tag::Long(2), Tag::Long(3)])),
        ]);
        assert_eq!(snbt(&tag), "{\"a b\":[2L,3L],b:'say \"hi\"'}");
    }
}
