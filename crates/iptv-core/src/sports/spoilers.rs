//! Recognize score-bearing text from an unstructured programme guide.

use super::profile::COMPATIBILITY_GRAMMAR;

/// Whether free-form text carries a score. Ambiguous clock and date forms are kept.
pub fn looks_scored(text: &str) -> bool {
    let end_marker = strip_result_suffix(text, COMPATIBILITY_GRAMMAR.result_end_markers);
    let result_body = end_marker.unwrap_or(text);
    named_result(result_body)
        || explicit_outcome(result_body)
        || separated_score(text, end_marker.is_some())
}

fn separated_score(text: &str, has_end_marker: bool) -> bool {
    const SEPARATORS: [char; 4] = ['-', '–', '—', ':'];
    text.char_indices()
        .filter(|&(_, separator)| SEPARATORS.contains(&separator))
        .any(|(at, separator)| {
            let (before, after) = (&text[..at], &text[at + separator.len_utf8()..]);
            let (start, end) = (before.trim_end(), after.trim_start());
            let left_len = start.bytes().rev().take_while(u8::is_ascii_digit).count();
            let right_len = end.bytes().take_while(u8::is_ascii_digit).count();
            if !(1..=3).contains(&left_len) || !(1..=3).contains(&right_len) {
                return false;
            }
            let (prefix, left) = start.split_at(start.len() - left_len);
            let (right, suffix) = end.split_at(right_len);
            // Skip both ends of a chain such as 1-2-3, but keep looking for other scores.
            if prefix
                .trim_end()
                .strip_suffix(SEPARATORS)
                .is_some_and(ends_with_number)
                || suffix
                    .trim_start()
                    .strip_prefix(SEPARATORS)
                    .is_some_and(starts_with_number)
            {
                return false;
            }
            let clock_marker = prefix
                .split_whitespace()
                .next_back()
                .is_some_and(|word| word.eq_ignore_ascii_case("at"));
            if matches!(separator, '-' | ':') && clock_marker && clock_like(left, right) {
                return false;
            }
            if prefix
                .split_once(':')
                .is_some_and(|(label, _)| result_heading(label))
            {
                return true;
            }
            if programme_number(prefix, suffix) {
                return false;
            }
            if has_end_marker || start.len() != before.len() || end.len() != after.len() {
                return true;
            }
            match separator {
                ':' => explicit_score(prefix) || !clock_like(left, right),
                '-' => !date_like(prefix, left, right),
                _ => true,
            }
        })
}

/// Whether a programme title carries a spoiler while scores are hidden.
///
/// Explicit numeric results are masked even when the snapshot has no matching team.
pub fn programme_title_looks_scored(text: &str, names_hidden_team: impl FnOnce() -> bool) -> bool {
    let grammar = &COMPATIBILITY_GRAMMAR;
    if separated_score(text, false)
        || (text
            .split_once(':')
            .is_some_and(|(cue, _)| result_heading(cue))
            && named_result(text))
    {
        return true;
    }

    let recap = strip_result_suffix(text, grammar.highlight_words)
        .or_else(|| strip_result_suffix(text, grammar.replay_words));
    if recap
        .or_else(|| strip_result_suffix(text, grammar.result_markers))
        .is_some_and(named_result)
    {
        return true;
    }

    let words: Vec<_> = recap
        .unwrap_or(text)
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let mut numbers = (0..words.len()).filter(|&i| score_number_at(&words, i));
    if numbers.nth(1).is_some()
        && grammar.result_end_markers.iter().any(|marker| {
            phrase_in(&words, marker, |before, after| {
                after.is_empty()
                    || (!before.is_empty() && score_number_at(&words, before.len() - 1))
                    || after.first().is_some_and(|word| score_number(word))
            })
        })
    {
        return true;
    }
    if grammar.programme_outcomes.iter().any(|phrase| {
        phrase_in(&words, phrase, |before, _| {
            before
                .iter()
                .any(|word| word.chars().any(char::is_alphabetic))
        })
    }) {
        return true;
    }
    (text.chars().any(char::is_numeric)
        || grammar
            .outcome_terms()
            .any(|term| phrase_in(&words, term, |_, _| true)))
        && names_hidden_team()
}

fn phrase_in(words: &[&str], phrase: &str, context: impl Fn(&[&str], &[&str]) -> bool) -> bool {
    let parts = phrase.split_ascii_whitespace();
    let len = parts.clone().count();
    words.windows(len).enumerate().any(|(i, window)| {
        window
            .iter()
            .zip(parts.clone())
            .all(|(word, part)| word.eq_ignore_ascii_case(part))
            && context(&words[..i], &words[i + len..])
    })
}

