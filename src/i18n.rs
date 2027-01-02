//! Texts in the language of the user, from `locales/<language>/*.ftl` (Fluent). They are
//! part of the program. To add a language: a folder like `locales/en`, and a line in
//! [`LANGUAGES`]. A text that is missing is shown in English.

pub use fluent_bundle::FluentArgs;
use fluent_bundle::{FluentResource, concurrent::FluentBundle};
use std::sync::OnceLock;
use unic_langid::LanguageIdentifier;

pub struct Language {
    pub code: &'static str,
    /// Views are laid out from the right. Controls and progress of media are not: they show
    /// the direction of a tape, which is the same everywhere.
    pub right_to_left: bool,
    files: &'static [(&'static str, &'static str)],
}

macro_rules! files {
    ($code:literal) => {
        &[
            (
                "island",
                include_str!(concat!("../locales/", $code, "/island.ftl")),
            ),
            (
                "cli",
                include_str!(concat!("../locales/", $code, "/cli.ftl")),
            ),
            (
                "calendar",
                include_str!(concat!("../locales/", $code, "/calendar.ftl")),
            ),
            (
                "settings",
                include_str!(concat!("../locales/", $code, "/settings.ftl")),
            ),
            (
                "editor",
                include_str!(concat!("../locales/", $code, "/editor.ftl")),
            ),
        ]
    };
}

/// The first one is complete, and used where another lacks a text.
pub const LANGUAGES: &[Language] = &[
    Language {
        code: "en",
        right_to_left: false,
        files: files!("en"),
    },
    Language {
        code: "ar",
        right_to_left: true,
        files: files!("ar"),
    },
];

type Bundle = FluentBundle<FluentResource>;

struct Chosen {
    language: &'static Language,
    bundles: Vec<Bundle>,
}

static CHOSEN: OnceLock<Chosen> = OnceLock::new();

/// Uses this language. It has to be the first call.
pub fn start(language: &'static Language) {
    CHOSEN.get_or_init(|| choose(language));
}

pub fn language() -> &'static Language {
    chosen().language
}

fn chosen() -> &'static Chosen {
    CHOSEN.get_or_init(|| {
        let of_user = if cfg!(test) { None } else { environment() };
        choose(of_user.unwrap_or(&LANGUAGES[0]))
    })
}

fn choose(language: &'static Language) -> Chosen {
    let english = &LANGUAGES[0];
    let mut bundles = vec![bundle(language)];
    if language.code != english.code {
        bundles.push(bundle(english));
    }
    Chosen { language, bundles }
}

/// Of a locale such as `ar_EG.UTF-8`.
pub fn find(locale: &str) -> Option<&'static Language> {
    let code = locale.split(['_', '-', '.', '@']).next()?;
    LANGUAGES.iter().find(|language| language.code == code)
}

/// As gettext does it: `LANGUAGE` is a list, and has no meaning in the C locale.
fn environment() -> Option<&'static Language> {
    let value = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(value)?;
    if matches!(locale.as_str(), "C" | "POSIX" | "C.UTF-8") {
        return None;
    }
    value("LANGUAGE")
        .and_then(|list| list.split(':').find_map(find))
        .or_else(|| find(&locale))
}

fn bundle(language: &Language) -> Bundle {
    let id: LanguageIdentifier = language.code.parse().expect("a code of LANGUAGES");
    let mut bundle = Bundle::new_concurrent(vec![id]);
    // Marks around each gap, so that a Latin name does not turn the sentence around it.
    bundle.set_use_isolating(language.right_to_left);
    for (_, text) in language.files {
        // What is wrong in a file is left out. The tests find it.
        let resource = FluentResource::try_new((*text).to_owned());
        bundle.add_resource_overriding(resource.unwrap_or_else(|(resource, _)| resource));
    }
    bundle
}

fn format(bundle: &Bundle, key: &str, args: Option<&FluentArgs>) -> Option<String> {
    let pattern = bundle.get_message(key)?.value()?;
    Some(
        bundle
            .format_pattern(pattern, args, &mut Vec::new())
            .into_owned(),
    )
}

/// See [`tr!`](crate::tr).
pub fn with(key: &str, args: Option<&FluentArgs>) -> String {
    let bundles = &chosen().bundles;
    bundles
        .iter()
        .find_map(|bundle| format(bundle, key, args))
        .unwrap_or_else(|| key.to_owned())
}

/// `tr!("key")`, or `tr!("key", count = 3, name = "x")` for a text with gaps.
#[macro_export]
macro_rules! tr {
    ($key:expr) => { $crate::i18n::with($key, None) };
    ($key:expr, $($name:ident = $value:expr),+ $(,)?) => {{
        let mut args = $crate::i18n::FluentArgs::new();
        $(args.set(stringify!($name), $value);)+
        $crate::i18n::with($key, Some(&args))
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// The key of each text, with its gaps.
    fn texts(language: &Language) -> BTreeMap<String, BTreeSet<String>> {
        let mut texts = BTreeMap::new();
        for (file, text) in language.files {
            if let Err((_, problems)) = FluentResource::try_new((*text).to_owned()) {
                panic!("{}/{file}.ftl: {problems:?}", language.code);
            }
            let mut key = String::new();
            for line in text.lines().filter(|l| !l.starts_with('#')) {
                if let Some((name, _)) = line.split_once(" =").filter(|_| !line.starts_with(' ')) {
                    key = name.to_owned();
                    let again = texts.insert(key.clone(), BTreeSet::new());
                    assert!(again.is_none(), "{}: {key} is there twice", language.code);
                }
                for gap in line.split('$').skip(1) {
                    let end = gap.find(|c: char| !c.is_alphanumeric() && c != '_');
                    let gaps = texts.get_mut(&key).expect("a text before its gap");
                    gaps.insert(gap[..end.unwrap_or(gap.len())].to_owned());
                }
            }
        }
        texts
    }

    #[test]
    fn every_language_is_complete() {
        let english = texts(&LANGUAGES[0]);
        for language in &LANGUAGES[1..] {
            let other = texts(language);
            for (key, gaps) in &english {
                assert_eq!(Some(gaps), other.get(key), "{}: {key}", language.code);
            }
            for key in other.keys() {
                assert!(
                    english.contains_key(key),
                    "{}: {key} is not in English",
                    language.code
                );
            }
        }
    }

    #[test]
    fn plurals_of_arabic() {
        let arabic = bundle(find("ar_EG.UTF-8").unwrap());
        let forms: BTreeSet<String> = [1, 2, 3, 11]
            .map(|count| {
                let mut args = FluentArgs::new();
                args.set("count", count);
                let text = format(&arabic, "in-minutes", Some(&args)).unwrap();
                text.replace(|c: char| c.is_ascii_digit(), "")
            })
            .into();
        assert_eq!(forms.len(), 4, "{forms:?}");
    }

    #[test]
    fn finds_the_language() {
        assert_eq!(find("ar_EG.UTF-8").unwrap().code, "ar");
        assert_eq!(find("en-GB").unwrap().code, "en");
        assert!(find("arc").is_none(), "Aramaic is not Arabic");
    }
}
