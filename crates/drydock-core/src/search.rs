//! Matching what someone types against what a store title actually says.
//!
//! Titles carry marks and punctuation nobody types: `EA SPORTS FC™ 27`, `Marvel's Spider-Man` with
//! a curly apostrophe, `Pokémon`, `Yakuza: Like a Dragon`, `Ōkami`. Comparing them verbatim means a
//! search for the name on the box finds nothing at all — so both sides are reduced to the same plain
//! form before they are compared.
//!
//! The reduction is deliberately blunt:
//!
//! * letters and digits are kept, lowercased, with the common accents folded to their base letter
//!   (`é` → `e`, `ß` → `ss`); anything the table does not know keeps its own lowercase form, so a
//!   Japanese or Cyrillic title still matches itself;
//! * everything else — `™`, `®`, `:`, `-`, `'`, `,` — becomes a single space;
//! * and a second, spaceless form lets `fc27` find `FC™ 27`.
//!
//! The plain ASCII case is checked first without allocating, because that is nearly every search.

/// What the user typed, prepared once so each candidate is only compared against it.
///
/// A search runs over the whole catalogue — a quarter of a million titles — on every keystroke, so
/// nothing here allocates per candidate: the title is normalised as it is read and matched against
/// the prepared needle in one pass.
#[derive(Clone, Debug)]
pub struct SearchQuery {
    raw: String,
    /// The normalised needle and its Knuth-Morris-Pratt table, so a title can be matched from a
    /// stream of characters without ever being collected into a string.
    needle: Vec<char>,
    needle_skip: Vec<usize>,
    /// The same without spaces, so `fc27` finds `FC™ 27`.
    compact: Vec<char>,
    compact_skip: Vec<usize>,
    /// The compact needle as text, for a [`SearchIndex`].
    compact_text: String,
}

impl SearchQuery {
    #[must_use]
    pub fn new(text: &str) -> Self {
        let needle: Vec<char> = Normalized::new(text).collect();
        let compact: Vec<char> = needle.iter().copied().filter(|c| *c != ' ').collect();
        Self {
            raw: text.trim().to_lowercase(),
            needle_skip: skip_table(&needle),
            compact_skip: skip_table(&compact),
            compact_text: compact.iter().collect(),
            needle,
            compact,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.needle.is_empty() && self.raw.is_empty()
    }

    /// What was typed, trimmed and lowercased — for the callers that match an App ID or compare
    /// against a name they already hold.
    #[must_use]
    pub fn typed(&self) -> &str {
        &self.raw
    }

    /// Whether `name` is a hit. An App ID typed in full is matched by the caller, which has it.
    #[must_use]
    pub fn matches(&self, name: &str) -> bool {
        if self.is_empty() {
            return true;
        }
        // Nearly every search is plain text against a plain title, and this answers it by scanning
        // the bytes as they are.
        if contains_ignore_ascii_case(name, &self.raw) {
            return true;
        }
        if self.needle.is_empty() {
            return false;
        }
        if contains(Normalized::new(name), &self.needle, &self.needle_skip) {
            return true;
        }
        // Last chance: the user left out a space the title has, or put in one it has not.
        !self.compact.is_empty()
            && contains(
                Normalized::new(name).filter(|c| *c != ' '),
                &self.compact,
                &self.compact_skip,
            )
    }
}

/// The whole catalogue, prepared once so a search over it is a single substring search.
///
/// [`SearchQuery::matches`] normalises each title as it reads it, which is right for one title but
/// costs about 150 ms across a quarter of a million of them — far too much for every keystroke, let
/// alone every frame. Here each title is normalised once, when the catalogue arrives, and all of them
/// are laid end to end, one per line; a search is then one scan of that text for the normalised
/// needle, and a hit's line is its title. The same is kept without spaces (so `fc27` finds
/// `FC™ 27`) and for the App IDs. It finds what [`SearchQuery::matches`] (or a typed App ID) finds —
/// save for a query of nothing but marks and punctuation, which has no plain form and finds nothing.
#[derive(Clone, Debug, Default)]
pub struct SearchIndex {
    compact: Lines,
    ids: Lines,
}

/// Lines laid end to end, each ended by `\n`, with where each one starts.
#[derive(Clone, Debug, Default)]
struct Lines {
    text: String,
    starts: Vec<usize>,
}

impl Lines {
    fn with_capacity(lines: usize, bytes: usize) -> Self {
        Self {
            text: String::with_capacity(bytes),
            starts: Vec::with_capacity(lines),
        }
    }

