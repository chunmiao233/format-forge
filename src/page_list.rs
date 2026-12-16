use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

/// An inclusive, 1-based page interval.
///
/// Invariants:
/// - `start >= 1`
/// - `start <= end`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageRange {
    start: u64,
    end: u64,
}

impl PageRange {
    /// Returns the first page in the range.
    #[must_use]
    pub const fn start(self) -> u64 {
        self.start
    }

    /// Returns the last page in the range.
    #[must_use]
    pub const fn end(self) -> u64 {
        self.end
    }

    /// Returns the number of pages covered by this inclusive range.
    #[must_use]
    pub const fn len(self) -> u64 {
        // `start >= 1`, so `end - start + 1` never overflows `u64`.
        self.end - self.start + 1
    }

    /// Returns whether `page` is inside this inclusive range.
    #[must_use]
    pub const fn contains(self, page: u64) -> bool {
        page >= self.start && page <= self.end
    }
}

/// A syntax or validation error in a `--pages` page list.
///
/// These errors are invocation errors and map to exit code 2 / `ARGS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PageListParseError {
    /// The whole page list is empty.
    Empty,
    /// A comma-separated segment is empty.
    EmptySegment,
    /// A range is missing its start or end number.
    MissingNumber,
    /// A character other than an ASCII digit, comma, or hyphen was found.
    InvalidCharacter,
    /// A segment contains more than one range hyphen.
    InvalidRange,
    /// A numeric value is zero; pages are 1-based.
    Zero,
    /// A range has `start > end`.
    DescendingRange,
    /// A numeric value does not fit in `u64`.
    Overflow,
    /// Two selected page intervals share at least one page.
    DuplicateOrOverlap,
}

impl fmt::Display for PageListParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("page list must not be empty"),
            Self::EmptySegment => f.write_str("page list contains an empty segment"),
            Self::MissingNumber => f.write_str("page range is missing a start or end page"),
            Self::InvalidCharacter => f.write_str(
                "page list contains a character other than ASCII digits, comma, or hyphen",
            ),
            Self::InvalidRange => {
                f.write_str("a page-list segment must contain at most one range hyphen")
            }
            Self::Zero => f.write_str("page numbers start at 1; zero is not allowed"),
            Self::DescendingRange => {
                f.write_str("page range start must not be greater than its end")
            }
            Self::Overflow => f.write_str("page number exceeds the supported integer range"),
            Self::DuplicateOrOverlap => {
                f.write_str("page list contains duplicate or overlapping pages")
            }
        }
    }
}

impl std::error::Error for PageListParseError {}

/// A syntactically valid page list exceeds a document's actual page count.
///
/// This maps to the per-file `PAGE_RANGE` failure reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageRangeError {
    requested_page: u64,
    page_count: u64,
}

impl PageRangeError {
    const fn new(requested_page: u64, page_count: u64) -> Self {
        Self {
            requested_page,
            page_count,
        }
    }

    /// The largest page number requested by the page list.
    #[must_use]
    pub const fn requested_page(self) -> u64 {
        self.requested_page
    }

    /// The document page count against which validation failed.
    #[must_use]
    pub const fn page_count(self) -> u64 {
        self.page_count
    }
}

impl fmt::Display for PageRangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "requested page {} exceeds the document's {} page(s)",
            self.requested_page, self.page_count
        )
    }
}

impl std::error::Error for PageRangeError {}

/// A parsed, non-overlapping, order-preserving PDF page selection.
///
/// The original order of intervals is retained so extraction can follow the
/// list order. Intervals are never expanded during parsing or overlap checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageList {
    /// Intervals in their original list order.
    ranges: Vec<PageRange>,
    /// Disjoint intervals indexed by start page, used for overlap validation
    /// and membership checks without expanding ranges.
    occupied: BTreeMap<u64, u64>,
    /// Largest selected page number, cached for range validation.
    max_page: u64,
}

