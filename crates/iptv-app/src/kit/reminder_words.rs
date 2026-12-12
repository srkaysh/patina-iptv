//! Wording for saved Sports reminders and their advance notices.

use iptv_core::sports::{
    Event, LeagueKey, VenueRole,
    leagues::{ReminderNotice, ReminderPolicy},
};
use iptv_runtime::sports::ReminderTime;

use super::{
    clock,
    i18n::{tr, trf},
    sports_words,
};

pub(crate) fn start(time: ReminderTime, league: &LeagueKey, now: i64) -> String {
    let label = clock::label(time.interval().start(), now);
    match time {
        ReminderTime::Kickoff(_) => {
            sports_words::StartWording::for_league(league).reminder_time(label)
        }
        ReminderTime::Airing(_) => trf("Airing at {time}", &[("time", label.as_str().into())]),
    }
}

pub(crate) fn saved(
    time: ReminderTime,
    league: &LeagueKey,
    lead: u32,
    now: i64,
    just_saved: bool,
) -> String {
    let game = time.interval().start();
    let due = game.saturating_sub(i64::from(lead));
    let label = start(time, league, now);
    let status = if now < due {
        sports_words::reminder_set_for(due)
    } else if just_saved && now < game {
        tr("Reminder sent now").to_owned()
    } else {
        tr("Reminder saved").to_owned()
    };
    format!("{status} · {label}")
}

pub(crate) fn matchup(event: &Event, roles: &[VenueRole]) -> String {
    const NAME_BUDGET: usize = 24;

    let matched = event.matchup(roles);
    let Some(pair) = matched.pair() else {
        return sports_words::sport_title(event);
    };
    let full = pair.map(|side| side.team.name.trim());
    let short = pair.map(|side| {
        side.team
            .short_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(side.team.name.trim())
    });
    let fits = |names: [&str; 2]| {
        names.iter().map(|name| name.chars().count()).sum::<usize>() <= NAME_BUDGET
    };
    if ReminderPolicy::for_league(&event.league.0).advance_notice == ReminderNotice::PassiveToast
        || fits(full)
    {
        return full.join(" – ");
    }
    if short[0] != short[1] && fits(short) {
        return short.join(" – ");
    }
    let [first, second]: [String; 2] = [0, 1].map(|index| {
        let initials = pair[index].team.initials.trim();
        if initials.is_empty() {
            short[index]
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .chars()
                .take(10)
                .collect()
        } else {
            initials
                .chars()
                .flat_map(char::to_uppercase)
                .take(6)
                .collect()
        }
    });
    format!("{first} – {second}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::sports::{EventKey, EventStatus, Interval, Team, TeamKey};

    #[test]
    fn an_overdue_lead_time_names_immediate_delivery_and_its_time_source() {
        let league = LeagueKey("nfl".to_owned());
        let game = Interval::new(1_800_000_000, 1_800_004_000).unwrap();
        let official = ReminderTime::Kickoff(game);
        let guide = ReminderTime::Airing(game);
        let now = game.start() - 300;
        assert_eq!(
            saved(official, &league, 600, now, true),
            format!(
                "Reminder sent now · Kickoff at {}",
                clock::label(game.start(), now)
            )
        );
        assert!(
            saved(guide, &league, 600, now, true).starts_with("Reminder sent now · Airing at ")
        );
        assert!(saved(official, &league, 600, now - 600, true).starts_with("Reminder set for "));
    }

    #[test]
    fn reminder_title_prefers_full_then_short_names_then_codes() {
        let team = |name: &str, short: &str, code: &str| Team {
            key: TeamKey(code.to_owned()),
            name: name.to_owned(),
            initials: code.to_owned(),
            short_name: Some(short.to_owned()),
        };
        let mut event = Event {
            key: EventKey("generated-matchup".to_owned()),
            league: LeagueKey("nfl".to_owned()),
            participants: vec![
                team("Crest Valley Regional Wolverines", "Wolverines", "CVRW"),
                team("Stone River Northwestern Rangers", "Rangers", "SRNR"),
            ],
            interval: None,
            status: EventStatus::Scheduled,
            scores: Some([20, 26]),
        };
        assert_eq!(matchup(&event, &[]), "Wolverines – Rangers");

        event.participants[0].short_name = Some("Crest Valley Wolverines".to_owned());
        assert_eq!(matchup(&event, &[]), "CVRW – SRNR");

        event.participants[0].name = "Crest Valley".to_owned();
        event.participants[1].name = "Stone River".to_owned();
        assert_eq!(matchup(&event, &[]), "Crest Valley – Stone River");
    }
}