fn ends_with_number(text: &str) -> bool {
    let trimmed = text.trim_end();
    let digits = trimmed.bytes().rev().take_while(u8::is_ascii_digit).count();
    digits > 0 && !trimmed[..trimmed.len() - digits].ends_with(char::is_alphanumeric)
}

fn starts_with_number(text: &str) -> bool {
    let trimmed = text.trim_start();
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && !trimmed[digits..].starts_with(char::is_alphanumeric)
}

fn score_number(word: &str) -> bool {
    (1..=3).contains(&word.len()) && word.bytes().all(|ch| ch.is_ascii_digit())
}

fn is_programme_number_prefix(previous: &str) -> bool {
    let grammar = &COMPATIBILITY_GRAMMAR;
    matches_word(previous, grammar.programme_number_words)
        || matches_word(previous, grammar.programme_number_headings)
}

fn score_number_at(words: &[&str], index: usize) -> bool {
    score_number(words[index])
        && !index
            .checked_sub(1)
            .is_some_and(|prev| is_programme_number_prefix(words[prev]))
}

fn named_result(text: &str) -> bool {
    let grammar = &COMPATIBILITY_GRAMMAR;
    let headed = text.split_once(':').filter(|(cue, _)| result_heading(cue));
    let body = headed.map_or(text, |(_, body)| body);
    let body = strip_result_suffix(body, grammar.replay_words).unwrap_or(body);
    let mut name_seen = false;
    let mut previous = "";
    let mut scores = 0;
    for word in body.split_whitespace() {
        if headed.is_none() && matches_word(word, grammar.delimiter_words) {
            return false;
        }
        let word = word.trim_matches(|ch: char| !ch.is_alphanumeric());
        if name_seen && score_number(word) {
            if headed.is_some() || !is_programme_number_prefix(previous) {
                scores += 1;
            }
            name_seen = false;
        } else {
            name_seen |= word.chars().any(char::is_alphabetic);
        }
        previous = word;
    }
    scores >= 2 && (headed.is_some() || !name_seen)
}

fn explicit_outcome(text: &str) -> bool {
    let grammar = &COMPATIBILITY_GRAMMAR;
    if strip_result_suffix(text, grammar.result_outcome_phrases)
        .is_some_and(|name| name.chars().any(char::is_alphabetic))
    {
        return true;
    }
    let mut subject_seen = false;
    for word in text.split_whitespace() {
        let word = word.trim_matches(|ch: char| !ch.is_alphanumeric());
        if subject_seen && matches_word(word, grammar.result_verbs) {
            return true;
        }
        subject_seen |= word.chars().any(char::is_alphabetic);
    }
    false
}

fn strip_result_suffix<'a>(text: &'a str, suffixes: &[&str]) -> Option<&'a str> {
    let text = text.trim_end_matches(|ch: char| !ch.is_alphanumeric());
    suffixes.iter().find_map(|suffix| {
        let (body, ending) = text.split_at_checked(text.len().checked_sub(suffix.len())?)?;
        (ending.eq_ignore_ascii_case(suffix) && body.ends_with(|ch: char| !ch.is_alphanumeric()))
            .then_some(body)
    })
}

fn matches_word(word: &str, choices: &[&str]) -> bool {
    choices
        .iter()
        .any(|choice| word.eq_ignore_ascii_case(choice))
}

fn result_heading(label: &str) -> bool {
    matches_word(label.trim(), COMPATIBILITY_GRAMMAR.result_headings)
}

fn programme_number(prefix: &str, suffix: &str) -> bool {
    let heading = prefix.trim_matches(|ch: char| !ch.is_alphanumeric());
    let numbering = heading.split_whitespace().next_back().unwrap_or_default();
    let suffix = suffix.trim_matches(|ch: char| !ch.is_alphanumeric());
    let grammar = &COMPATIBILITY_GRAMMAR;
    let numbered = matches_word(numbering, grammar.programme_number_words)
        || matches_word(heading, grammar.programme_number_headings);
    if suffix.is_empty() {
        return numbered;
    }
    matches_word(suffix, grammar.archive_words)
        && (numbered || matches_word(heading, grammar.numbered_archive_programmes))
}

fn clock_like(left: &str, right: &str) -> bool {
    left.len() <= 2
        && left.parse::<u8>().is_ok_and(|hours| hours < 24)
        && right.len() == 2
        && right.parse::<u8>().is_ok_and(|minutes| minutes < 60)
}

