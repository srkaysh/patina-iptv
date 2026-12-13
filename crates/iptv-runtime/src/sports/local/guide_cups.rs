//! Finds first-run cup programmes for followed clubs in the accepted guide.

use super::{SportsAiring, directory, is_placeholder, shifted_edition};
use crate::sports::SportsFollows;
use iptv_core::live::Identity;
use iptv_core::sports::{
    AiringKind, Interval, TeamKey,
    leagues::{LEAGUES, League},
    looks_scored,
    profile::{COMPATIBILITY_GRAMMAR, GuideGrammar},
};
use iptv_epg::Broadcast;
use std::collections::BTreeMap;

/// An unverified local guide listing outside the club's league schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuideCupAiring {
    /// The cup competition named by the guide.
    pub competition: &'static str,
    /// The competition and ordered club names, without guide commentary.
    pub title: String,
    /// The source-scoped channel, including its current lineup incarnation.
    pub channel: Identity,
    /// The channel's display name.
    pub channel_name: String,
    /// The guide programme's interval.
    pub airing: Interval,
}

#[derive(PartialEq, Eq)]
struct CupClub {
    name: String,
    key: Option<TeamKey>,
}

#[derive(Clone, Copy)]
pub(in crate::sports) struct Competition {
    pub(super) league: &'static League,
    name: &'static str,
}

impl Competition {
    pub(in crate::sports) fn find(title: &str, category: &str) -> Option<Self> {
        let grammar = &COMPATIBILITY_GRAMMAR;
        let title = directory::fold_matchup(title, grammar);
        let category = iptv_search::fold(category);
        let unmarked = directory::strip_title_markers(&title, grammar);
        let unmarked = directory::strip_leading_word(unmarked, grammar.new).unwrap_or(unmarked);
        #[cfg(feature = "test-support")]
        if directory::has_phrase(&title, "county shield") && category == "county shield" {
            let league = LEAGUES
                .iter()
                .find(|league| !league.matchup.guide_cup_competitions.is_empty())?;
            return Some(Self {
                league,
                name: "County Shield",
            });
        }
        LEAGUES
            .iter()
            .filter(|league| !league.matchup.guide_cup_competitions.is_empty())
            .filter(|league| {
                directory::excludes_competition(league.key, &title, &category, grammar)
            })
            .find_map(|league| {
                let name = league
                    .matchup
                    .guide_cup_competitions
                    .iter()
                    .copied()
                    .find(|name| {
                        let label = iptv_search::fold(name);
                        let prefix = |text: &str| {
                            text.strip_prefix(&label)
                                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
                        };
                        prefix(unmarked)
                            || unmarked.split_once(' ').is_some_and(|(head, body)| {
                                grammar.football_sports.contains(&head) && prefix(body)
                            })
                            || (directory::title_league(unmarked).is_none()
                                && directory::has_phrase(&category, &label))
                    })?;
                Some(Self { league, name })
            })
    }

    pub(in crate::sports) fn first_run(
        &self,
        title: &str,
        category: &str,
        broadcast: Broadcast,
    ) -> bool {
        let grammar = self.league.matchup.grammar;
        if has_result_words(title, grammar, true) {
            return false;
        }
        let title = directory::fold_matchup(title, grammar);
        let category = iptv_search::fold(category);
        match directory::listing_kind(&title, &category, broadcast, grammar) {
            AiringKind::FirstRun => true,
            AiringKind::Unknown => broadcast == Broadcast::New,
            _ => false,
        }
    }

