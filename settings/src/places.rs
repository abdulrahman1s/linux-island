//! Places on earth: the cities of `assets/map`, which are part of the program, so that nobody is
//! told where the user looks.

use crate::i18n;
use gtk::glib::{self, NormalizeMode};
use std::{collections::HashMap, fmt, str::FromStr, sync::OnceLock};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
}

impl Place {
    /// Any longitude is fine: east of the date line comes the west again. Four digits, which are
    /// ten metres.
    pub fn new(latitude: f64, longitude: f64) -> Self {
        // No zero with a sign.
        let round = |degrees: f64| (degrees * 1e4).round() / 1e4 + 0.;
        let longitude = round((longitude + 180.).rem_euclid(360.) - 180.);
        Self {
            latitude: round(latitude.clamp(-90., 90.)),
            longitude,
        }
    }

    /// In kilometres, along the earth.
    fn distance(self, other: Self) -> f64 {
        let (a, b) = (self.latitude.to_radians(), other.latitude.to_radians());
        let turned = (self.longitude - other.longitude).to_radians();
        let half = ((a - b) / 2.).sin().powi(2) + a.cos() * b.cos() * (turned / 2.).sin().powi(2);
        2. * 6371. * half.sqrt().min(1.).asin()
    }
}

/// As the island reads it.
impl FromStr for Place {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let (latitude, longitude) = text.split_once(',').ok_or(())?;
        let number = |text: &str| text.trim().parse::<f64>().map_err(drop);
        let (latitude, longitude) = (number(latitude)?, number(longitude)?);
        if !(-90. ..=90.).contains(&latitude) || !(-180. ..=180.).contains(&longitude) {
            return Err(());
        }
        Ok(Self {
            latitude,
            longitude,
        })
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}, {}", self.latitude, self.longitude)
    }
}

#[derive(Debug)]
pub struct City {
    english: &'static str,
    /// Empty if nobody has written it down.
    arabic: &'static str,
    country: &'static str,
    pub place: Place,
    /// These names and others, as they are searched.
    keys: Vec<String>,
}

impl City {
    pub fn name(&self) -> &'static str {
        choose(self.english, self.arabic)
    }

    /// With the country.
    pub fn full_name(&self) -> String {
        let country = countries().get(self.country);
        match country.map(|(english, arabic)| choose(english, arabic)) {
            Some(country) if i18n::language().right_to_left => {
                format!("{}، {country}", self.name())
            }
            Some(country) => format!("{}, {country}", self.name()),
            None => self.name().to_owned(),
        }
    }
}

fn choose(english: &'static str, arabic: &'static str) -> &'static str {
    if i18n::language().code == "ar" && !arabic.is_empty() {
        arabic
    } else {
        english
    }
}

/// The largest one first.
pub fn cities() -> &'static [City] {
    static CITIES: OnceLock<Vec<City>> = OnceLock::new();
    CITIES.get_or_init(|| {
        let city = |line: &'static str| {
            let mut parts = line.split('\t');
            let mut next = || parts.next().expect("a whole line");
            let (english, arabic, country) = (next(), next(), next());
            let mut degrees = || next().parse().expect("a number");
            let place = Place {
                latitude: degrees(),
                longitude: degrees(),
            };
            let more = parts.next().unwrap_or_default().split(',');
            let names = [english, arabic].into_iter().chain(more);
            City {
                english,
                arabic,
                country,
                place,
                keys: names.filter(|n| !n.is_empty()).map(plain).collect(),
            }
        };
        include_str!("../../assets/map/cities.tsv")
            .lines()
            .map(city)
            .collect()
    })
}

type Countries = HashMap<&'static str, (&'static str, &'static str)>;

fn countries() -> &'static Countries {
    static COUNTRIES: OnceLock<Countries> = OnceLock::new();
    COUNTRIES.get_or_init(|| {
        let lines = include_str!("../../assets/map/countries.tsv").lines();
        let names = |line: &'static str| {
            let (code, names) = line.split_once('\t')?;
            Some((code, names.split_once('\t')?))
        };
        lines.filter_map(names).collect()
    })
}