fn date_like(prefix: &str, left: &str, right: &str) -> bool {
    let (Ok(a), Ok(b)) = (left.parse::<u8>(), right.parse::<u8>()) else {
        return false;
    };
    let month_day = |month, day| (1..=12).contains(&month) && (1..=31).contains(&day);
    (month_day(a, b) || month_day(b, a))
        && left.len() == 2
        && right.len() == 2
        && !explicit_score(prefix)
}

fn explicit_score(prefix: &str) -> bool {
    let cue =
        prefix.trim_end_matches(|ch: char| ch.is_ascii_whitespace() || matches!(ch, ':' | '='));
    let word = cue
        .rsplit(|ch: char| !ch.is_ascii_alphabetic())
        .next()
        .unwrap_or_default();
    result_heading(word)
}

#[cfg(test)]
mod tests {
    use super::{looks_scored, programme_title_looks_scored};

    #[test]
    fn explicit_programme_results_need_no_snapshot() {
        let exposed: Vec<_> = [
            "Thornwick United 2 v 1 Calderby Rovers (FT)",
            "Thornwick United 2 v 1 Calderby Rovers full time",
            "Thornwick United 2 v 1 (AET) Calderby Rovers",
            "Thornwick United 4 v 3 pens Calderby Rovers",
            "Thornwick United 2 v 1 Calderby Rovers Final",
            "Thornwick United 2 Calderby Rovers 1 Highlights",
            "Thornwick United 2 Calderby Rovers 1 Replay",
            "Thornwick United 2 Calderby Rovers 1 Result",
            "Thornwick United 2 v 1 Calderby Rovers (FT) Highlights",
            "Thornwick United 2 Calderby Rovers 1 (Encore)",
            "Thornwick United wins on penalties",
            "Calderby Rovers won on penalties",
            "Thornwick United after extra time — highlights",
        ]
        .into_iter()
        .filter(|title| !programme_title_looks_scored(title, || false))
        .collect();
        assert!(exposed.is_empty(), "results exposed in {exposed:?}");
    }

    const NUMBER_CHAINS: &[&str] = &[
        "1-2-3 Cooking",
        "1-2-3 Go",
        "Formula 1-2-3",
        "10-11-12",
        "12-12-2026",
        "2026-27-28",
        "1 – 2 — 3",
        "1:2:3",
    ];

    #[test]
    fn ordinary_programme_titles_stay_visible_without_a_snapshot() {
        for title in [
            "How to Draw Animals",
            "Art Class",
            "Thornwick United Preview",
            "Season 2026-27 Archive",
            "Episode 6 — 4",
            "News at 10-30",
            "Top 10 Goals of 2026",
            "Match of the Day 2",
            "Formula 1 Highlights",
            "Thornwick United v Calderby Rovers",
        ]
        .into_iter()
        .chain(NUMBER_CHAINS.iter().copied())
        {
            assert!(!programme_title_looks_scored(title, || false), "{title}");
        }
    }

    #[test]
    fn channel_names_keep_number_chains() {
        for &name in NUMBER_CHAINS {
            assert!(!looks_scored(name), "{name}");
        }
    }

    #[test]
    fn isolated_scores_survive_a_nearby_number_chain() {
        for text in [
            "2-1",
            "Northport 2-1 Lake City (FT)",
            "FT: Alderwick 2 Brackenford 1",
            "1-2-3 Sports · Northport 2-1 Lake City",
            "Northport 2-1 Lake City · 12-12-2026",
        ] {
            assert!(looks_scored(text), "{text}");
            assert!(programme_title_looks_scored(text, || false), "{text}");
        }
    }

    #[test]
    fn programme_results_use_the_hidden_teams() {
        for title in [
            "Thornwick United 2 v 1 Calderby Rovers (FT)",
            "Thornwick United 2 Calderby Rovers 1 Highlights",
            "Thornwick United wins on penalties",
            "Thornwick United 2 Calderby Rovers 1 (FT)",
            "Thornwick Utd 3 Calderby 0",
            "Highlights: Saltmarsh Town 3",
            "THORN UTD · AET · highlights",
            "Thornwick United after extra time — highlights",
            "Thornwick United v Calderby Rovers 17:30",
        ] {
            assert!(programme_result(title), "{title}");
        }
    }

    #[test]
    fn programme_titles_keep_non_results() {
        for title in [
            "How to Draw Animals",
            "Art Class",
            "Thornwick United Preview",
            "Thornwick United v Calderby Rovers",
            "Thornwick United – Calderby Rovers · Live",
            "About Thornwick United We Trust",
            "Alderwick won the cup",
            "Season 2026-27 Archive",
            "News at 10-30",
            "Episode 6 — 4",
        ] {
            assert!(!programme_result(title), "{title}");
        }
        for title in [
            "FT: Alderwick 2-1 Classics",
            "Alderwick 2–1 Classics",
            "Alderwick 2:1 Classics",
        ] {
            assert!(programme_title_looks_scored(title, || false), "{title}");
        }
    }

