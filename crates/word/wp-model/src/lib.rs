//! WordprocessingML document model: stories of blocks, paragraphs with interned run properties,
//! anchors, ranges.
//!
//! M0: just enough for the parse spike. The body is a flat `Vec` here; ADR-003's `SumTree<Block>`,
//! property interning and the `Extras` round-trip data replace it in M1/M2.

/// A run of text sharing one property set. `len` is in UTF-8 bytes of the paragraph's `text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub len: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Paragraph {
    /// Tabs are `\t` and line breaks are U+000B, as in Word's own text stream.
    pub text: String,
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Default)]
pub struct Document {
    pub body: Vec<Paragraph>,
}

impl Document {
    pub fn char_count(&self) -> usize {
        self.body.iter().map(|p| p.text.chars().count()).sum()
    }

    pub fn run_count(&self) -> usize {
        self.body.iter().map(|p| p.runs.len()).sum()
    }
}