/// What people do not type the same: capital letters, accents, hamza, the article.
fn plain(text: &str) -> String {
    let mut all = String::with_capacity(text.len());
    let ascii = text.is_ascii();
    let apart;
    let text = if ascii {
        text
    } else {
        // A letter and its mark become two.
        apart = glib::normalize(text, NormalizeMode::All);
        apart.as_str()
    };
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            '\u{300}'..='\u{36f}' | '\u{64b}'..='\u{65f}' | '\u{670}' | 'ـ' => {}
            '\'' | '’' | '‘' | 'ʼ' | '`' | 'ʻ' | 'ʿ' | 'ʾ' => {}
            '-' | ',' | '،' | '.' => all.push(' '),
            'ٱ' => all.push('ا'),
            'ى' | 'ی' => all.push('ي'),
            'ک' => all.push('ك'),
            'ة' => all.push('ه'),
            'ı' => all.push('i'),
            'ø' => all.push('o'),
            'ł' => all.push('l'),
            'đ' | 'ð' => all.push('d'),
            'ß' => all.push_str("ss"),
            'æ' => all.push_str("ae"),
            'œ' => all.push_str("oe"),
            'þ' => all.push_str("th"),
            'ə' => all.push('a'),
            c => all.push(c),
        }
    }
    let words = all.split_whitespace().map(|word| {
        let short = word.strip_prefix("ال");
        short
            .filter(|rest| rest.chars().count() > 2)
            .unwrap_or(word)
    });
    words.collect::<Vec<_>>().join(" ")
}

/// Those with this name come first, then those that begin with it, then those with a word that
/// does. The country can follow the name. In each group the largest is first.
pub fn search(text: &str, most: usize) -> Vec<&'static City> {
    let wanted = plain(text);
    if wanted.is_empty() {
        return Vec::new();
    }
    let in_country = text
        .rsplit_once([',', '،'])
        .map(|(city, country)| (plain(city), plain(country)))
        .filter(|(city, _)| !city.is_empty());
    let mut found: Vec<(u8, &City)> = cities()
        .iter()
        .filter_map(|city| {
            let whole = city.keys.iter().filter_map(|key| rank(key, &wanted)).min();
            let with_country = || {
                let (name, country) = in_country.as_ref()?;
                let (english, arabic) = countries().get(city.country)?;
                [english, arabic]
                    .iter()
                    .any(|c| plain(c).starts_with(country.as_str()))
                    .then(|| city.keys.iter().filter_map(|key| rank(key, name)).min())?
            };
            Some((whole.or_else(with_country)?, city))
        })
        .collect();
    // The order of those that are equal stays.
    found.sort_by_key(|(rank, _)| *rank);
    found.truncate(most);
    found.into_iter().map(|(_, city)| city).collect()
}

fn rank(key: &str, wanted: &str) -> Option<u8> {
    match key.strip_prefix(wanted) {
        Some("") => Some(0),
        Some(_) => Some(1),
        None => key
            .match_indices(wanted)
            .any(|(at, _)| key[..at].ends_with(' '))
            .then_some(2),
    }
}

