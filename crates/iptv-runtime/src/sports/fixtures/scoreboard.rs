//! Bounded scoreboard and team-directory normalization and transport.
#[cfg(any(test, feature = "test-support"))]
use super::FixtureProvider;
use super::{
    FixtureBatch, FixtureCoverage, FixtureError, FixtureRecord, FixtureWindow, LogoCandidate,
    MAX_BODY, MAX_RECORDS, Role, relevant,
};
#[cfg(any(test, feature = "test-support"))]
use crate::network::NetFuture;
use crate::network::{Client, Network, NetworkConfig};
use chrono::{DateTime, Days, NaiveDateTime, Utc};
use iptv_core::sports::leagues::{EventShape, League, league};
use iptv_core::sports::{
    BroadcastOffer, Event, EventKey, EventStatus, FixtureRef, Interval, Matchup, Team, TeamKey,
};
use iptv_import::{CancelToken, Fetch};
use iptv_providers::{HttpRequest, HttpResponse, content_url};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

#[cfg(all(test, feature = "native"))]
mod roster_tests;

#[cfg(any(test, feature = "test-support"))]
const GENERATED_PROVIDER: &str = "generated-scoreboard";
const MAX_LABEL_BYTES: usize = 120;

#[derive(Clone, Copy)]
struct Namespace<'a> {
    league: &'a League,
    provider: &'a str,
}

impl Namespace<'_> {
    fn sport(self) -> &'static str {
        self.league.espn.map_or(self.league.key, |espn| espn.sport)
    }
}

/// A generated scoreboard reader. It cannot address a real fixture endpoint.
#[cfg(any(test, feature = "test-support"))]
pub struct ScoreboardMock {
    origin: String,
    client: Client,
}