    fn push(&mut self, line: impl Iterator<Item = char>) {
        self.starts.push(self.text.len());
        self.text.extend(line);
        self.text.push('\n');
    }

    fn push_id(&mut self, id: u32) {
        use std::fmt::Write as _;
        self.starts.push(self.text.len());
        let _ = writeln!(self.text, "{id}");
    }

    /// Marks the lines `needle` occurs in. A needle never holds a line break, so a hit never spans
    /// two lines, and once a line has a hit the scan moves straight on to the next one.
    fn mark(&self, needle: &str, found: &mut [bool]) {
        if needle.is_empty() {
            return;
        }
        let mut from = 0;
        let mut line = 0;
        while let Some(offset) = self.text[from..].find(needle) {
            let at = from + offset;
            // Hits arrive in ascending byte order, so binary search on the remaining lines.
            line += self.starts[line..]
                .partition_point(|&start| start <= at)
                .saturating_sub(1);
            found[line] = true;
            match self.starts.get(line + 1) {
                Some(next) => from = *next,
                None => break,
            }
        }
    }
}

impl SearchIndex {
    /// Indexes titles with their App IDs, in the order they will be looked up by.
    pub fn new<'a>(apps: impl IntoIterator<Item = (&'a str, u32)>) -> Self {
        let iter = apps.into_iter();
        let hint = iter.size_hint().0;
        let mut compact = Lines::with_capacity(hint, hint.saturating_mul(24));
        let mut ids = Lines::with_capacity(hint, hint.saturating_mul(8));
        for (name, app_id) in iter {
            compact.push(Normalized::new(name).filter(|c| *c != ' '));
            ids.push_id(app_id);
        }
        Self { compact, ids }
    }

    /// How many titles are indexed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.compact.starts.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The positions of the titles `query` finds by name or by App ID, in catalogue order. An empty
    /// query finds everything.
    #[must_use]
    pub fn search(&self, query: &SearchQuery) -> Vec<usize> {
        if query.is_empty() {
            return (0..self.len()).collect();
        }
        let mut found = vec![false; self.len()];
        self.compact.mark(&query.compact_text, &mut found);
        // App IDs are digits only, so anything else typed cannot be one.
        if query.raw.bytes().all(|byte| byte.is_ascii_digit()) {
            self.ids.mark(&query.raw, &mut found);
        }
        found
            .iter()
            .enumerate()
            .filter_map(|(position, hit)| hit.then_some(position))
            .collect()
    }
}

/// How far the match can restart after a mismatch (the Knuth-Morris-Pratt failure function), so a
/// title is read once, forwards, whatever the needle repeats.
fn skip_table(needle: &[char]) -> Vec<usize> {
    let mut table = vec![0; needle.len()];
    let mut prefix = 0;
    for index in 1..needle.len() {
        while prefix > 0 && needle[index] != needle[prefix] {
            prefix = table[prefix - 1];
        }
        if needle[index] == needle[prefix] {
            prefix += 1;
        }
        table[index] = prefix;
    }
    table
}

/// Whether the characters `haystack` yields contain `needle`.
fn contains(haystack: impl Iterator<Item = char>, needle: &[char], skip: &[usize]) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut matched = 0;
    for character in haystack {
        while matched > 0 && character != needle[matched] {
            matched = skip[matched - 1];
        }
        if character == needle[matched] {
            matched += 1;
            if matched == needle.len() {
                return true;
            }
        }
    }
    false
}

/// A title's characters in their plain form: letters and digits lowercased and folded, every run of
/// anything else a single space, no space at the start.
struct Normalized<'a> {
    source: std::str::Chars<'a>,
    /// Characters produced from one source character (`ß` → `ss`, an uppercase form → its lowercase).
    queued: [char; 4],
    queued_len: usize,
    queued_at: usize,
    space_pending: bool,
    emitted: bool,
}

impl<'a> Normalized<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            source: text.chars(),
            queued: [' '; 4],
            queued_len: 0,
            queued_at: 0,
            space_pending: false,
            emitted: false,
        }
    }

    fn queue(&mut self, characters: impl Iterator<Item = char>) {
        self.queued_len = 0;
        self.queued_at = 0;
        for character in characters.take(self.queued.len()) {
            self.queued[self.queued_len] = character;
            self.queued_len += 1;
        }
    }
}

