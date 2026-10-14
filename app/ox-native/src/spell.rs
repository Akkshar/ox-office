//! Spell checking through Windows' spell checker (ISpellChecker, the same engine and user
//! dictionary other Windows apps use).

use std::collections::HashMap;
use std::ops::Range;

#[cfg(windows)]
use windows::Win32::Globalization::{ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory};
#[cfg(windows)]
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
#[cfg(windows)]
use windows::core::{HSTRING, PWSTR};

pub struct Speller {
    #[cfg(windows)]
    checker: ISpellChecker,
    /// Misspelled byte ranges by paragraph text.
    cache: HashMap<String, Vec<Range<usize>>>,
}

impl Speller {
    /// A checker for `lang` (e.g. "en-US"), falling back to US English; `None` if Windows has
    /// no spell checker for either.
    #[cfg(windows)]
    pub fn new(lang: &str) -> Option<Self> {
        // SAFETY: plain COM calls on the UI thread; initialising twice is harmless (S_FALSE).
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let factory: ISpellCheckerFactory =
                CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let checker = [lang, "en-US"].iter().find_map(|l| {
                let tag = HSTRING::from(*l);
                if factory.IsSupported(&tag).ok()?.as_bool() {
                    factory.CreateSpellChecker(&tag).ok()
                } else {
                    None
                }
            })?;
            Some(Speller {
                checker,
                cache: HashMap::new(),
            })
        }
    }

    #[cfg(not(windows))]
    pub fn new(_lang: &str) -> Option<Self> {
        None
    }

    /// Byte ranges of misspelled words in `text`.
    pub fn check(&mut self, text: &str) -> Vec<Range<usize>> {
        if let Some(r) = self.cache.get(text) {
            return r.clone();
        }
        let r = self.check_uncached(text);
        if self.cache.len() > 20_000 {
            self.cache.clear();
        }
        self.cache.insert(text.to_owned(), r.clone());
        r
    }

    #[cfg(windows)]
    fn check_uncached(&self, text: &str) -> Vec<Range<usize>> {
        // Objects (pictures, deleted text, …) aren't words.
        let clean: String = text
            .chars()
            .map(|c| {
                if c == '\u{fffc}' || c.is_control() {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        // UTF-16 index -> byte offset in `text` (replacements keep each char's UTF-16 length).
        let mut byte_at = Vec::with_capacity(text.len() + 1);
        for (i, c) in text.char_indices() {
            for _ in 0..c.len_utf16() {
                byte_at.push(i);
            }
        }
        byte_at.push(text.len());
        let mut out = Vec::new();
        // SAFETY: COM calls on the thread that created the checker.
        unsafe {
            let Ok(errors) = self.checker.Check(&HSTRING::from(clean.as_str())) else {
                return out;
            };
            loop {
                let mut e = None;
                if errors.Next(&mut e).is_err() {
                    break;
                }
                let Some(e) = e else { break };
                let (Ok(start), Ok(len)) = (e.StartIndex(), e.Length()) else {
                    continue;
                };
                let (s, end) = (start as usize, (start + len) as usize);
                if let (Some(&a), Some(&b)) = (byte_at.get(s), byte_at.get(end)) {
                    out.push(a..b);
                }
            }
        }
        out
    }

    #[cfg(not(windows))]
    fn check_uncached(&self, _text: &str) -> Vec<Range<usize>> {
        Vec::new()
    }

    /// Up to `max` suggestions for `word`.
    #[cfg(windows)]
    pub fn suggest(&self, word: &str, max: usize) -> Vec<String> {
        let mut out = Vec::new();
        // SAFETY: COM calls on the creating thread; each returned string is freed once.
        unsafe {
            let Ok(list) = self.checker.Suggest(&HSTRING::from(word)) else {
                return out;
            };
            while out.len() < max {
                let mut item = [PWSTR::null()];
                let mut fetched = 0u32;
                if list.Next(&mut item, Some(&mut fetched)).is_err() || fetched == 0 {
                    break;
                }
                if let Ok(s) = item[0].to_string() {
                    out.push(s);
                }
                CoTaskMemFree(Some(item[0].0 as *const _));
            }
        }
        out
    }

    #[cfg(not(windows))]
    pub fn suggest(&self, _word: &str, _max: usize) -> Vec<String> {
        Vec::new()
    }

    /// Adds `word` to the user's dictionary.
    pub fn add(&mut self, word: &str) {
        #[cfg(windows)]
        // SAFETY: COM call on the creating thread.
        unsafe {
            let _ = self.checker.Add(&HSTRING::from(word));
        }
        self.cache.clear();
    }

    /// Ignores `word` for the rest of the session.
    pub fn ignore(&mut self, word: &str) {
        #[cfg(windows)]
        // SAFETY: COM call on the creating thread.
        unsafe {
            let _ = self.checker.Ignore(&HSTRING::from(word));
        }
        self.cache.clear();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn finds_misspellings() {
        let Some(mut s) = Speller::new("en-US") else {
            return; // no spell checker on this machine
        };
        let text = "This sentense has a mistake \u{fffc} and naïve wrds.";
        let errs = s.check(text);
        let words: Vec<&str> = errs.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(words, ["sentense", "wrds"]);
        assert!(s.suggest("sentense", 5).iter().any(|w| w == "sentence"));
    }
}
