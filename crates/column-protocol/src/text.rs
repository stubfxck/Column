//! Текстовый компонент чата (`Component`): буквальный текст или ключ перевода клиента с
//! подстановками, оформление и продолжения. В сети это NBT.

use column_nbt::Tag;

#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub content: Content,
    pub color: Option<&'static str>,
    pub italic: bool,
    pub underlined: bool,
    /// Продолжения, наследуют оформление.
    pub extra: Vec<Text>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Literal(String),
    /// Ключ из языкового файла клиента, `%s` в строке заменяются подстановками.
    Translate(String, Vec<Text>),
}

impl Text {
    fn plain(content: Content) -> Self {
        Self {
            content,
            color: None,
            italic: false,
            underlined: false,
            extra: Vec::new(),
        }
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

    pub fn append(mut self, next: Text) -> Self {
        self.extra.push(next);
        self
    }

    fn unstyled(&self) -> bool {
        self.color.is_none() && !self.italic && !self.underlined && self.extra.is_empty()
    }

    /// Строка без оформления идет строкой NBT, остальное составным тегом, как у ванили.
    pub fn tag(&self) -> Tag {
        match &self.content {
            Content::Literal(text) if self.unstyled() => Tag::String(text.clone()),
            _ => self.compound(),
        }
    }

    fn compound(&self) -> Tag {
        let mut fields = Vec::new();
        match &self.content {
            Content::Literal(text) => fields.push(("text".into(), Tag::String(text.clone()))),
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