impl Iterator for Normalized<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        loop {
            if self.queued_at < self.queued_len {
                let character = self.queued[self.queued_at];
                self.queued_at += 1;
                self.emitted = true;
                return Some(character);
            }
            let character = self.source.next()?;
            if let Some(folded) = fold(character) {
                self.queue(folded.chars());
            } else if character.is_alphanumeric() {
                self.queue(character.to_lowercase());
            } else {
                self.space_pending = true;
                continue;
            }
            if self.space_pending && self.emitted {
                self.space_pending = false;
                self.emitted = true;
                return Some(' ');
            }
            self.space_pending = false;
        }
    }
}

/// Lowercase, accents folded, everything that is not a letter or digit turned into one space.
/// Matching does not go through this — it reads the same characters straight off the title — but a
/// caller that wants the plain form (or a test that wants to read it) gets it here.
#[must_use]
pub fn normalize(text: &str) -> String {
    Normalized::new(text).collect()
}

/// The base letters of the accented forms that turn up in game titles. Anything not listed keeps
/// its own lowercase form, which is right for scripts that have no such base letter.
fn fold(character: char) -> Option<&'static str> {
    Some(match character {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā'
        | 'Ă' | 'Ą' => "a",
        'æ' | 'Æ' => "ae",
        'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' | 'Ç' | 'Ć' | 'Č' | 'Ĉ' | 'Ċ' => "c",
        'ď' | 'đ' | 'Ď' | 'Đ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ĕ' | 'Ė'
        | 'Ę' | 'Ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' | 'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => "g",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'į' | 'ı' | 'Ì' | 'Í' | 'Î' | 'Ï' | 'Ĩ' | 'Ī' | 'Į' | 'İ' => {
            "i"
        }
        'ł' | 'ĺ' | 'ľ' | 'Ł' | 'Ĺ' | 'Ľ' => "l",
        'ñ' | 'ń' | 'ň' | 'ņ' | 'Ñ' | 'Ń' | 'Ň' | 'Ņ' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō'
        | 'Ŏ' | 'Ő' => "o",
        'œ' | 'Œ' => "oe",
        'ŕ' | 'ř' | 'Ŕ' | 'Ř' => "r",
        'ś' | 'ş' | 'š' | 'ŝ' | 'Ś' | 'Ş' | 'Š' | 'Ŝ' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ŧ' | 'Ţ' | 'Ť' | 'Ŧ' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ũ' | 'Ū'
        | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => "u",
        'ý' | 'ÿ' | 'ŷ' | 'Ý' | 'Ÿ' | 'Ŷ' => "y",
        'ź' | 'ż' | 'ž' | 'Ź' | 'Ż' | 'Ž' => "z",
        _ => return None,
    })
}