    pub(super) fn collect(
        &self,
        listing: &SportsAiring,
        airing: Interval,
        follows: &SportsFollows,
        output: &mut BTreeMap<TeamKey, Vec<GuideCupAiring>>,
    ) {
        let grammar = self.league.matchup.grammar;
        let subtitle = listing.sub_title.as_deref();
        if !follows
            .teams
            .iter()
            .any(|team| team.league() == Some(self.league.key))
            || !self.first_run(&listing.title, &listing.category, listing.broadcast)
            || is_placeholder(listing)
            || subtitle.is_some_and(|text| directory::subtitle_exclusion(text, grammar).is_some())
            || shifted_edition(&listing.channel_name, grammar)
            || listing
                .station_name
                .as_deref()
                .is_some_and(|text| shifted_edition(text, grammar))
            || directory::lists_multiple_games(&listing.title, subtitle)
            || subtitle.is_some_and(|text| has_result_words(text, grammar, true))
            || listing
                .description
                .as_deref()
                .is_some_and(|text| has_result_words(text, grammar, false))
        {
            return;
        }

        let title = self.matchup(&listing.title);
        let subtitle = subtitle.and_then(|text| self.matchup(text));
        if let (Some(title), Some(subtitle)) = (&title, &subtitle)
            && title != subtitle
        {
            return;
        }
        let Some([first, second]) = title.or(subtitle) else {
            return;
        };
        let title = format!("{}: {} v {}", self.name, first.name, second.name);
        for team in [first.key, second.key].into_iter().flatten() {
            if !follows.teams.contains(&team) {
                continue;
            }
            output.entry(team).or_default().push(GuideCupAiring {
                competition: self.name,
                title: title.clone(),
                channel: Identity {
                    source: listing.channel.source.0,
                    incarnation: listing.source_incarnation.clone(),
                    channel: listing.channel.content.to_string(),
                },
                channel_name: listing.channel_name.clone(),
                airing,
            });
        }
    }

    fn matchup(&self, text: &str) -> Option<[CupClub; 2]> {
        let profile = &self.league.matchup;
        let grammar = profile.grammar;
        let mut body = text.trim();
        for prefix in [grammar.live, grammar.new]
            .into_iter()
            .chain(grammar.football_sports.iter().copied())
        {
            body = strip_prefix(body, prefix).unwrap_or(body);
        }
        if let Some(rest) = strip_prefix(body, self.name) {
            body = rest.split_once(':').map_or(rest, |(_, pair)| pair.trim());
        }
        let lower = body.to_ascii_lowercase();
        let separators = grammar
            .separators
            .iter()
            .map(|separator| (separator.text, separator.venue_order));
        let aliases = grammar.separator_folds.iter().filter_map(|&(raw, folded)| {
            let separator = grammar
                .separators
                .iter()
                .find(|separator| separator.text == folded)?;
            Some((raw, separator.venue_order))
        });
        let mut pairs = separators.chain(aliases).flat_map(|(separator, order)| {
            lower
                .match_indices(separator)
                .map(move |(at, _)| (&body[..at], &body[at + separator.len()..], order))
        });
        let (left, right, order) = pairs.next()?;
        if pairs.next().is_some() {
            return None;
        }

        let (left, right) = (self.club(left)?, self.club(right)?);
        if (left.key.is_some() && left.key == right.key)
            || iptv_search::fold(&left.name) == iptv_search::fold(&right.name)
        {
            return None;
        }

        if order.is_some_and(|order| order != profile.display_order) {
            Some([right, left])
        } else {
            Some([left, right])
        }
    }

    fn club(&self, name: &str) -> Option<CupClub> {
        let name = name.trim();
        if let Some(team) = directory::team_from_name(self.league.key, name) {
            return Some(CupClub {
                name: team.name,
                key: Some(team.key),
            });
        }
        // A cup opponent can be outside the league roster. Accept only the
        // name on its side of an explicit pair, without a score or a suffix.
        (name.chars().next().is_some_and(char::is_alphabetic)
            && name.chars().all(|ch| {
                ch.is_alphabetic()
                    || ch.is_whitespace()
                    || matches!(ch, '-' | '\'' | '’' | '.' | '&')
            }))
        .then(|| CupClub {
            name: name.split_whitespace().collect::<Vec<_>>().join(" "),
            key: None,
        })
    }
}

fn strip_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let (heading, rest) = text.split_at_checked(prefix.len())?;
    (heading.eq_ignore_ascii_case(prefix) && rest.starts_with(|ch: char| !ch.is_alphanumeric()))
        .then(|| rest.trim_start_matches(|ch: char| !ch.is_alphanumeric()))
}