    fn programme_result(title: &str) -> bool {
        programme_title_looks_scored(title, || {
            let words: Vec<_> = title
                .split(|ch: char| !ch.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(str::to_ascii_lowercase)
                .collect();
            // Two snapshot games, including their short names and registry aliases.
            [
                &["thornwick", "united"][..],
                &["thornwick", "utd"],
                &["thorn", "utd"],
                &["calderby", "rovers"],
                &["calderby"],
                &["saltmarsh", "town"],
                &["thornwick", "city"],
            ]
            .into_iter()
            .any(|name| words.windows(name.len()).any(|words| words == name))
        })
    }

    #[test]
    fn archive_labels_do_not_unmask_scores() {
        let exposed: Vec<_> = [
            "FT: Alderwick 2-1 Classics",
            "Alderwick 2-1 Classics",
            "Alderwick wins series 2-1 Classics",
            "Final: Alderwick won the series 2–1 Classics",
            "Darts: 2-1 Classics: Alderwick v Brackenford",
            "Generated Football 24-17 Archive",
            "Generated Football 24-17 Replay",
            "2-1 (Replay)",
            "3-2 Delayed",
            "6:4 Rerun",
            "Generated Curling 6 — 4 RERUN",
            "Generated Curling 6:4 · (Replay)",
            "Generated Football 24–17 Repeat",
            "Generated Football 24 — 17 Encore",
            "Generated Football 24-17 Tape",
        ]
        .into_iter()
        .filter(|title| !looks_scored(title) || !programme_title_looks_scored(title, || false))
        .collect();
        assert!(exposed.is_empty(), "scores exposed in {exposed:?}");
    }

    #[test]
    fn masks_named_scores_and_explicit_outcomes() {
        let exposed: Vec<_> = [
            "Thornwick United 2 Calderby Rovers 1 (FT)",
            "Thornwick United 2 Calderby Rovers 1 FT",
            "Thornwick United 2 Calderby Rovers 1 full time",
            "Thornwick United 2 Calderby Rovers 1 final",
            "Thornwick United 2 Calderby Rovers 1 AET",
            "Thornwick United 2 Calderby Rovers 1 pens",
            "Thornwick United 2 Calderby Rovers 1",
            "Thornwick United 02:01 Calderby Rovers (FT)",
            "Thornwick United 04-03 Calderby Rovers AET",
            "Thornwick United wins on penalties",
            "Thornwick United won",
            "Thornwick United beat Calderby Rovers",
            "Thornwick United beats Calderby Rovers",
            "Thornwick United defeats Calderby Rovers",
            "Thornwick United and Calderby Rovers draw",
            "Thornwick United drew with Calderby Rovers",
            "Thornwick United on penalties",
            "Thornwick United after extra time",
            "FT: Thornwick United 2 Calderby Rovers 1",
        ]
        .into_iter()
        .filter(|title| !looks_scored(title))
        .collect();
        assert!(exposed.is_empty(), "scores exposed in {exposed:?}");
    }

    #[test]
    fn keeps_archive_programme_numbers_and_clocks() {
        for title in [
            "Darts: 6-4 Classic",
            "Snooker 6–4 Classics",
            "Generated Curling Episode 6 — 4 Archive",
            "Season 2026-27 Archive",
            "Episode 6 — 4",
            "Season 6 Episode 4",
            "News at 10-30",
            "kickoff at 18:30",
            "Thornwick United v Calderby Rovers",
            "Thornwick United – Calderby Rovers",
            "Meridian Sport 2",
            "Generated One United",
            "Generated Two City",
            "United",
            "City",
            "Final: kickoff at 18:30",
            "Final: kickoff at 18-30",
            "Season 2 Episode 3: Final Chapter",
            "20 30 Episode 4: Final Cut",
        ] {
            assert!(!looks_scored(title), "{title}");
            assert!(!programme_title_looks_scored(title, || false), "{title}");
        }
    }

    #[test]
    fn masks_scores_adjacent_to_alphanumeric_resolution_or_channel_tags() {
        for title in [
            "Northport 2-1 - 1080p",
            "CH4 - 2-1",
            "Northport 2 v 1 Lake City FT",
        ] {
            assert!(programme_title_looks_scored(title, || false), "{title}");
        }
        assert!(looks_scored("Northport 2-1 - 1080p"));
        assert!(looks_scored("CH4 - 2-1"));
        assert!(!looks_scored("1-2-3"));
        assert!(!looks_scored("2026-12-12"));
    }
}
