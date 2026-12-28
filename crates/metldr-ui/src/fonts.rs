//! The interface fonts of every Rune surface, read by its page from `chat/fonts/`: the
//! interface fonts at start, the fallbacks after the first frame, CJK and emoji only once text
//! needs them.
//!
//! Nothing is embedded in the wasm. The service worker loads the same module, so embedded fonts
//! would cost it about 33 MB it never uses.

use std::cell::OnceCell;

/// Chat and in-page frames need both Arabic faces before laying out the first draft or summary.
pub const NAMES: [&str; 9] = [
    "AlloVariable.ttf",
    "0aa834ed78bf6d07-s.ttf",
    "67957d42bae0796d-s.ttf",
    "886030b0b59bc5a7-s.ttf",
    "939c4f875ee75fbb-s.ttf",
    "bb3ef058b751a6ad-s.p.ttf",
    "f911b923c6adde36-s.ttf",
    "KFGQPCUthmanicScriptHAFS.otf",
    "UthmanTN1Ver10.otf",
];
/// Approved fallbacks, added after the first frame so a cold open neither fetches nor parses
/// them first: Allo's oblique in each weight (named into the variable face's family, so italic
/// text finds them) and Inter for the Greek, Cyrillic, Vietnamese and extended Latin Allo lacks.
pub const FALLBACKS: [&str; 16] = [
    "AlloVariable-ThinItalic.otf",
    "AlloVariable-ExtraLightItalic.otf",
    "AlloVariable-LightItalic.otf",
    "AlloVariable-Italic.otf",
    "AlloVariable-MediumItalic.otf",
    "AlloVariable-SemiBoldItalic.otf",
    "AlloVariable-BoldItalic.otf",
    "AlloVariable-ExtraBoldItalic.otf",
    "AlloVariable-BlackItalic.otf",
    "ba9851c3c22cd980-s.ttf",
    "21350d82a1f187e9-s.ttf",
    "c5fe6dc8356a8c31-s.ttf",
    "19cfc7226ec3afaa-s.ttf",
    "df0a9ae256c0569c-s.ttf",
    "8e9860b6e62d6359-s.ttf",
    "e4af272ccee01ff0-s.p.ttf",
];
/// Noto for other scripts, symbols and math, loaded only on demand.
pub const SCRIPTS: [&str; 7] = [
    "NotoSansHebrew-Regular.ttf",
    "NotoSansDevanagari-Regular.ttf",
    "NotoSansBengali-Regular.ttf",
    "NotoSansThai-Regular.ttf",
    "NotoSansSymbols-Regular.ttf",
    "NotoSansSymbols2-Regular.ttf",
    "NotoSansMath-Regular.ttf",
];
/// The CJK collection (about 19.5 MB), added only once the chat lays out CJK text.
pub const CJK: [&str; 1] = ["NotoSansCJK-Regular.ttc"];
/// The colour emoji (about 10.5 MB), added only once the chat lays out an emoji.
pub const EMOJI: [&str; 1] = ["NotoColorEmoji.ttf"];
/// Upper bound for one file. The largest approved file, the CJK collection, is about 19.5 MB.
const MAX_FONT_BYTES: usize = 24 * 1024 * 1024;

pub const FAMILIES: (&str, &str) = ("Allo Variable", "JetBrains Mono");

thread_local! {
    static RETAINED: OnceCell<&'static [&'static [u8]]> = const { OnceCell::new() };
    static RETAINED_FALLBACKS: OnceCell<&'static [&'static [u8]]> = const { OnceCell::new() };
    static RETAINED_SCRIPTS: OnceCell<&'static [&'static [u8]]> = const { OnceCell::new() };
    static RETAINED_CJK: OnceCell<&'static [&'static [u8]]> = const { OnceCell::new() };
    static RETAINED_EMOJI: OnceCell<&'static [&'static [u8]]> = const { OnceCell::new() };
}

/// A group of fonts the page adds after start, by its manifest name.
pub fn group(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "fallbacks" => Some(&FALLBACKS),
        "scripts" => Some(&SCRIPTS),
        "cjk" => Some(&CJK),
        "emoji" => Some(&EMOJI),
        _ => None,
    }
}