/// Nothing far out on the sea.
pub fn nearest(place: Place) -> Option<&'static City> {
    const FAR: f64 = 150.;
    // Of a degree of latitude, which is 111 km everywhere.
    let near = |city: &&City| (city.place.latitude - place.latitude).abs() * 111. < FAR;
    cities()
        .iter()
        .filter(near)
        .map(|city| (city.place.distance(place), city))
        .filter(|(far, _)| *far < FAR)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, city)| city)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(text: &str) -> &'static str {
        search(text, 5).first().map_or("", |city| city.english)
    }

    #[test]
    fn reads_and_writes_places() {
        let giza: Place = " 30.0131 ,31.2089 ".parse().unwrap();
        assert_eq!(giza, Place::new(30.0131, 31.2089));
        assert_eq!(giza.to_string(), "30.0131, 31.2089");
        assert_eq!(
            Place::new(-33.86785, 151.20732).to_string(),
            "-33.8679, 151.2073"
        );
        assert_eq!(Place::new(-0.00001, 0.).to_string(), "0, 0");
        for wrong in ["", "30", "91, 0", "0, 181", "a, b", "NaN, 0", "30.0;31.2"] {
            assert!(wrong.parse::<Place>().is_err(), "{wrong}");
        }
        for (latitude, longitude) in [(51.5, -0.1278), (-54.8019, -68.303), (0., 180.)] {
            let place = Place::new(latitude, longitude);
            assert_eq!(place.to_string().parse(), Ok(place));
        }
    }

    #[test]
    fn goes_around_the_earth() {
        assert_eq!(Place::new(0., 190.).longitude, -170.);
        assert_eq!(Place::new(0., -541.).longitude, 179.);
        assert_eq!(Place::new(0., 391.2).longitude, 31.2);
        assert_eq!(Place::new(95., 0.).latitude, 90.);
        let (east, west) = (Place::new(0., 179.9), Place::new(0., -179.9));
        assert!((east.distance(west) - 22.2).abs() < 0.1);
    }

    #[test]
    fn finds_cities_by_any_spelling() {
        assert_eq!(first("giza"), "Giza");
        assert_eq!(first("CAIRO"), "Cairo");
        assert_eq!(first("sao paulo"), "São Paulo");
        assert_eq!(first("São Paulo"), "São Paulo");
        assert_eq!(first("krakow"), first("Kraków"));
        assert_eq!(first("new york"), "New York City");
        assert_eq!(first("york"), "York", "the whole name before a part of it");
        assert_eq!(first("mecca"), "Makkah", "by another name");
        assert_eq!(first("الجيزة"), "Giza");
        assert_eq!(first("جيزه"), "Giza");
        assert_eq!(first("القاهرة"), "Cairo");
        assert_eq!(first("أسيوط"), first("اسيوط"));
        assert_eq!(first("الإسكندرية"), "Alexandria");
        assert!(search("zzzzzz", 5).is_empty());
        assert!(search("  ", 5).is_empty());
        assert_eq!(search("a", 5).len(), 5);
    }

    #[test]
    fn the_country_can_follow() {
        let found = search("Alexandria, United States", 5);
        assert_eq!(found[0].country, "US");
        assert_eq!(search("Alexandria, eg", 5)[0].country, "EG");
        assert_eq!(search("الإسكندرية، مصر", 5)[0].country, "EG");
    }

    #[test]
    fn knows_the_nearest_city() {
        let name =
            |latitude, longitude| nearest(Place::new(latitude, longitude)).map(|city| city.english);
        assert_eq!(name(30.0131, 31.2089), Some("Giza"));
        assert_eq!(name(30.0444, 31.2357), Some("Cairo"));
        assert_eq!(name(21.4225, 39.8262), Some("Makkah"));
        assert_eq!(name(0., -140.), None, "only water");
        // Over the date line.
        assert_eq!(
            nearest(Place::new(-18.14, -179.99)).map(|c| c.country),
            None
        );
        assert_eq!(
            nearest(Place::new(-16.5, -179.9)).map(|c| c.country),
            Some("FJ")
        );
    }

    #[test]
    fn the_list_is_whole() {
        assert!(cities().len() > 20_000);
        let unknown: Vec<_> = cities()
            .iter()
            .filter(|c| !countries().contains_key(c.country))
            .collect();
        assert!(unknown.len() < 50, "{unknown:?}");
        let arabic = |c: &&City| !c.arabic.is_empty();
        let of_egypt = || cities().iter().filter(|c| c.country == "EG");
        assert!(of_egypt().filter(arabic).count() * 10 > of_egypt().count() * 8);
        assert_eq!(
            nearest(Place::new(30.01, 31.21)).unwrap().full_name(),
            "Giza, Egypt"
        );
    }
}
