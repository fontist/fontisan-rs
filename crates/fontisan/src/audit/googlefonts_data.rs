//! Google Fonts data lists shared by the googlefonts checks: the registered
//! OS/2 vendor IDs and the family-name compliance exceptions.

use std::collections::HashSet;
use std::sync::LazyLock;

const VENDOR_IDS_TXT: &str = include_str!("data/vendor_ids.txt");
const CAMELCASE_TXT: &str = include_str!("data/camelcased_familyname_exceptions.txt");
const ABBREVIATION_TXT: &str = include_str!("data/abbreviations_familyname_exceptions.txt");

pub static VENDOR_IDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    VENDOR_IDS_TXT
        .lines()
        .filter(|line| !line.is_empty())
        .collect()
});

fn exceptions(txt: &'static str) -> HashSet<String> {
    txt.lines()
        .filter_map(|line| line.split('#').next())
        .map(|x| x.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

pub static CAMELCASE_EXCEPTIONS: LazyLock<HashSet<String>> =
    LazyLock::new(|| exceptions(CAMELCASE_TXT));

pub static ABBREVIATION_EXCEPTIONS: LazyLock<HashSet<String>> =
    LazyLock::new(|| exceptions(ABBREVIATION_TXT));
