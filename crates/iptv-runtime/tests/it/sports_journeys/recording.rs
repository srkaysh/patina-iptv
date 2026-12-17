//! Sports display cells and second-accurate recording authority.
use super::*;
use iptv_core::guide::{GroupName, Listing as GuideListing, Program, Schedule};
use iptv_runtime::sports::SportsOption;

fn publish(app: &mut App, channel: &str, start: i64) {
    let matches = std::iter::repeat_n(MatchKind::TvgId, app.catalog.channels.len());
    app.publish(&[(channel, start, Some(NOW + HOUR), FIRST)], matches, NOW);
}

// A plain synthetic schedule lacks stored authority. Keep real row resolution
// and the real EPG cell, switching only the guide clock.
struct Elapsed(Rc<dyn Schedule>);
impl Schedule for Elapsed {
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        self.0.as_any()
    }
    fn epoch_unix(&self) -> i64 {
        self.0.epoch_unix()
    }
    fn follows_wall_clock(&self) -> bool {
        false
    }
    fn channel_count(&self) -> usize {
        self.0.channel_count()
    }
    fn group_count(&self) -> usize {
        self.0.group_count()
    }
    fn group_start(&self, group: usize) -> usize {
        self.0.group_start(group)
    }
    fn program_at(&self, row: usize, minute: i32) -> Program {
        self.0.program_at(row, minute)
    }
    fn programs_between(&self, row: usize, from: i32, minutes: i32) -> Vec<Program> {
        self.0.programs_between(row, from, minutes)
    }
    fn catchup_days(&self, row: usize) -> u8 {
        self.0.catchup_days(row)
    }
    fn channel_name(&self, row: usize) -> String {
        self.0.channel_name(row)
    }
    fn group_label(&self, group: usize) -> GroupName {
        self.0.group_label(group)
    }
    fn listing(&self, row: usize, program: Program) -> Option<GuideListing> {
        self.0.listing(row, program)
    }
    fn channel_key(&self, row: usize) -> Option<String> {
        self.0.channel_key(row)
    }
    fn find_channel(&self, key: &str) -> Option<usize> {
        self.0.find_channel(key)
    }
}

fn lookup(
    owner: &Runtime,
    choice: &SportsOption,
    wall: i64,
    shown: u64,
) -> Option<(usize, i32, i32)> {
    owner
        .sports_recording_occurrence(choice, wall, || shown)
        .map(|cell| (cell.row, cell.program_start, cell.now_minute))
}

#[test]
fn sports_recording_cell_and_exact_target_use_distinct_times() {
    let mut app = App::new();
    let wall = NOW + 181;
    let end = NOW + HOUR;
    for offset in [0, 59, 60] {
        publish(&mut app, ARENA[0], NOW + offset);
        let choice = app.query(wall).options[0].clone();
        let target = app.owner.sports_recording_target(&choice).unwrap();
        assert_eq!(
            (target.original.start, target.original.end),
            (NOW + offset, end)
        );
        assert_eq!(
            lookup(&app.owner, &choice, wall, 125),
            Some((0, (offset / 60) as i32, 3)),
            "own cell at offset {offset}"
        );
        let admission = block_on(app.owner.revalidate_sports(
            choice.clone(),
            wall,
            InspectionControl::default(),
        ))
        .unwrap();
        assert_eq!(app.owner.sports_live_row(&admission, wall), Ok(0));
        assert!(app.owner.sports_live_row(&admission, end).is_err());
        assert!(app.store.recording_target_current(&target, wall).unwrap());
        // Fix the displayed cell at :00. A real :60 listing above owns its own next cell.
        publish(&mut app, ARENA[0], NOW);
        assert!(app.owner.sports_live_row(&admission, wall).is_err());
        assert_eq!(
            app.store.recording_target_current(&target, wall).unwrap(),
            offset == 0
        );
        for (elapsed, minute) in [(false, 3), (true, 2)] {
            if elapsed {
                app.owner
                    .set_test_schedule(Rc::new(Elapsed(app.owner.schedule())));
            }
            assert_eq!(
                lookup(&app.owner, &choice, wall, 125),
                (offset < 60).then_some((0, 0, minute)),
                "offset {offset}, elapsed {elapsed}"
            );
            assert_eq!(lookup(&app.owner, &choice, end, 125), None);
        }
    }
}