#[cfg(any(test, feature = "test-support"))]
impl std::fmt::Debug for ScoreboardMock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScoreboardMock")
            .finish_non_exhaustive()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ScoreboardMock {
    /// Opens a dedicated, uncredentialed client to an explicitly local test server.
    pub fn new(network: &dyn Network, origin: &str) -> Result<Self, FixtureError> {
        let origin = origin.trim_end_matches('/');
        let authority = origin
            .strip_prefix("http://")
            .ok_or(FixtureError::Unsupported)?;
        if authority.contains(['/', '#', '?', '@'])
            || content_url::LoopbackOrigin::picked_playlist(origin).is_none()
        {
            return Err(FixtureError::Unsupported);
        }
        let client = fixture_client(network, "Patina-Fixture-Evaluation", true, MAX_BODY)?;
        Ok(Self {
            origin: origin.to_owned(),
            client,
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
impl FixtureProvider for ScoreboardMock {
    fn leagues(&self) -> Vec<iptv_core::sports::LeagueKey> {
        vec![iptv_core::sports::LeagueKey("nba".into())]
    }

    fn supports(&self, league: &iptv_core::sports::LeagueKey) -> bool {
        iptv_core::sports::leagues::league(&league.0).is_some_and(|league| league.espn.is_some())
    }

    fn fixtures(
        &self,
        window: FixtureWindow,
        cancel: CancelToken,
    ) -> NetFuture<'_, Result<FixtureBatch, FixtureError>> {
        Box::pin(async move {
            if cancel.is_canceled() {
                return Err(FixtureError::Canceled);
            }
            let config = league(&window.league().0)
                .and_then(|league| league.espn)
                .ok_or(FixtureError::Unsupported)?;
            let dates = date_bounds(&window)?;
            let url = format!(
                "{}/apis/site/v2/sports/{}/{}/scoreboard?dates={}-{}&limit={MAX_RECORDS}",
                self.origin,
                config.sport,
                config.league,
                dates.0.format("%Y%m%d"),
                dates.1.format("%Y%m%d"),
            );
            let body = successful(fetch(&self.client, url, &cancel).await?)?.body;
            parse_scoreboard(&body, &window)
        })
    }
}

pub(super) fn fixture_client(
    network: &dyn Network,
    user_agent: &str,
    #[cfg_attr(not(debug_assertions), allow(unused_variables))] local: bool,
    max_body: usize,
) -> Result<Client, FixtureError> {
    let config = NetworkConfig {
        user_agent: user_agent.into(),
        request_timeout: Duration::from_secs(3),
        read_timeout: Duration::from_secs(2),
        max_redirects: 0,
        max_streamed_bytes: max_body as u64,
        max_buffered_bytes: max_body,
        allow_files: false,
        #[cfg(debug_assertions)]
        allow_private_fixture: local,
    };
    network.client(&config).map_err(|_| FixtureError::Transport)
}

pub(super) fn date_bounds(
    window: &FixtureWindow,
) -> Result<(chrono::NaiveDate, chrono::NaiveDate), FixtureError> {
    // The site groups schedules by U.S. date. Include neighboring dates to
    // cover UTC offsets and games that started shortly before the window.
    let from = DateTime::<Utc>::from_timestamp(window.interval().start(), 0)
        .and_then(|time| time.date_naive().checked_sub_days(Days::new(1)))
        .ok_or(FixtureError::InvalidResponse)?;
    let to = DateTime::<Utc>::from_timestamp(window.interval().end().saturating_sub(1), 0)
        .and_then(|time| time.date_naive().checked_add_days(Days::new(1)))
        .ok_or(FixtureError::InvalidResponse)?;
    Ok((from, to))
}

pub(super) async fn fetch(
    client: &Client,
    url: String,
    cancel: &CancelToken,
) -> Result<HttpResponse, FixtureError> {
    if cancel.is_canceled() {
        return Err(FixtureError::Canceled);
    }
    let request = HttpRequest::get(url).with_header("Accept", "application/json");
    let response = client.fetch(request).await.map_err(|error| {
        if error.kind == iptv_import::FetchErrorKind::TooLarge {
            FixtureError::LimitExceeded
        } else {
            FixtureError::Transport
        }
    })?;
    if cancel.is_canceled() {
        return Err(FixtureError::Canceled);
    }
    Ok(response)
}

pub(super) fn successful(response: HttpResponse) -> Result<HttpResponse, FixtureError> {
    match response.status {
        200..=299 => Ok(response),
        401 | 403 => Err(FixtureError::Unsupported),
        429 | 503 if response.retry_after().is_some() || response.status == 429 => {
            let seconds = retry_after(response.retry_after(), crate::time::now_unix());
            Err(FixtureError::RateLimited(Duration::from_secs(seconds)))
        }
        _ => Err(FixtureError::Transport),
    }
}

fn retry_after(value: Option<&str>, now: i64) -> u64 {
    value
        .and_then(|value| {
            value.trim().parse::<u64>().ok().or_else(|| {
                let deadline = DateTime::parse_from_rfc2822(value.trim()).ok()?.timestamp();
                Some(deadline.saturating_sub(now).max(0) as u64)
            })
        })
        .unwrap_or(60)
}

fn document(bytes: &[u8], max_body: usize) -> Result<Value, FixtureError> {
    if bytes.len() > max_body {
        return Err(FixtureError::LimitExceeded);
    }
    serde_json::from_slice(bytes).map_err(|_| FixtureError::InvalidResponse)
}

/// Normalizes one generated scoreboard without trusting envelope success or an empty list.
/// Completeness requires an explicit test-server coverage witness; an undocumented upstream
/// has no authority to assert that this response includes all schedule pages.
#[cfg(any(test, feature = "test-support"))]
pub fn parse_scoreboard(
    bytes: &[u8],
    window: &FixtureWindow,
) -> Result<FixtureBatch, FixtureError> {
    parse_scoreboard_for(bytes, window, GENERATED_PROVIDER, true)
}

pub(in crate::sports) fn parse_scoreboard_for(
    bytes: &[u8],
    window: &FixtureWindow,
    provider: &str,
    trust_coverage_witness: bool,
) -> Result<FixtureBatch, FixtureError> {
    let namespace = Namespace {
        league: league(&window.league().0).ok_or(FixtureError::Unsupported)?,
        provider,
    };
    let max_body = namespace
        .league
        .espn
        .map_or(MAX_BODY, |endpoint| endpoint.scoreboard_body_bytes);
    let json = document(bytes, max_body)?;
    let rows = json["events"]
        .as_array()
        .ok_or(FixtureError::InvalidResponse)?;
    if rows.len() > MAX_RECORDS {
        return Err(FixtureError::LimitExceeded);
    }
    let mut unique = BTreeMap::new();
    let mut complete = trust_coverage_witness && certified(&json["coverage"], window, rows.len());
    let mut conflicts = BTreeSet::new();
    for row in rows {
        let Some(event_id) = identifier(&row["id"]) else {
            complete = false;
            continue;
        };
        let competitions = row["competitions"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let competitions =
            if competitions.is_empty() && namespace.league.shape != EventShape::TeamMatch {
                std::slice::from_ref(row)
            } else {
                competitions
            };
        if competitions.is_empty() || competitions.len() > 8 {
            complete = false;
            continue;
        }
        for value in competitions {
            let Some(record) = normalize(event_id, row, value, window, namespace) else {
                complete = false;
                continue;
            };
            let identity = record.identity.clone();
            if let Some(old) = unique.insert(identity.clone(), record.clone())
                && old != record
            {
                conflicts.insert(identity);
                complete = false;
            }
            if unique.len() > MAX_RECORDS {
                return Err(FixtureError::LimitExceeded);
            }
        }
    }
    for key in conflicts {
        unique.remove(&key);
    }
    Ok(FixtureBatch {
        records: unique
            .into_values()
            .filter(|record| relevant(record, window))
            .collect(),
        coverage: if complete {
            FixtureCoverage::Complete
        } else {
            FixtureCoverage::Partial
        },
    })
}

fn certified(value: &Value, scope: &FixtureWindow, count: usize) -> bool {
    value["complete"].as_bool() == Some(true)
        && value.get("nextPage").is_some_and(Value::is_null)
        && value["totalEvents"].as_u64() == Some(count as u64)
        && count < MAX_RECORDS
        && timestamp(&value["from"]).is_some_and(|from| from <= scope.interval().start())
        && timestamp(&value["to"]).is_some_and(|to| to >= scope.interval().end())
}

fn normalize(
    id: &str,
    row: &Value,
    competition: &Value,
    scope: &FixtureWindow,
    namespace: Namespace<'_>,
) -> Option<FixtureRecord> {
    let competition_id = identifier(&competition["id"])?;
    let team_match = namespace.league.shape == EventShape::TeamMatch;
    let kind = &competition.get("status").unwrap_or(&row["status"])["type"];
    let status = status(kind);
    let explicit_tbd = competition["dateValid"].as_bool() == Some(false)
        || kind["name"].as_str() == Some("STATUS_TBD");
    let interval = if explicit_tbd {
        None
    } else {
        let start = kickoff(&competition["date"]).or_else(|| kickoff(&row["date"]))?;
        let end = start.checked_add(namespace.league.typical_minutes * 60)?;
        Some(Interval::new(start, end)?)
    };
    let completed_at = interval
        .filter(|_| status == EventStatus::Final)
        .and_then(|game| {
            kickoff(&competition["completedAt"])
                .or_else(|| kickoff(&competition["endDate"]))
                .or_else(|| kickoff(&row["endDate"]))
                .filter(|end| *end > game.start())
        });
    let (mut participants, event_label) = if team_match {
        let [first, second] = competition["competitors"].as_array()?.as_slice() else {
            return None;
        };
        let participants = [
            participant(first, namespace)?,
            participant(second, namespace)?,
        ];
        if participants[0].team.key == participants[1].team.key {
            return None;
        }
        (Vec::from(participants), None)
    } else {
        (
            Vec::new(),
            Some(non_team_label(row, competition, namespace.league.shape)?),
        )
    };
    let neutral = competition["neutralSite"].as_bool() == Some(true);
    let order = namespace.league.matchup.display_order;
    if let [first, second] = participants.as_slice()
        && Matchup::reverse_for_display(
            order,
            [&first.team.key, &second.team.key],
            // Keep administrative away-first slots for the existing profiles.
            if neutral && order == iptv_core::sports::profile::MatchupOrder::HomeFirst {
                [Role::Neutral; 2]
            } else {
                [first.role, second.role]
            },
        )
    {
        participants.swap(0, 1);
    }
    let scores = match participants.as_slice() {
        [first, second] if matches!(status, EventStatus::Live | EventStatus::Final) => first
            .score
            .zip(second.score)
            .map(|(first, second)| [first, second]),
        _ => None,
    };
    let reference = FixtureRef {
        provider: namespace.provider.into(),
        sport: namespace.sport().into(),
        league: scope.league().0.clone(),
        event: format!("{id}:{competition_id}"),
    };
    let key = EventKey(crate::inspection::sports_observation_key([
        reference.provider.as_str(),
        reference.sport.as_str(),
        reference.league.as_str(),
        reference.event.as_str(),
    ]));
    let season = row["season"]["year"]
        .as_u64()
        .filter(|year| (1900..=2200).contains(year))
        .map(|year| year.to_string());
    let roles = participants
        .iter()
        .map(|participant| {
            if neutral {
                Role::Neutral
            } else {
                participant.role
            }
        })
        .collect();
    let logos = participants
        .iter()
        .flat_map(|participant| participant.logos.iter().cloned())
        .collect();
    let matchup_names = participants
        .iter()
        .map(|participant| participant.names.clone())
        .collect();
    let matchup_abbreviations = participants
        .iter()
        .map(|participant| participant.abbreviation.iter().cloned().collect())
        .collect();
    let participants = participants
        .into_iter()
        .map(|participant| participant.team)
        .collect();
    Some(FixtureRecord {
        identity: reference,
        event: Event {
            key,
            league: scope.league().clone(),
            participants,
            interval,
            status,
            scores,
        },
        matchup_names,
        matchup_abbreviations,
        event_label,
        roles,
        season,
        edition: label(&row["season"]["slug"]).map(str::to_owned),
        broadcasts: broadcasts(competition),
        logos,
        directory_logos: Vec::new(),
        completed_at,
    })
}

fn non_team_label(row: &Value, competition: &Value, shape: EventShape) -> Option<String> {
    if let Some(name) = label(&competition["name"]).or_else(|| label(&competition["shortName"])) {
        return Some(name.to_owned());
    }
    if shape == EventShape::Draw
        && let Some(entries) = competition["competitors"].as_array()
    {
        let athlete = |entry: &Value| {
            label(&entry["athlete"]["displayName"])
                .or_else(|| label(&entry["athlete"]["shortName"]))
                .map(str::to_owned)
        };
        let matchup = match entries.as_slice() {
            [entry] => athlete(entry),
            [first, second] => athlete(first)
                .zip(athlete(second))
                .map(|(first, second)| format!("{first} vs {second}")),
            _ => None,
        };
        if let Some(matchup) = matchup
            && matchup.len() <= 160
        {
            return Some(matchup);
        }
    }
    label(&row["name"])
        .or_else(|| label(&row["shortName"]))
        .map(str::to_owned)
}

fn broadcasts(competition: &Value) -> Vec<BroadcastOffer> {
    let mut offers = Vec::new();
    if let Some(rows) = competition["geoBroadcasts"].as_array() {
        for broadcast in rows.iter().take(12) {
            let Some(network) = label(&broadcast["media"]["shortName"]) else {
                continue;
            };
            offers.push(BroadcastOffer {
                network: network.to_owned(),
                affiliate: label(&broadcast["media"]["affiliate"]).map(str::to_owned),
                language: label(&broadcast["lang"]).map(str::to_owned),
                region: label(&broadcast["market"]["type"]).map(str::to_owned),
            });
        }
    }
    if let Some(rows) = competition["broadcasts"].as_array() {
        for names in rows
            .iter()
            .take(8)
            .filter_map(|row| row["names"].as_array())
        {
            for network in names.iter().take(8).filter_map(label) {
                if !offers.iter().any(|offer| offer.network == network) && offers.len() < 16 {
                    offers.push(BroadcastOffer {
                        network: network.to_owned(),
                        affiliate: None,
                        language: None,
                        region: None,
                    });
                }
            }
        }
    }
    offers
}

/// A provider-scoped directory entry. Names alone never rewrite a canonical local follow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderTeam {
    /// Provider-scoped discovery identity and safe display text.
    pub team: Team,
    pub(super) names: Vec<String>,
    pub(super) abbreviation: Option<String>,
    /// Candidate marks needing their own rights and network policy.
    pub logos: Vec<LogoCandidate>,
}

/// Normalizes a generated team directory, rejecting overlong and contradictory entries.
#[cfg(any(test, feature = "test-support"))]
pub fn parse_teams(bytes: &[u8]) -> Result<Vec<ProviderTeam>, FixtureError> {
    parse_teams_for(
        bytes,
        GENERATED_PROVIDER,
        league("nba").expect("built-in NBA league"),
    )
}

pub(super) fn parse_teams_for(
    bytes: &[u8],
    provider: &str,
    league: &League,
) -> Result<Vec<ProviderTeam>, FixtureError> {
    let namespace = Namespace { league, provider };
    let json = document(bytes, MAX_BODY)?;
    let rows = json["sports"][0]["leagues"][0]["teams"]
        .as_array()
        .ok_or(FixtureError::InvalidResponse)?;
    if rows.len() > MAX_RECORDS {
        return Err(FixtureError::LimitExceeded);
    }
    let mut teams = BTreeMap::new();
    for row in rows {
        let team = provider_team(&row["team"], namespace).ok_or(FixtureError::InvalidResponse)?;
        if let Some(previous) = teams.insert(team.team.key.clone(), team.clone())
            && previous != team
        {
            return Err(FixtureError::InvalidResponse);
        }
    }
    Ok(teams.into_values().collect())
}

struct Participant {
    team: Team,
    names: Vec<String>,
    abbreviation: Option<String>,
    logos: Vec<LogoCandidate>,
    role: Role,
    score: Option<u16>,
}

fn participant(value: &Value, namespace: Namespace<'_>) -> Option<Participant> {
    let provider = provider_team(&value["team"], namespace)?;
    let score = value["score"]
        .as_u64()
        .and_then(|score| u16::try_from(score).ok())
        .or_else(|| value["score"].as_str()?.parse().ok());
    let role = match value["homeAway"].as_str() {
        Some("home") => Role::Home,
        Some("away") => Role::Away,
        _ => Role::Unspecified,
    };
    Some(Participant {
        team: provider.team,
        names: provider.names,
        abbreviation: provider.abbreviation,
        logos: provider.logos,
        role,
        score,
    })
}

fn provider_team(value: &Value, namespace: Namespace<'_>) -> Option<ProviderTeam> {
    let id = identifier(&value["id"])?;
    let short = label(&value["shortDisplayName"]);
    let name = label(&value["displayName"]).or(short)?;
    #[cfg(feature = "native")]
    let canonical = (namespace.provider == super::espn::PROVIDER)
        .then(|| super::super::directory::provider_team_from_names(namespace.league, name, short))
        .flatten();
    #[cfg(not(feature = "native"))]
    let canonical: Option<Team> = None;
    let key = canonical
        .as_ref()
        .map(|team| team.key.clone())
        .unwrap_or_else(|| {
            TeamKey::fixture(
                namespace.provider,
                namespace.sport(),
                namespace.league.key,
                id,
            )
        });
    let marks = value["logos"]
        .as_array()
        .into_iter()
        .flatten()
        .take(8)
        .filter_map(|logo| {
            artwork(
                &key,
                &logo["href"],
                logo["rel"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .find(|rel| matches!(*rel, "dark" | "light")),
            )
        });
    let logos = artwork(&key, &value["logo"], None)
        .into_iter()
        .chain(marks)
        .collect();
    let abbreviation = label(&value["abbreviation"]).filter(|text| text.chars().count() <= 5);
    let initials = abbreviation.map(str::to_owned).unwrap_or_else(|| {
        name.split_whitespace()
            .filter_map(|part| part.chars().next())
            .take(3)
            .flat_map(char::to_uppercase)
            .collect()
    });
    let mut names = ["displayName", "shortDisplayName", "location", "name"]
        .iter()
        .filter_map(|field| label(&value[*field]))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if let Some((place, mascot)) = label(&value["location"]).zip(label(&value["name"]))
        && place != mascot
    {
        let display = format!("{place} {mascot}");
        if display.len() <= MAX_LABEL_BYTES {
            names.push(display);
        }
    }
    names.sort_unstable();
    names.dedup();
    Some(ProviderTeam {
        names,
        abbreviation: abbreviation.map(str::to_owned),
        team: canonical.map_or(
            Team {
                key,
                name: name.to_owned(),
                initials,
                short_name: short.filter(|short| *short != name).map(str::to_owned),
            },
            |mut team| {
                if team.short_name.is_none() {
                    team.short_name = short.filter(|short| *short != name).map(str::to_owned);
                }
                team
            },
        ),
        logos,
    })
}

fn artwork(team: &TeamKey, value: &Value, variant: Option<&str>) -> Option<LogoCandidate> {
    let href = value.as_str()?;
    if href.len() > 512
        || !href.starts_with("https://")
        || href.contains(['#', '?'])
        || content_url::validate_uncredentialed_http(href).is_err()
        || content_url::validate(href).is_err()
    {
        return None;
    }
    Some(LogoCandidate {
        team: team.clone(),
        href: href.to_owned(),
        variant: variant.map(str::to_owned),
    })
}

fn status(kind: &Value) -> EventStatus {
    match kind["name"].as_str() {
        Some("STATUS_POSTPONED") => EventStatus::Postponed,
        Some("STATUS_CANCELED" | "STATUS_ABANDONED") => EventStatus::Canceled,
        Some("STATUS_TBD") => EventStatus::Unknown,
        _ => match kind["state"].as_str() {
            Some("pre") => EventStatus::Scheduled,
            Some("in") => EventStatus::Live,
            Some("post") if kind["completed"].as_bool() == Some(true) => EventStatus::Final,
            _ => EventStatus::Unknown,
        },
    }
}

fn label(value: &Value) -> Option<&str> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.len() <= MAX_LABEL_BYTES && !text.chars().any(char::is_control))
        .then_some(text)
}

fn identifier(value: &Value) -> Option<&str> {
    let text = value.as_str()?;
    (!text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)))
    .then_some(text)
}

fn timestamp(value: &Value) -> Option<i64> {
    Some(
        DateTime::parse_from_rfc3339(value.as_str()?)
            .ok()?
            .timestamp(),
    )
}

fn kickoff(value: &Value) -> Option<i64> {
    timestamp(value).or_else(|| {
        // ESPN also supplies minute-precision kickoffs with an explicit UTC suffix.
        let text = value.as_str()?;
        if text.len() != "2000-01-01T00:00Z".len() {
            return None;
        }
        let time = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%MZ").ok()?;
        Some(time.and_utc().timestamp())
    })
}