/// `haystack.to_lowercase().contains(needle)` for an already-lowercase ASCII `needle`, without
/// building the lowercase copy. Falls out to `false` for a needle that is not plain ASCII, which
/// the normalised comparison then handles.
fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if !needle.is_ascii() {
        return false;
    }
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The titles that sent us here: every one of these was typed as it is spoken and found nothing.
    #[test]
    fn a_title_is_found_by_what_is_on_the_box() {
        let hit = |query: &str, name: &str| SearchQuery::new(query).matches(name);
        assert!(hit("ea sports fc 27", "EA SPORTS FC™ 27"));
        assert!(hit("EA Sports FC 27", "EA SPORTS FC™ 27"));
        assert!(hit("fc 27", "EA SPORTS FC™ 27"));
        assert!(
            hit("fc27", "EA SPORTS FC™ 27"),
            "the space in the title is optional"
        );
        assert!(hit("pokemon", "Pokémon™ Legends"));
        assert!(hit("marvels spider man", "Marvel's Spider-Man Remastered"));
        assert!(hit("marvel's spider-man", "Marvel's Spider-Man Remastered"));
        assert!(hit("yakuza like a dragon", "Yakuza: Like a Dragon"));
        assert!(hit("okami", "Ōkami HD"));
        assert!(hit("tom clancys", "Tom Clancy's® The Division® 2"));
        assert!(hit("witcher 3", "The Witcher® 3: Wild Hunt"));
        assert!(hit("koln", "Köln Simulator"));
    }

    #[test]
    fn a_search_still_tells_games_apart() {
        let hit = |query: &str, name: &str| SearchQuery::new(query).matches(name);
        assert!(!hit("fc 26", "EA SPORTS FC™ 27"));
        assert!(!hit("spider man", "Marvel Rivals"));
        assert!(!hit("portal", "Half-Life 2"));
        assert!(
            SearchQuery::new("  ").matches("anything"),
            "an empty search matches everything"
        );
    }

    #[test]
    fn a_repeating_query_is_matched_where_a_naive_scan_would_give_up() {
        // "aab" sits at the end of "aaab": a matcher that restarts at the beginning after a
        // mismatch walks past it. The title is read once, so the restart has to be the right one.
        assert!(SearchQuery::new("aab").matches("Aaab"));
        assert!(SearchQuery::new("ab ab c").matches("™ab ab ab c!"));
        assert!(!SearchQuery::new("aabb").matches("Aaab"));
    }

    #[test]
    fn marks_and_punctuation_become_one_space_each() {
        assert_eq!(normalize("EA SPORTS FC™ 27"), "ea sports fc 27");
        assert_eq!(normalize("Marvel's  Spider-Man"), "marvel s spider man");
        assert_eq!(normalize("  ™®©  "), "");
        assert_eq!(normalize("Pokémon"), "pokemon");
        assert_eq!(normalize("Straße 27"), "strasse 27");
        // A script with no Latin base letter keeps itself rather than vanishing.
        assert_eq!(normalize("ペルソナ5"), "ペルソナ5");
    }
}

#[cfg(test)]
mod index_tests {
    use super::*;

    const TITLES: &[(&str, u32)] = &[
        ("EA SPORTS FC™ 27", 3_405_690),
        ("Marvel's Spider-Man Remastered", 1_817_070),
        ("Yakuza: Like a Dragon", 1_235_140),
        ("Ōkami HD", 587_620),
        ("Counter-Strike 2", 730),
        ("The Witcher® 3: Wild Hunt", 292_030),
        ("Köln Simulator", 1_730),
        ("ペルソナ5", 1_687_950),
        ("Half-Life 2", 220),
    ];

    fn index() -> SearchIndex {
        SearchIndex::new(TITLES.iter().map(|(name, id)| (*name, *id)))
    }

    /// The index is only an accelerator: for every query it must find the titles the per-title
    /// match finds, no more and no fewer, in catalogue order.
    #[test]
    fn the_index_finds_what_the_per_title_match_finds() {
        let index = index();
        for typed in [
            "fc 27",
            "fc27",
            "ea sports fc 27",
            "spider man",
            "marvels",
            "yakuza like",
            "okami",
            "strike",
            "witcher 3",
            "koln",
            "ペルソナ",
            "2",
            "e",
            "730",
            "17",
            "zzz",
            "half life 2",
        ] {
            let query = SearchQuery::new(typed);
            let expected: Vec<usize> = TITLES
                .iter()
                .enumerate()
                .filter(|(_, (name, id))| query.matches(name) || id.to_string().contains(query.typed()))
                .map(|(position, _)| position)
                .collect();
            assert_eq!(index.search(&query), expected, "query {typed:?}");
        }
    }

    #[test]
    fn an_app_id_is_found_and_an_empty_query_finds_everything() {
        let index = index();
        // 730 is Counter-Strike 2's ID and part of Köln Simulator's (1730).
        assert_eq!(index.search(&SearchQuery::new("730")), vec![4, 6]);
        assert_eq!(index.search(&SearchQuery::new("  ")).len(), TITLES.len());
        assert_eq!(index.len(), TITLES.len());
        assert!(SearchIndex::default().search(&SearchQuery::new("a")).is_empty());
    }

    #[test]
    fn binary_search_marks_correct_lines_across_large_index() {
        let count = 2000usize;
        let items: Vec<(String, u32)> = (0..count)
            .map(|i| (format!("Sample Title Number {i}"), 100_000 + i as u32))
            .collect();
        let index = SearchIndex::new(items.iter().map(|(s, id)| (s.as_str(), *id)));
        assert_eq!(index.search(&SearchQuery::new("number1999")), vec![1999]);
        assert_eq!(index.search(&SearchQuery::new("100500")), vec![500]);
        assert_eq!(index.search(&SearchQuery::new("number 0")), vec![0]);
    }
}