/// Refuses a font set before the renderer sees it: the count, each size and the signature.
pub fn validate(fonts: &[Vec<u8>], names: &[&str]) -> Result<(), String> {
    if fonts.len() != names.len() {
        return Err(format!(
            "Expected {} font files, received {}.",
            names.len(),
            fonts.len()
        ));
    }
    for (font, name) in fonts.iter().zip(names) {
        if font.is_empty() || font.len() > MAX_FONT_BYTES {
            return Err(format!("Font {name} has an unsupported size."));
        }
        if !matches!(
            font.get(..4),
            Some([0, 1, 0, 0] | b"true" | b"OTTO" | b"ttcf")
        ) {
            return Err(format!("Font {name} is not an SFNT file."));
        }
    }
    Ok(())
}

/// Keeps the interface fonts for the document's lifetime, since the renderer reads them while
/// it runs. They are leaked once; a later start in the same document reuses the first set.
pub fn retain(fonts: Vec<Vec<u8>>) -> &'static [&'static [u8]] {
    RETAINED.with(|retained| *retained.get_or_init(|| leak(fonts)))
}

/// Keeps a group added after start like [`retain`]. `None` when it was already kept, so a
/// document adds each group to the renderer once, and for a name that is no group.
pub fn retain_group(name: &str, fonts: Vec<Vec<u8>>) -> Option<&'static [&'static [u8]]> {
    let cell = match name {
        "fallbacks" => &RETAINED_FALLBACKS,
        "scripts" => &RETAINED_SCRIPTS,
        "cjk" => &RETAINED_CJK,
        "emoji" => &RETAINED_EMOJI,
        _ => return None,
    };
    cell.with(|retained| {
        let mut fresh = false;
        let kept = *retained.get_or_init(|| {
            fresh = true;
            leak(fonts)
        });
        fresh.then_some(kept)
    })
}

fn leak(fonts: Vec<Vec<u8>>) -> &'static [&'static [u8]] {
    let slices: Vec<&'static [u8]> = fonts.into_iter().map(|font| &*Vec::leak(font)).collect();
    Vec::leak(slices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_lines_keep_arabic_runs_and_latin_paragraph_order() {
        use rune::{TextStyle, text::TextSystem};
        let latin = include_bytes!("../../metldr-panel/assets/fonts/AlloVariable.ttf");
        let hafs = include_bytes!("../../metldr-panel/assets/fonts/KFGQPCUthmanicScriptHAFS.otf");
        let naskh = include_bytes!("../../metldr-panel/assets/fonts/UthmanTN1Ver10.otf");
        let mut fonts = TextSystem::new(&[latin, hafs, naskh], ("Allo", "Allo"));
        let style = TextStyle::new(15.0, 400.0);
        for word in ["ٱللَّهُ", "العَرَبِيَّة", "پِیشرفت", "ﷲ", "ﷺ", "ﻻ"] {
            let arabic = fonts.layout_rich(word, &[], style, 1.0, None);
            assert!(arabic.is_rtl());
            assert!(arabic.lines().flat_map(|line| line.runs()).all(|run| run.font_size() == 24.0), "{word}");
            for text in [format!("{word} (Q4)"), format!("Q4: {word}"), format!("{word} ١٢٬٣٤٥٫٦٧ USD {word}")] {
                let layout = fonts.layout_rich(&text, &[], style, 1.0, Some(140.0));
                assert!(!layout.is_rtl(), "{text}");
                let mut joined = false;
                for run in layout.lines().flat_map(|line| line.runs()) {
                    let part = &text[run.text_range()];
                    joined |= run.is_rtl() && part.contains(word);
                    if part.contains(word) { assert_eq!(run.font_size(), 24.0); }
                    if part.contains(['Q', 'U']) { assert_eq!(run.font_size(), 15.0); }
                    for cluster in run.visual_clusters() {
                        assert!(cluster.glyphs().all(|g| g.id != 0), "{text}");
                    }
                }
                assert!(joined, "{text}");
            }
        }
    }

    fn set(head: &[u8; 4]) -> Vec<Vec<u8>> {
        (0..NAMES.len())
            .map(|_| {
                let mut font = vec![0; 64];
                font[..4].copy_from_slice(head);
                font
            })
            .collect()
    }

    #[test]
    fn accepts_the_approved_set_and_refuses_wrong_count_or_format() {
        assert!(validate(&set(&[0, 1, 0, 0]), &NAMES).is_ok());
        assert!(validate(&set(b"ttcf"), &NAMES).is_ok());
        assert!(validate(&set(b"wOF2"), &NAMES).is_err());
        assert!(validate(&set(b"OTTO")[1..], &NAMES).is_err());
        assert!(validate(&set(b"OTTO"), &FALLBACKS).is_err());
        let mut empty = set(b"true");
        empty[3].clear();
        assert!(validate(&empty, &NAMES).is_err());
    }
}