impl PageList {
    /// Parses and validates a page list such as `3,1-2,5`.
    ///
    /// The grammar is ASCII-only:
    /// - comma-separated positive integers or inclusive ascending ranges,
    /// - no empty segments, whitespace, signs, decimals, or zero,
    /// - no duplicate or overlapping page values by numeric value,
    /// - intervals remain unexpanded.
    ///
    /// The input order of ranges is preserved.
    pub fn parse(input: &str) -> Result<Self, PageListParseError> {
        if input.is_empty() {
            return Err(PageListParseError::Empty);
        }

        let mut ranges = Vec::new();
        let mut occupied = BTreeMap::new();
        let mut max_page = 0u64;

        for segment in input.split(',') {
            if segment.is_empty() {
                return Err(PageListParseError::EmptySegment);
            }

            let range = parse_segment(segment)?;

            if overlaps_existing(&occupied, range.start, range.end) {
                return Err(PageListParseError::DuplicateOrOverlap);
            }

            occupied.insert(range.start, range.end);
            max_page = max_page.max(range.end);
            ranges.push(range);
        }

        if ranges.is_empty() {
            return Err(PageListParseError::Empty);
        }

        Ok(Self {
            ranges,
            occupied,
            max_page,
        })
    }

    /// Returns intervals in the original input order.
    #[must_use]
    pub fn ranges(&self) -> &[PageRange] {
        &self.ranges
    }

    /// Returns the number of source intervals in the list.
    #[must_use]
    pub fn range_count(&self) -> usize {
        self.ranges.len()
    }

    /// Returns the largest selected page number.
    #[must_use]
    pub const fn max_page(&self) -> u64 {
        self.max_page
    }

    /// Returns whether a 1-based page number is selected.
    #[must_use]
    pub fn contains(&self, page: u64) -> bool {
        if page == 0 {
            return false;
        }

        match self.occupied.range(..=page).next_back() {
            Some((_, &end)) => end >= page,
            None => false,
        }
    }

    /// Checks that every selected page exists in a document with `page_count`
    /// pages.
    ///
    /// This compares interval endpoints and never expands huge ranges.
    pub fn validate_page_count(&self, page_count: usize) -> Result<(), PageRangeError> {
        let available = page_count_as_u64(page_count);
        if self.max_page > available {
            Err(PageRangeError::new(self.max_page, available))
        } else {
            Ok(())
        }
    }

    /// Alias for [`PageList::validate_page_count`].
    pub fn validate(&self, page_count: usize) -> Result<(), PageRangeError> {
        self.validate_page_count(page_count)
    }

    /// Returns selected page numbers in list order, preserving the order of
    /// each inclusive range.
    ///
    /// Validation against `page_count` happens before any range is expanded.
    /// Returned page numbers are 1-based.
    pub fn selected_pages(&self, page_count: usize) -> Result<Vec<usize>, PageRangeError> {
        self.validate_page_count(page_count)?;

        let available = page_count_as_u64(page_count);
        let mut selected = Vec::new();

        for range in &self.ranges {
            for page in range.start..=range.end {
                let page_index = usize::try_from(page)
                    .map_err(|_| PageRangeError::new(page, available))?;
                selected.push(page_index);
            }
        }

        Ok(selected)
    }
}

impl FromStr for PageList {
    type Err = PageListParseError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        Self::parse(input)
    }
}

fn page_count_as_u64(page_count: usize) -> u64 {
    match u64::try_from(page_count) {
        Ok(value) => value,
        // Only possible on a target whose `usize` is wider than `u64`.
        // Every representable page number then fits within the document.
        Err(_) => u64::MAX,
    }
}

fn overlaps_existing(occupied: &BTreeMap<u64, u64>, start: u64, end: u64) -> bool {
    if let Some((_, &previous_end)) = occupied.range(..=start).next_back() {
        if previous_end >= start {
            return true;
        }
    }

    if let Some((&next_start, _)) = occupied.range(start..).next() {
        if next_start <= end {
            return true;
        }
    }

    false
}

