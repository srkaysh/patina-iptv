//! Channel stack suggestions across playlists.
//!
//! Order per scan: case-insensitive non-empty `tvg-id`, then normalized display
//! or `tvg-name` after stripping country prefixes and quality tags. Channels
//! matched by `tvg-id` are excluded from the name pass so feeds with distinct
//! IDs and similar titles stay separate. Groups need at least two sources.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::matching::ChannelKey;
use crate::normalize::{normalize_name, strip_tag_prefix};

#[derive(Clone, Copy, Debug)]
pub struct StackCandidate<'a> {
    pub source: i64,
    pub key: &'a ChannelKey,
    pub tvg_id: Option<&'a str>,
    pub name: &'a str,
    pub tvg_name: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MatchBasis {
    TvgId,
    NormalizedName,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SuggestedMember {
    pub source: i64,
    pub key: ChannelKey,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackSuggestion {
    pub suggested_name: String,
    pub basis: MatchBasis,
    pub members: Vec<SuggestedMember>,
}

pub fn normalize_stack_key(name: &str, tvg_name: Option<&str>) -> Option<String> {
    let fold = |raw: &str| {
        let stripped = strip_tag_prefix(raw).unwrap_or(raw);
        let key = normalize_name(stripped);
        (!key.is_empty()).then_some(key)
    };
    fold(name).or_else(|| tvg_name.and_then(fold))
}

fn pick_suggested_name(members: &[SuggestedMember]) -> String {
    members
        .iter()
        .map(|m| strip_tag_prefix(&m.name).unwrap_or(&m.name).trim())
        .filter(|s| !s.is_empty())
        .min_by(|a, b| {
            a.chars()
                .count()
                .cmp(&b.chars().count())
                .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
                .then_with(|| a.cmp(b))
        })
        .map(str::to_owned)
        .unwrap_or_else(|| {
            members
                .first()
                .map(|m| m.name.trim().to_owned())
                .unwrap_or_default()
        })
}

fn collect_groups(
    buckets: BTreeMap<String, Vec<usize>>,
    basis: MatchBasis,
    unique: &[StackCandidate<'_>],
    claimed: &mut [bool],
    out: &mut Vec<StackSuggestion>,
) {
    for indices in buckets.into_values() {
        let distinct_sources: BTreeSet<i64> = indices.iter().map(|&i| unique[i].source).collect();
        if distinct_sources.len() < 2 {
            continue;
        }
        let mut members: Vec<SuggestedMember> = indices
            .into_iter()
            .map(|i| {
                claimed[i] = true;
                SuggestedMember {
                    source: unique[i].source,
                    key: unique[i].key.clone(),
                    name: unique[i].name.to_owned(),
                }
            })
            .collect();
        members.sort();
        out.push(StackSuggestion {
            suggested_name: pick_suggested_name(&members),
            basis,
            members,
        });
    }
}

/// Sorts suggestions by match basis, name, then member order.
pub fn sort_suggestions(suggestions: &mut [StackSuggestion]) {
    suggestions.sort_by(|a, b| {
        a.basis
            .cmp(&b.basis)
            .then_with(|| {
                a.suggested_name
                    .to_lowercase()
                    .cmp(&b.suggested_name.to_lowercase())
            })
            .then_with(|| a.members.cmp(&b.members))
    });
}

pub fn suggest_stacks<'a>(
    candidates: impl IntoIterator<Item = StackCandidate<'a>>,
) -> Vec<StackSuggestion> {
    let mut seen_inputs: HashSet<(i64, &str)> = HashSet::new();
    let unique: Vec<StackCandidate<'a>> = candidates
        .into_iter()
        .filter(|c| seen_inputs.insert((c.source, c.key.as_str())))
        .collect();

    let mut tvg_buckets: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, cand) in unique.iter().enumerate() {
        if let Some(id) = cand.tvg_id.map(str::trim).filter(|s| !s.is_empty()) {
            tvg_buckets.entry(id.to_lowercase()).or_default().push(idx);
        }
    }

    let mut claimed = vec![false; unique.len()];
    let mut suggestions = Vec::new();
    collect_groups(
        tvg_buckets,
        MatchBasis::TvgId,
        &unique,
        &mut claimed,
        &mut suggestions,
    );

    let mut name_buckets: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, cand) in unique.iter().enumerate() {
        if claimed[idx] {
            continue;
        }
        if let Some(key) = normalize_stack_key(cand.name, cand.tvg_name) {
            name_buckets.entry(key).or_default().push(idx);
        }
    }
    collect_groups(
        name_buckets,
        MatchBasis::NormalizedName,
        &unique,
        &mut claimed,
        &mut suggestions,
    );

    sort_suggestions(&mut suggestions);
    suggestions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(s: &str) -> ChannelKey {
        ChannelKey::from(s)
    }

    fn cand<'a>(
        source: i64,
        k: &'a ChannelKey,
        tvg_id: Option<&'a str>,
        name: &'a str,
        tvg_name: Option<&'a str>,
    ) -> StackCandidate<'a> {
        StackCandidate {
            source,
            key: k,
            tvg_id,
            name,
            tvg_name,
        }
    }

    #[test]
    fn matches_case_insensitive_tvg_id_across_sources_only() {
        let keys = [
            key("s1-ch1"),
            key("s2-ch1"),
            key("s1-dup"),
            key("s1-only-a"),
            key("s1-only-b"),
        ];
        let suggestions = suggest_stacks([
            cand(
                1,
                &keys[0],
                Some("Alpha.News.1"),
                "UK: Alpha News FHD",
                None,
            ),
            cand(2, &keys[1], Some(" alpha.news.1 "), "Alpha News", None),
            cand(1, &keys[2], Some("ALPHA.NEWS.1"), "Alpha News SD", None),
            // Same-source duplicates alone must never suggest a stack.
            cand(1, &keys[3], Some("local.only"), "Local HD", None),
            cand(1, &keys[4], Some("local.only"), "Local SD", None),
        ]);

        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].basis, MatchBasis::TvgId);
        assert_eq!(suggestions[0].suggested_name, "Alpha News");
        let ids: Vec<(i64, &str)> = suggestions[0]
            .members
            .iter()
            .map(|m| (m.source, m.key.as_str()))
            .collect();
        assert_eq!(ids, vec![(1, "s1-ch1"), (1, "s1-dup"), (2, "s2-ch1")]);
    }

    #[test]
    fn matches_normalized_names_with_country_and_quality_tags() {
        let keys = [
            key("s1-a"),
            key("s2-b"),
            key("s3-c"),
            key("s1-p1"),
            key("s2-1"),
        ];
        let suggestions = suggest_stacks([
            cand(1, &keys[0], None, "[US] Beta Sports 4K HEVC", None),
            cand(2, &keys[1], Some(""), "CA | Beta Sports HD", None),
            cand(3, &keys[2], None, "---", Some("FR - Beta Sports FHD")),
            // Keep `+1` timeshift channels distinct from non-plus channels.
            cand(1, &keys[3], None, "Gamma +1 HD", None),
            cand(2, &keys[4], None, "Gamma 1 HD", None),
        ]);

        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].basis, MatchBasis::NormalizedName);
        assert_eq!(suggestions[0].members.len(), 3);
    }

    #[test]
    fn tvg_id_match_prevents_duplicate_normalized_name_suggestion() {
        let k1 = key("s1-1");
        let k2 = key("s2-1");
        let suggestions = suggest_stacks([
            cand(1, &k1, Some("delta.hd"), "Delta TV HD", None),
            cand(2, &k2, Some("delta.hd"), "US: Delta TV 1080p", None),
        ]);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].basis, MatchBasis::TvgId);
    }
}
