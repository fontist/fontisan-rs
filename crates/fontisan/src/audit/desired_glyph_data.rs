//! Expected glyph contour counts from Fontspector's
//! `desired_glyph_data.json`, keyed by glyph name and by Unicode codepoint.

use std::collections::HashMap;
use std::sync::LazyLock;

const DATA_TXT: &str = include_str!("data/desired_glyph_data.txt");

pub struct DesiredGlyphData {
    by_name: HashMap<String, Vec<usize>>,
    by_unicode: HashMap<u32, Vec<usize>>,
}

impl DesiredGlyphData {
    fn parse() -> Self {
        let mut by_name = HashMap::new();
        let mut by_unicode = HashMap::new();
        for line in DATA_TXT.lines() {
            let mut parts = line.split('\t');
            let kind = parts.next().unwrap_or("");
            let key = parts.next().unwrap_or("");
            let values = parts.next().unwrap_or("");
            let mut counts: Vec<usize> = values
                .split(',')
                .filter_map(|v| v.parse::<usize>().ok())
                .collect();
            counts.sort_unstable();
            match kind {
                "n" => {
                    by_name.insert(key.to_string(), counts);
                }
                "u" => {
                    if let Ok(cp) = key.parse::<u32>() {
                        by_unicode.insert(cp, counts);
                    }
                }
                _ => {}
            }
        }
        Self {
            by_name,
            by_unicode,
        }
    }

    pub fn by_name(&self, name: &str) -> Option<&[usize]> {
        self.by_name.get(name).map(Vec::as_slice)
    }

    pub fn by_unicode(&self, codepoint: u32) -> Option<&[usize]> {
        self.by_unicode.get(&codepoint).map(Vec::as_slice)
    }
}

pub static DESIRED: LazyLock<DesiredGlyphData> = LazyLock::new(DesiredGlyphData::parse);
