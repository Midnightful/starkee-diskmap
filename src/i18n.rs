use std::collections::HashMap;
use std::sync::OnceLock;

static TRANSLATIONS: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();

fn primary(language: u16) -> u16 {
    language & 0x03ff
}

fn catalog(language: u16) -> HashMap<&'static str, &'static str> {
    let source = match primary(language) {
        0x19 => include_str!("locales/ru-RU.tsv"),
        _ => "",
    };
    source
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect()
}

pub fn init() {
    let language = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    let _ = TRANSLATIONS.set(catalog(language));
}

pub fn tr<'a>(english: &'a str) -> &'a str {
    TRANSLATIONS
        .get()
        .and_then(|catalog| catalog.get(english))
        .copied()
        .unwrap_or(english)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_windows_selects_russian_and_other_languages_fall_back() {
        let russian = catalog(0x0419);
        assert_eq!(russian.get("Settings"), Some(&"Настройки"));
        assert_eq!(russian.get("Treemap"), Some(&"Карта диска"));
        assert!(catalog(0x0409).is_empty());
        assert!(catalog(0x0407).is_empty());
    }
}
