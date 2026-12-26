//! Ordering of entries in a merged recursive directory listing.

use std::cmp::Ordering;
use text::LogicalPath;

/// Sort the files of each directory by their names, then visit each
/// subdirectory in name order. Resolve physical overrides before sorting.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct ListingPath<'a>(&'a str);

impl<'a> ListingPath<'a> {
    /// Anonymous buffers compare before named files.
    #[must_use]
    pub fn new(path: Option<&'a LogicalPath>) -> Self {
        Self(path.map_or("", LogicalPath::as_str))
    }
}

impl Ord for ListingPath<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        let (mut left, mut right) = (self.0, other.0);
        loop {
            match (left.split_once('/'), right.split_once('/')) {
                (None, None) => return left.cmp(right),
                (None, Some(_)) => return Ordering::Less,
                (Some(_), None) => return Ordering::Greater,
                (Some((a, tail_a)), Some((b, tail_b))) => match a.cmp(b) {
                    Ordering::Equal => (left, right) = (tail_a, tail_b),
                    order => return order,
                },
            }
        }
    }
}

impl PartialOrd for ListingPath<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[test]
fn files_precede_subdirectories_at_each_depth() {
    let mut paths = [
        "a/x/b.txt",
        "b/0.txt",
        "a/z.txt",
        "a/0.txt",
        "z.txt",
        "B.txt",
        "a.txt",
    ]
    .map(ListingPath);
    paths.sort();
    assert_eq!(
        paths.map(|p| p.0),
        [
            "B.txt",
            "a.txt",
            "z.txt",
            "a/0.txt",
            "a/z.txt",
            "a/x/b.txt",
            "b/0.txt"
        ]
    );
}
