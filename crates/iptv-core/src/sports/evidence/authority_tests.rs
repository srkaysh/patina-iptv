use super::*;
use crate::{
    live::Identity,
    sports::{EventStatus, Interval, Team},
};

fn verified_fixture() -> (Event, Evidence) {
    let airing = Interval::new(100, 200).unwrap();
    let event = Event {
        key: EventKey("generated-game-a".into()),
        league: LeagueKey("generated-league".into()),
        participants: Vec::new(),
        interval: Some(airing),
        status: EventStatus::Live,
        scores: None,
    };
    let evidence = Evidence {
        option: WatchOption {
            event: event.key.clone(),
            channel: Identity {
                source: 1,
                incarnation: "generated-lineup".into(),
                channel: "generated-slot".into(),
            },
            airing,
            revision: "generated-revision".into(),
            name: "Generated Sports".into(),
            status: WatchStatus::Possible,
        },
        station: StationTrust::Verified,
        identity: AiringIdentity::Explicit(event.key.clone()),
        kind: AiringKind::FirstRun,
        timing: TimingTrust::Verified,
        fresh_until: Some(200),
        access: Access::Eligible,
    };
    (event, evidence)
}

#[test]
fn explicit_other_fixture_is_restricted_and_ambiguous_evidence_stays_possible() {
    let (event, mut evidence) = verified_fixture();
    evidence.identity = AiringIdentity::Explicit(EventKey("generated-game-b".into()));
    assert_eq!(classify(&event, &evidence, 150), WatchStatus::Restricted);
    evidence.identity = AiringIdentity::Conflicting;
    assert_eq!(classify(&event, &evidence, 150), WatchStatus::Possible);
    evidence.identity = AiringIdentity::Explicit(event.key.clone());
    assert_eq!(classify(&event, &evidence, 150), WatchStatus::Confirmed);
}

#[test]
fn empty_event_league_and_participant_keys_cannot_confirm_watch() {
    let (mut event, mut evidence) = verified_fixture();
    event.key.0.clear();
    evidence.option.event = event.key.clone();
    evidence.identity = AiringIdentity::Explicit(event.key.clone());
    assert_eq!(classify(&event, &evidence, 150), WatchStatus::Restricted);

    let (mut event, evidence) = verified_fixture();
    event.league.0.clear();
    assert_eq!(classify(&event, &evidence, 150), WatchStatus::Restricted);

    let (mut event, mut evidence) = verified_fixture();
    let teams = [TeamKey(String::new()), TeamKey("generated-team".into())];
    event.participants = teams
        .iter()
        .map(|key| Team {
            key: key.clone(),
            name: "Generated Team".into(),
            initials: "GT".into(),
            short_name: None,
        })
        .collect();
    evidence.identity = AiringIdentity::Participants {
        league: event.league.clone(),
        teams,
    };
    assert_eq!(classify(&event, &evidence, 150), WatchStatus::Possible);
}
