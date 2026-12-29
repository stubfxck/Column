//! Текстовый компонент в доводе команды: проверка, что клиент его разберет. Неверный тип
//! поля клиент не прощает и разрывает соединение, поэтому такое отсеивается здесь.

use column_worldgen::nbt::Tag;

const COLORS: [&str; 16] = [
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
    "white",
];

/// Элемент разнородного списка приходит обернутым в составной тег с пустым именем.
pub fn unwrap(tag: &Tag) -> &Tag {
    match tag {
        Tag::Compound(fields) if fields.len() == 1 && fields[0].0.is_empty() => &fields[0].1,
        other => other,
    }
}

/// Годится ли тег как компонент.
pub fn valid(tag: &Tag) -> bool {
    match tag {
        Tag::String(_) => true,
        Tag::List(items) => !items.is_empty() && items.iter().all(|i| valid(unwrap(i))),
        Tag::Compound(_) => styled(tag),
        _ => false,
    }
}

/// Все ли селекторы в тексте разбираются: с неразборчивым клиент оборвет связь.
pub fn selectors_parse(tag: &Tag, parses: &dyn Fn(&str) -> bool) -> bool {
    match tag {
        Tag::List(items) => items.iter().all(|i| selectors_parse(i, parses)),
        Tag::Compound(fields) => fields.iter().all(|(name, value)| match value {
            Tag::String(text) if name == "selector" => parses(text),
            other => selectors_parse(other, parses),
        }),
        _ => true,
    }
}

fn text(tag: &Tag, name: &str) -> bool {
    matches!(tag.get(name), Some(Tag::String(_)))
}

fn optional(tag: &Tag, name: &str, fits: impl Fn(&Tag) -> bool) -> bool {
    tag.get(name).is_none_or(fits)
}

fn color(value: &Tag) -> bool {
    let Tag::String(name) = value else {
        return false;
    };
    match name.strip_prefix('#') {
        Some(hex) => u32::from_str_radix(hex, 16).is_ok_and(|v| v <= 0xFF_FFFF),
        None => COLORS.contains(&name.as_str()),
    }
}

/// Годится ли тег как стиль: поля оформления без самого текста.
pub fn style(tag: &Tag) -> bool {
    matches!(tag, Tag::Compound(_)) && look(tag)
}

fn styled(tag: &Tag) -> bool {
    let content = if tag.get("text").is_some() {
        text(tag, "text")
    } else if tag.get("translate").is_some() {
        text(tag, "translate")
            && optional(tag, "fallback", |v| matches!(v, Tag::String(_)))
            && optional(tag, "with", |v| {
                v.as_list().is_some_and(|items| {
                    items.iter().map(unwrap).all(|item| {
                        // доводом перевода бывает и число, и строка, и компонент
                        matches!(
                            item,
                            Tag::Byte(_) | Tag::Int(_) | Tag::Long(_) | Tag::Double(_)
                        ) || valid(item)
                    })
                })
            })
    } else if let Some(score) = tag.get("score") {
        text(score, "name") && text(score, "objective")
    } else if tag.get("selector").is_some() {
        text(tag, "selector") && optional(tag, "separator", valid)
    } else {
        text(tag, "keybind")
    };
    content
        && optional(tag, "extra", |v| {
            v.as_list()
                .is_some_and(|l| !l.is_empty() && l.iter().all(|i| valid(unwrap(i))))
        })
        && look(tag)
}

fn look(tag: &Tag) -> bool {
    optional(tag, "color", color)
        && [
            "bold",
            "italic",
            "underlined",
            "strikethrough",
            "obfuscated",
        ]
        .iter()
        .all(|name| optional(tag, name, |v| matches!(v, Tag::Byte(_))))
        && optional(tag, "shadow_color", |v| matches!(v, Tag::Int(_)))
        && ["insertion", "font"]
            .iter()
            .all(|name| optional(tag, name, |v| matches!(v, Tag::String(_))))
        && optional(tag, "click_event", click)
        && optional(tag, "hover_event", hover)
}

fn click(event: &Tag) -> bool {
    match event.get("action").and_then(Tag::as_str) {
        Some("open_url") => event
            .get("url")
            .and_then(Tag::as_str)
            .is_some_and(|url| url.starts_with("http://") || url.starts_with("https://")),
        Some("run_command" | "suggest_command") => text(event, "command"),
        Some("copy_to_clipboard") => text(event, "value"),
        Some("change_page") => matches!(event.get("page"), Some(Tag::Int(page)) if *page > 0),
        _ => false,
    }
}

fn hover(event: &Tag) -> bool {
    match event.get("action").and_then(Tag::as_str) {
        Some("show_text") => event.get("value").is_some_and(valid),
        _ => false,
    }
}