// The guide stores a listing's end floored to the minute, like its start. A
// republished listing whose end moved into another minute is another airing.
#[test]
fn sports_recording_cell_requires_the_airing_end_in_the_guide_minute() {
    let mut app = App::new();
    let wall = NOW + 181;
    publish(&mut app, ARENA[0], NOW);
    let choice = app.query(wall).options[0].clone();
    for (end_shift, same) in [(0, true), (59, true), (60, false), (-1, false)] {
        let matches = std::iter::repeat_n(MatchKind::TvgId, app.catalog.channels.len());
        app.publish(
            &[(ARENA[0], NOW, Some(NOW + HOUR + end_shift), FIRST)],
            matches,
            NOW,
        );
        assert_eq!(
            lookup(&app.owner, &choice, wall, 125).is_some(),
            same,
            "end {end_shift:+} s"
        );
    }
}

#[test]
fn sports_recording_visibility_and_identity_follow_the_current_row() {
    let mut app = App::new();
    let wall = NOW + 181;
    publish(&mut app, ARENA[0], NOW);
    let choice = app.query(wall).options[0].clone();
    let schedule = app.owner.schedule();
    let epg = schedule
        .as_any()
        .unwrap()
        .downcast_ref::<EpgSchedule>()
        .unwrap();
    let check = |visible: bool| {
        assert_eq!(
            lookup(&app.owner, &choice, wall, 125),
            visible.then_some((0, 0, 3))
        )
    };
    check(true);
    let mut org = iptv_guide::Organization::default();
    org.channels
        .push((ARENA[0].into(), "Generated".into(), true));
    epg.set_organization(org);
    check(false);
    let mut org = iptv_guide::Organization::default();
    org.groups.push((
        app.catalog.channels[0].groups[0].as_str().into(),
        "Generated".into(),
        true,
    ));
    epg.set_organization(org);
    check(false);
    let mut org = iptv_guide::Organization::default();
    org.blocks.members.insert(ARENA[0].into());
    epg.set_organization(org);
    check(false);
    let mut org = iptv_guide::Organization::default();
    org.blocks.channels.insert(ARENA[0].into());
    epg.set_organization(org);
    check(false);
    let mut org = iptv_guide::Organization::default();
    org.group_preferences.insert(
        app.catalog.channels[0].groups[0].as_str().into(),
        iptv_core::organization::GroupPreferences {
            epg_offset_minutes: 1,
            ..Default::default()
        },
    );
    epg.set_organization(org);
    assert_eq!(schedule.program_at(0, 3).start, 1);
    assert_eq!(app.owner.sports_option_current_row(&choice), Some(0));
    check(false);
    epg.set_organization(Default::default());
    check(true);
    let mut replaced = choice.clone();
    replaced.option.channel.incarnation = "other-generated-source".into();
    let unexpected_clock = || panic!("an unavailable choice must not start display time");
    assert_eq!(
        app.owner
            .sports_recording_occurrence(&replaced, wall, unexpected_clock),
        None
    );
    assert_eq!(
        app.owner
            .sports_recording_occurrence(&choice, NOW + HOUR, unexpected_clock),
        None
    );
    app.catalog.channels.swap(0, 1);
    publish(&mut app, ARENA[0], NOW);
    assert_eq!(lookup(&app.owner, &choice, wall, 125), Some((1, 0, 3)));
    app.catalog.channels.remove(1);
    publish(&mut app, ARENA[1], NOW);
    assert_eq!(lookup(&app.owner, &choice, wall, 125), None);
}
