//! Downloadable dictionaries for the word popup: the languages offered, where each letter's
//! file lives, and the records a letter file becomes, one per word with all its senses, stored
//! many to a group.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{borrow::Cow, collections::{BTreeMap, HashMap}};

const BASE: &str =
    "https://media.githubusercontent.com/media/WhiteHades/wikitionary-dictionary-json/master/dist";

/// Each language as its code, its name and its folder in the dictionary files.
pub const LANGUAGES: [(&str, &str, &str); 22] = [
    ("en", "English", "English"),
    ("es", "Spanish", "Spanish"),
    ("fr", "French", "French"),
    ("de", "German", "German"),
    ("it", "Italian", "Italian"),
    ("pt", "Portuguese", "Portuguese"),
    ("nl", "Dutch", "Dutch"),
    ("sv", "Swedish", "Swedish"),
    ("pl", "Polish", "Polish"),
    ("ro", "Romanian", "Romanian"),
    ("cs", "Czech", "Czech"),
    ("fi", "Finnish", "Finnish"),
    ("da", "Danish", "Danish"),
    ("no", "Norwegian", "Norwegian"),
    ("nb", "Norwegian (Bokmål)", "Norwegian%20(Bokm%C3%A5l)"),
    ("nn", "Norwegian (Nynorsk)", "Norwegian%20(Nynorsk)"),
    ("id", "Indonesian", "Indonesian"),
    ("ms", "Malay", "Malay"),
    ("tr", "Turkish", "Turkish"),
    ("vi", "Vietnamese", "Vietnamese"),
    ("lt", "Lithuanian", "Lithuanian"),
    ("sk", "Slovak", "Slovak"),
];

/// A language's files come one per letter, in this order.
pub const LETTERS: &[u8; 26] = b"abcdefghijklmnopqrstuvwxyz";

/// The offered language with this code, as stored: its code is `'static`.
pub fn language(code: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|(c, ..)| *c == code)
        .map(|(c, ..)| *c)
}

/// The file of `code`'s words that start with letter number `index`.
pub fn letter_url(code: &str, index: usize) -> Option<String> {
    let (.., folder) = LANGUAGES.iter().find(|(c, ..)| *c == code)?;
    let letter = char::from(*LETTERS.get(index)?);
    Some(format!("{BASE}/{folder}/{letter}.json"))
}

/// With 512 groups per initial letter, the largest English group is about 48 KiB.
const GROUPS: u32 = 512;

/// The group that holds `word`, by its first letter and its FNV-1a hash. Stored dictionaries are
/// keyed by it, so it never changes.
pub fn group(word: &str) -> u32 {
    let first = match word.bytes().next() {
        Some(b @ b'a'..=b'z') => b - b'a',
        _ => 26,
    };
    let hash = word.bytes().fold(0x811c_9dc5, |hash: u32, b| (hash ^ u32::from(b)).wrapping_mul(0x0100_0193));
    u32::from(first) * GROUPS + hash % GROUPS
}

/// The record of `word` in its group's `json`, where each line is a record that starts with its word.
pub fn find(json: &[u8], word: &str) -> Option<Value> {
    let prefix = format!("\n{{\"word\":{},", Value::from(word));
    let line = if json.starts_with(&prefix.as_bytes()[1..]) {
        json
    } else {
        &json[memchr::memmem::find(json, prefix.as_bytes())? + 1..]
    };
    let end = memchr::memchr(b'\n', line).unwrap_or(line.len());
    serde_json::from_slice(&line[..end]).ok()
}

#[derive(Deserialize)]
struct Entry<'a> {
    #[serde(borrow)]
    word: Cow<'a, str>,
    #[serde(borrow, default)]
    pos: Cow<'a, str>,
    #[serde(borrow, default)]
    definition: Cow<'a, str>,
}

/// One word's record: its first sense, and the senses after it as `[pos, definition]`.
#[derive(Serialize)]
struct Record<'a> {
    word: Cow<'a, str>,
    pos: &'a str,
    definition: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    more: Vec<(&'a str, &'a str)>,
}

/// A letter file, `[{word, pos, definition}]` with one entry per sense, as one record per lowercase
/// word, each holding every sense in file order: a line of JSON for each, by [`group`], and how many
/// there are. None when the file is not that shape.
pub fn records(body: &[u8]) -> Option<(BTreeMap<u32, Vec<u8>>, usize)> {
    let entries: Vec<Entry> = serde_json::from_slice(body).ok()?;
    let mut index = HashMap::with_capacity(entries.len());
    let mut records: Vec<Record> = Vec::with_capacity(entries.len());
    for entry in &entries {
        if entry.definition.is_empty() {
            continue;
        }
        let word = lower(&entry.word);
        match index.get(word.as_ref()) {
            Some(&at) => {
                let record: &mut Record = &mut records[at];
                record.more.push((&entry.pos, &entry.definition));
            }
            None => {
                index.insert(word.clone(), records.len());
                records.push(Record {
                    word,
                    pos: &entry.pos,
                    definition: &entry.definition,
                    more: Vec::new(),
                });
            }
        }
    }
    drop(index);
    let mut groups: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    for record in &records {
        let json = groups.entry(group(&record.word)).or_default();
        serde_json::to_writer(&mut *json, record).ok()?;
        json.push(b'\n');
    }
    Some((groups, records.len()))
}

/// One letter file's records; a file that is not an array of entries is an error, so a download
/// stops at that letter instead of advancing past it with zero words.
pub fn letter_records(body: &[u8]) -> Result<(BTreeMap<u32, Vec<u8>>, usize), &'static str> {
    records(body).ok_or("The dictionary download stopped on a letter file that was not a word list.")
}

/// `word` as lookups key it, borrowed when it already is: most dictionary words are.
fn lower(word: &str) -> Cow<'_, str> {
    let word = word.trim();
    if word
        .bytes()
        .any(|b| b.is_ascii_uppercase() || !b.is_ascii())
    {
        Cow::Owned(word.to_lowercase())
    } else {
        Cow::Borrowed(word)
    }
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn every_sense_of_a_word_reaches_one_record() {
        let file = br#"[{"word":"a","pos":"letter","definition":"1. First."},
            {"word":"A","pos":"symbol","definition":"1. Grade."},
            {"word":"ab","pos":"noun","definition":""},
            {"word":"ab","pos":"noun","definition":"1. Muscle."}]"#;
        let (groups, count) = records(file).unwrap();
        assert_eq!(count, 2);
        // These ids are in stored dictionaries.
        assert_eq!((group("a"), group("ab"), group("été")), (300, 458, 13335));
        assert_eq!(
            find(&groups[&group("a")], "a").unwrap(),
            serde_json::json!({"word":"a","pos":"letter","definition":"1. First.","more":[["symbol","1. Grade."]]})
        );
        assert_eq!(find(&groups[&group("ab")], "ab").unwrap()["definition"], "1. Muscle.");
        assert!(find(&groups[&group("ab")], "abc").is_none());
        assert_eq!(
            letter_url("nb", 25).unwrap(),
            format!("{BASE}/Norwegian%20(Bokm%C3%A5l)/z.json")
        );
        assert!(letter_url("xx", 0).is_none() && letter_url("en", 26).is_none());
    }

    #[test]
    fn a_letter_file_must_be_a_word_list() {
        assert_eq!(letter_records(b"[]").unwrap().1, 0);
        assert!(letter_records(b"{}").is_err());
        assert!(letter_records(b"not json").is_err());
        assert_eq!(
            letter_records(br#"[{"word":"a","definition":"1. First."}]"#).unwrap().1,
            1
        );
    }
}