fn parse_segment(segment: &str) -> Result<PageRange, PageListParseError> {
    let bytes = segment.as_bytes();

    if bytes.is_empty() {
        return Err(PageListParseError::EmptySegment);
    }

    let mut hyphen_index = None;

    for (index, &byte) in bytes.iter().enumerate() {
        match byte {
            b'-' => {
                if hyphen_index.is_some() {
                    return Err(PageListParseError::InvalidRange);
                }
                hyphen_index = Some(index);
            }
            b'0'..=b'9' => {}
            _ => return Err(PageListParseError::InvalidCharacter),
        }
    }

    let Some(index) = hyphen_index else {
        let page = parse_positive_number(bytes)?;
        return Ok(PageRange {
            start: page,
            end: page,
        });
    };

    if index == 0 || index + 1 == bytes.len() {
        return Err(PageListParseError::MissingNumber);
    }

    let start = parse_positive_number(&bytes[..index])?;
    let end = parse_positive_number(&bytes[index + 1..])?;

    if start > end {
        return Err(PageListParseError::DescendingRange);
    }

    Ok(PageRange { start, end })
}

fn parse_positive_number(bytes: &[u8]) -> Result<u64, PageListParseError> {
    if bytes.is_empty() {
        return Err(PageListParseError::MissingNumber);
    }

    let mut value = 0u64;

    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return Err(PageListParseError::InvalidCharacter);
        }

        let digit = u64::from(byte - b'0');
        value = value
            .checked_mul(10)
            .and_then(|current| current.checked_add(digit))
            .ok_or(PageListParseError::Overflow)?;
    }

    if value == 0 {
        Err(PageListParseError::Zero)
    } else {
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_preserves_list_order() {
        let list = PageList::parse("3,1-2,5").expect("valid page list");

        assert_eq!(list.range_count(), 3);
        assert_eq!(list.ranges()[0].start(), 3);
        assert_eq!(list.ranges()[0].end(), 3);
        assert_eq!(list.ranges()[1].start(), 1);
        assert_eq!(list.ranges()[1].end(), 2);
        assert_eq!(list.ranges()[2].start(), 5);
        assert_eq!(list.ranges()[2].end(), 5);
        assert_eq!(list.max_page(), 5);

        assert!(list.contains(1));
        assert!(list.contains(2));
        assert!(list.contains(3));
        assert!(!list.contains(4));
        assert!(list.contains(5));

        assert_eq!(
            list.selected_pages(5).expect("in range"),
            vec![3, 1, 2, 5]
        );
    }

    #[test]
    fn rejects_duplicate_and_overlapping_pages_numerically() {
        assert_eq!(
            PageList::parse("1,1").unwrap_err(),
            PageListParseError::DuplicateOrOverlap
        );
        assert_eq!(
            PageList::parse("01,1").unwrap_err(),
            PageListParseError::DuplicateOrOverlap
        );
        assert_eq!(
            PageList::parse("1-3,3-4").unwrap_err(),
            PageListParseError::DuplicateOrOverlap
        );
        assert_eq!(
            PageList::parse("1-3,2").unwrap_err(),
            PageListParseError::DuplicateOrOverlap
        );
    }

    #[test]
    fn validates_huge_range_without_expanding_it() {
        let list =
            PageList::parse("1-18446744073709551615").expect("valid u64 page range");

        let error = list
            .validate_page_count(1000)
            .expect_err("range exceeds document");
        assert_eq!(error.requested_page(), u64::MAX);
        assert_eq!(error.page_count(), 1000);
    }

    #[test]
    fn rejects_invalid_syntax() {
        for input in [
            "",
            "1,",
            ",1",
            "1,,2",
            " 1",
            "1 ",
            "0",
            "3-1",
            "1.5",
            "+1",
            "1--2",
            "18446744073709551616",
        ] {
            assert!(
                PageList::parse(input).is_err(),
                "input {input:?} must be rejected"
            );
        }
    }
}
