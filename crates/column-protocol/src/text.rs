//! Текстовый компонент чата (`Component`): буквальный текст или ключ перевода клиента с
//! подстановками, оформление и продолжения. В сети это NBT.

use column_nbt::Tag;

/// Всплывающая подсказка и действие по щелчку, кроме ссылок.
#[derive(Debug, Clone, PartialEq)]
pub enum Interact {
    /// Предмет во всплывающей подсказке: имя и число.
    ShowItem(String, i32),
    /// Команда, которую щелчок подставляет в строку ввода, и подсказка при наведении.
    Suggest(String, Text),
    /// Только подсказка при наведении.
    Hint(Text),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub content: Content,
    pub color: Option<&'static str>,
    pub italic: bool,
    pub underlined: bool,
    /// Ссылка по щелчку и подсказка при наведении.
    pub link: Option<&'static Link>,
    /// Что еще происходит по щелчку и наведению. В ящике, чтобы текст оставался небольшим.
    pub interact: Option<Box<Interact>>,
    /// Продолжения, наследуют оформление.
    pub extra: Vec<Text>,
}

#[derive(Debug, PartialEq)]
pub struct Link {
    pub url: &'static str,
    pub hint: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Literal(String),
    /// Ключ из языкового файла клиента, `%s` в строке заменяются подстановками.
    Translate(String, Vec<Text>),
    /// Готовый компонент как есть: имя с бирки.
    Raw(Tag),
}

impl Text {
    fn plain(content: Content) -> Self {
        Self {
            content,
            color: None,
            italic: false,
            underlined: false,
            link: None,
            interact: None,
            extra: Vec::new(),
        }
    }

    pub fn raw(tag: Tag) -> Self {
        Self::plain(Content::Raw(tag))
    }

    pub fn literal(text: impl Into<String>) -> Self {
        Self::plain(Content::Literal(text.into()))
    }

    pub fn translate(key: impl Into<String>, args: Vec<Text>) -> Self {
        Self::plain(Content::Translate(key.into(), args))
    }

    pub fn colored(mut self, color: &'static str) -> Self {
        self.color = Some(color);
        self
    }

    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub fn underlined(mut self) -> Self {
        self.underlined = true;
        self
    }

    pub fn linked(mut self, link: &'static Link) -> Self {
        self.link = Some(link);
        self
    }

    pub fn shows(mut self, item: impl Into<String>, count: i32) -> Self {
        self.interact = Some(Box::new(Interact::ShowItem(item.into(), count)));
        self
    }

    pub fn suggests(mut self, command: impl Into<String>, hint: Text) -> Self {
        self.interact = Some(Box::new(Interact::Suggest(command.into(), hint)));
        self
    }

    /// Подсказка при наведении.
    pub fn hinted(mut self, hint: Text) -> Self {
        self.interact = Some(Box::new(Interact::Hint(hint)));
        self
    }

    pub fn append(mut self, next: Text) -> Self {
        self.extra.push(next);
        self
    }

    fn unstyled(&self) -> bool {
        let plain = self.color.is_none() && !self.italic && !self.underlined;
        let inert = self.link.is_none() && self.interact.is_none();
        plain && inert && self.extra.is_empty()
    }

    /// Строка без оформления идет строкой NBT, остальное составным тегом, как у ванили.
    pub fn tag(&self) -> Tag {
        match &self.content {
            Content::Literal(text) if self.unstyled() => Tag::String(text.clone()),
            Content::Raw(tag) if self.unstyled() => tag.clone(),
            _ => self.compound(),
        }
    }

    fn compound(&self) -> Tag {
        let mut fields = Vec::new();
        match &self.content {
            Content::Literal(text) => fields.push(("text".into(), Tag::String(text.clone()))),
            Content::Raw(Tag::Compound(own)) => fields.extend(own.iter().cloned()),
            Content::Raw(tag) => fields.push(("text".into(), tag.clone())),
            Content::Translate(key, args) => {
                fields.push(("translate".into(), Tag::String(key.clone())));
                if !args.is_empty() {
                    // элементы списка NBT одного типа, поэтому все составные
                    let with = args.iter().map(Text::compound).collect();
                    fields.push(("with".into(), Tag::List(with)));
                }
            }
        }
        if let Some(color) = self.color {
            fields.push(("color".into(), Tag::String(color.into())));
        }
        if self.italic {
            fields.push(("italic".into(), Tag::Byte(1)));
        }
        if self.underlined {
            fields.push(("underlined".into(), Tag::Byte(1)));
        }
        if let Some(&Link { url, hint }) = self.link {
            let text = |v: &str| Tag::String(v.into());
            let click = vec![
                ("action".into(), text("open_url")),
                ("url".into(), text(url)),
            ];
            let hover = vec![
                ("action".into(), text("show_text")),
                ("value".into(), text(hint)),
            ];
            fields.push(("click_event".into(), Tag::Compound(click)));
            fields.push(("hover_event".into(), Tag::Compound(hover)));
        }
        match self.interact.as_deref() {
            Some(Interact::ShowItem(item, count)) => {
                let hover = vec![
                    ("action".into(), Tag::String("show_item".into())),
                    ("id".into(), Tag::String(item.clone())),
                    ("count".into(), Tag::Int(*count)),
                ];
                fields.push(("hover_event".into(), Tag::Compound(hover)));
            }
            Some(Interact::Suggest(command, hint)) => {
                let click = vec![
                    ("action".into(), Tag::String("suggest_command".into())),
                    ("command".into(), Tag::String(command.clone())),
                ];
                let hover = vec![
                    ("action".into(), Tag::String("show_text".into())),
                    ("value".into(), hint.compound()),
                ];
                fields.push(("click_event".into(), Tag::Compound(click)));
                fields.push(("hover_event".into(), Tag::Compound(hover)));
            }
            Some(Interact::Hint(hint)) => {
                let hover = vec![
                    ("action".into(), Tag::String("show_text".into())),
                    ("value".into(), hint.compound()),
                ];
                fields.push(("hover_event".into(), Tag::Compound(hover)));
            }
            None => {}
        }
        if !self.extra.is_empty() {
            let extra = self.extra.iter().map(Text::compound).collect();
            fields.push(("extra".into(), Tag::List(extra)));
        }
        Tag::Compound(fields)
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self::literal(text)
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self::literal(text)
    }
}