fn has_result_words(text: &str, grammar: &GuideGrammar, include_verbs: bool) -> bool {
    if looks_scored(text) {
        return true;
    }
    let text = iptv_search::fold(text);
    let contains = |phrase: &&str| directory::has_phrase(&text, phrase);
    grammar.result_markers.iter().any(contains)
        || (include_verbs
            && (grammar
                .result_verbs
                .iter()
                .chain(grammar.result_outcome_phrases)
                .chain(grammar.cup_result_terms)
                .any(contains)
                || worded_score(&text, grammar)))
}

fn worded_score(text: &str, grammar: &GuideGrammar) -> bool {
    let mut words = text.split_whitespace();
    while let Some(left) = words.next() {
        if !grammar.score_number_words.contains(&left) {
            continue;
        }
        let mut tail = words.clone();
        let right = match tail.next() {
            Some(word) if word == grammar.score_joiner => tail.next(),
            word => word,
        };
        if right.is_some_and(|word| grammar.score_number_words.contains(&word)) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inspection::ChannelRef;
    use iptv_library::SourceId;
    use iptv_providers::ContentId;

    fn cup_airings(title: &str, subtitle: Option<&str>) -> Vec<GuideCupAiring> {
        let kickoff = 1_800_000_000;
        let interval = Interval::new(kickoff, kickoff + 7200).unwrap();
        let listing = SportsAiring {
            channel: ChannelRef {
                source: SourceId(1),
                content: ContentId::from_stored("generated-cup"),
            },
            source_incarnation: "generated-source".into(),
            source_name: "Generated lineup".into(),
            channel_name: "Meridian Sport 2".into(),
            station_name: Some("Meridian Sport 2".into()),
            station: None,
            station_verified: true,
            from: interval.start(),
            to: interval.end(),
            sub_title: subtitle.map(str::to_owned),
            title: title.into(),
            description: None,
            category: "FA Cup".into(),
            explicit_end: true,
            overlap_trimmed: false,
            broadcast: Broadcast::New,
            fresh_until: Some(interval.end()),
            revision: "generated-cup-revision".into(),
        };
        let competition = Competition::find(title, &listing.category).unwrap();
        let club =
            iptv_core::sports::TeamKey::fixture("espn", "soccer", competition.league.key, "991003");
        let follows = SportsFollows {
            teams: [club.clone()].into(),
            ..SportsFollows::default()
        };
        let mut output = BTreeMap::new();
        competition.collect(&listing, interval, &follows, &mut output);
        output.remove(&club).unwrap_or_default()
    }

    #[test]
    fn cup_listing_drops_reported_results() {
        let exposed: Vec<_> = [
            "FA Cup: West Halden United beat Pennyford Town",
            "FA Cup: West Halden United defeats Pennyford Town",
            "FA Cup: West Halden United win against Pennyford Town",
            "FA Cup: West Halden United won against Pennyford Town",
            "FA Cup: West Halden United lose to Pennyford Town",
            "FA Cup: West Halden United lost to Pennyford Town",
            "FA Cup: West Halden United draw with Pennyford Town",
            "FA Cup: West Halden United drew with Pennyford Town",
            "FA Cup: West Halden United knock out Pennyford Town",
            "FA Cup: West Halden United through to the next round",
            "FA Cup: West Halden United v Pennyford Town lost",
            "FA Cup: West Halden United v Pennyford Town two nil",
            "FA Cup: West Halden United v Pennyford Town two to one",
            "FA Cup: West Halden United v Pennyford Town advance on penalties",
            "FA Cup: West Halden United v Pennyford Town 2-1",
        ]
        .into_iter()
        .filter(|title| !cup_airings(title, None).is_empty())
        .collect();
        assert!(exposed.is_empty(), "cup results exposed: {exposed:?}");
    }

    #[test]
    fn cup_listing_displays_only_the_competition_and_ordered_club_names() {
        for (title, subtitle) in [
            ("Live FA Cup: Pennyford Town at West Halden", None),
            ("FA Cup: West Halden vs. Pennyford Town", None),
            ("FA Cup: West Halden v. Pennyford Town", None),
            ("FA Cup", Some("West Halden v Pennyford Town")),
        ] {
            let airings = cup_airings(title, subtitle);
            let [cup] = airings.as_slice() else {
                panic!("expected one cup airing for {title:?}: {airings:?}");
            };
            assert_eq!(cup.title, "FA Cup: West Halden United v Pennyford Town");
        }
    }
}
