//! Language of user-facing tool messages. Independent of the language of game data.

/// Display language for one editor session. Non-editor consumers default to English.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum UiLanguage {
    /// Default and fallback language.
    #[default]
    English,
    /// Simplified Chinese.
    Chinese,
}

impl UiLanguage {
    /// Choose a translation without allocating either string.
    #[must_use]
    pub const fn pick<'a>(self, english: &'a str, chinese: &'a str) -> &'a str {
        match self {
            Self::English => english,
            Self::Chinese => chinese,
        }
    }
}

/// Format only the selected translation. Rust checks the arguments of both
/// literals at compile time. Script data is passed as values, never templates.
#[macro_export]
macro_rules! localized {
    ($language:expr, $english:literal, $chinese:literal $(, $argument:expr)* $(,)?) => {
        match $language {
            $crate::UiLanguage::English => format!($english $(, $argument)*),
            $crate::UiLanguage::Chinese => format!($chinese $(, $argument)*),
        }
    };
}
