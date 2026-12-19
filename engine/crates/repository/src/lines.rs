//! Line numbers and byte offsets in a text. A line ends after each `\n`, so a file's last line may lack one.

use hypertrial_contracts::LineRange;

/// The byte offset at which each line starts, for one text.
pub(crate) struct LineIndex {
    /// Start offsets of lines, in order. The first is always 0.
    starts: Vec<usize>,
    /// Byte length of the text.
    len: usize,
}

impl LineIndex {
    /// Indexes `text`.
    pub(crate) fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(index, _)| index + 1));
        Self {
            starts,
            len: text.len(),
        }
    }

    /// The number of lines, as `str::split_inclusive('\n')` counts them. Empty text has none.
    pub(crate) fn line_count(&self) -> u32 {
        if self.len == 0 {
            return 0;
        }
        let count = self.starts.len();
        let counted = if self.starts.last() == Some(&self.len) {
            count - 1
        } else {
            count
        };
        u32::try_from(counted).unwrap_or(u32::MAX)
    }

    /// The 1-based line containing byte `offset`. An offset past the end gives the last line.
    pub(crate) fn line_of(&self, offset: usize) -> u32 {
        let index = self.starts.partition_point(|&start| start <= offset);
        u32::try_from(index.max(1)).unwrap_or(u32::MAX)
    }

    /// The byte range covering `lines`, including each line's terminator. `None` when the range is outside the
    /// text.
    pub(crate) fn byte_range(&self, lines: LineRange) -> Option<(usize, usize)> {
        let count = self.line_count();
        if count == 0 || lines.end() > count {
            return None;
        }
        let first = usize::try_from(lines.start()).ok()? - 1;
        let after = usize::try_from(lines.end()).ok()?;
        let start = *self.starts.get(first)?;
        let end = self.starts.get(after).copied().unwrap_or(self.len);
        Some((start, end))
    }
}
