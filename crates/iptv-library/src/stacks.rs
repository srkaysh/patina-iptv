//! Library helpers for channel stacks across playlists.

use iptv_epg::{ChannelKey, StackCandidate, StackSuggestion, sort_suggestions, suggest_stacks};
use iptv_providers::model::Channel;

use crate::SourceId;

/// Suggests channel stacks from loaded provider catalogs, keeping live TV and
/// radio partitioned so radio stations never stack with TV channels.
pub fn suggest_channel_stacks<'a>(
    sources: impl IntoIterator<Item = (SourceId, &'a [Channel])>,
) -> Vec<StackSuggestion> {
    let mut tv = Vec::new();
    let mut radio = Vec::new();
    for (source_id, channels) in sources {
        for ch in channels {
            let entry = (source_id, ChannelKey::from(ch.id.as_str()), ch);
            if ch.radio {
                radio.push(entry);
            } else {
                tv.push(entry);
            }
        }
    }

    let match_partition = |items: &[(SourceId, ChannelKey, &Channel)]| {
        suggest_stacks(items.iter().map(|(source_id, key, ch)| StackCandidate {
            source: source_id.0,
            key,
            tvg_id: ch.epg_id.as_deref(),
            name: &ch.name,
            tvg_name: ch.epg_name.as_deref(),
        }))
    };

    let mut suggestions = match_partition(&tv);
    suggestions.extend(match_partition(&radio));
    sort_suggestions(&mut suggestions);
    suggestions
}

#[cfg(test)]
mod tests {
    use iptv_epg::MatchBasis;
    use iptv_providers::id::ContentId;
    use iptv_providers::model::StreamLocator;

    use super::*;

    fn channel(id: &str, name: &str, epg_id: Option<&str>, radio: bool) -> Channel {
        Channel {
            id: ContentId::from_stored(id),
            provider_id: None,
            name: name.to_owned(),
            number: None,
            logo: None,
            groups: Vec::new(),
            stream: StreamLocator::Url {
                url: "https://stream.example.invalid/live".to_owned(),
                headers: Vec::new(),
                properties: Vec::new(),
            },
            epg_id: epg_id.map(str::to_owned),
            epg_name: None,
            epg_shift_minutes: None,
            catch_up: None,
            radio,
        }
    }

    #[test]
    fn suggests_tv_and_radio_stacks_separately() {
        let s1 = [
            channel("m3u:1:1", "UK: Echo News HD", Some("echo.news"), false),
            channel("m3u:1:2", "Echo FM", None, true),
        ];
        let s2 = [
            channel("xt:2:10", "Echo News", Some("ECHO.NEWS"), false),
            channel("xt:2:11", "Echo FM", None, false),
        ];

        let suggestions =
            suggest_channel_stacks([(SourceId(1), s1.as_slice()), (SourceId(2), s2.as_slice())]);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].suggested_name, "Echo News");
        assert_eq!(suggestions[0].basis, MatchBasis::TvgId);
        let ids: Vec<(i64, &str)> = suggestions[0]
            .members
            .iter()
            .map(|m| (m.source, m.key.as_str()))
            .collect();
        assert_eq!(ids, vec![(1, "m3u:1:1"), (2, "xt:2:10")]);
    }
}
