//! Seeking while a program plays from the archive (catch-up).
//!
//! Archive addresses are time-based, so a seek opens the archive again from
//! the new time (`Playback::CatchUp::offset`); that works the same for every
//! provider and container. Presses add up to one target, shown on the info
//! card, and the archive reopens once the keys pause.
//!
//! Steps are the `catchup.*_step` settings (by default fast-forward 30 s,
//! rewind 10 s, one time-bar step 5 min); `catchup.seek_keys` chooses
//! which keys step along the time bar (`player_keys.rs`). A held key steps
//! a few times a second, faster the longer it is held
//! (`iptv_presentation::seek_hold`); OK opens the archive at the target at once.

use crate::playback::player::TuneGroup;
use std::cell::Cell;
use std::time::Duration;

use iptv_presentation::seek_hold::SeekHold;
use iptv_settings::{Settings, Target, keys};
use nsh_core::prelude::*;

use crate::Playback;

/// Seek steps in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Steps {
    pub forward: i32,
    pub rewind: i32,
    pub timebar: i32,
}

/// The steps chosen in `catchup.*_step`.
pub fn steps_of(s: &Settings) -> Steps {
    let secs = |key| i32::try_from(s.duration_ms(key, &Target::Global) / 1000).unwrap_or(i32::MAX);
    Steps {
        forward: secs(keys::FORWARD_STEP),
        rewind: secs(keys::REWIND_STEP),
        timebar: secs(keys::TIMEBAR_STEP),
    }
}

/// The current steps.
pub fn steps() -> Steps {
    steps_of(&crate::wiring::settings::get())
}
/// The archive reopens this long after the last seek key.
const COMMIT_AFTER: Duration = Duration::from_millis(900);
/// A seek stops this far before the archive's end (the program's end,
/// or now for a program still airing).
const END_MARGIN: i32 = 10;

thread_local! {
    /// The latest seek key; an older commit timer does nothing.
    static PRESSES: Cell<u64> = const { Cell::new(0) };
    /// The seek key being held.
    static HOLD: Cell<SeekHold> = Cell::new(SeekHold::default());
}

fn bounds(
    channel: usize,
    start: i32,
    window: Option<iptv_guide::playback::Archive>,
) -> Option<(i64, i32)> {
    if let Some(window) = window {
        let length = i32::try_from(window.end.checked_sub(window.start)?).ok()?;
        return (length > 0).then_some((window.start, length));
    }
    let schedule = crate::wiring::runtime_owner::schedule();
    let p = schedule.program_at(channel, start);
    Some((
        iptv_core::guide::unix_of(&*schedule, p.start),
        (p.end - p.start) * 60,
    ))
}

/// The archived program playing: its start and length in seconds and how
/// far into it the archive can go now.
fn program(owner: Owner) -> Option<(i32, i32, i32)> {
    let channel = crate::root::player::playing_untracked(owner)?;
    let Playback::CatchUp {
        start,
        offset,
        window,
    } = crate::root::player::playback_untracked(owner)
    else {
        return None;
    };
    let (from, length) = bounds(channel, start, window)?;
    let aired = crate::kit::clock::wall_unix() - from;
    let limit = length.min(i32::try_from(aired).unwrap_or(i32::MAX)) - END_MARGIN;
    Some((offset, length, limit.max(0)))
}

/// Seconds into the archived program: the seek being chosen, else where
/// the stream is. `None` unless a program plays from the archive.
pub fn elapsed(owner: Owner) -> Option<(i32, i32)> {
    if crate::playback::on_demand::active(owner) {
        let t = crate::root::player::player(owner).main().timeline.get();
        return Some((
            i32::try_from(t.position_ms / 1000).unwrap_or(i32::MAX),
            i32::try_from(t.duration_ms.unwrap_or(0) / 1000).unwrap_or(i32::MAX),
        ));
    }
    let Playback::CatchUp {
        offset,
        start,
        window,
    } = crate::root::player::playback(owner)
    else {
        return None;
    };
    let channel = crate::root::player::playing(owner)?;
    let (_, length) = bounds(channel, start, window)?;
    let at = crate::root::player::seek_target(owner).unwrap_or_else(|| {
        let played =
            i32::try_from(crate::root::player::player(owner).main().position_ms.get() / 1000)
                .unwrap_or(i32::MAX);
        offset.saturating_add(played)
    });
    Some((at.clamp(0, length), length))
}

/// Moves the seek target by `delta` seconds; the archive reopens there
/// once the keys pause. False when nothing plays from the archive.
pub fn step(ui: nsh_core::prelude::Owner, delta: i32) -> bool {
    if crate::playback::on_demand::active(ui) {
        let moved = crate::playback::on_demand::step(ui, delta);
        if moved {
            show_info(ui);
        }
        return moved;
    }
    let Some((offset, _, limit)) = program(ui) else {
        return false;
    };
    let from = crate::root::player::seek_target_untracked(ui).unwrap_or_else(|| {
        let played = i32::try_from(
            crate::root::player::player(ui)
                .main()
                .position_ms
                .get_untracked()
                / 1000,
        )
        .unwrap_or(i32::MAX);
        offset.saturating_add(played)
    });
    crate::playback::interruption::viewer_acted(ui);
    crate::root::player::command(
        ui,
        crate::root::player::PlayerCommand::SetSeekTarget(Some((from + delta).clamp(0, limit))),
    );
    show_info(ui);
    commit_later(ui, COMMIT_AFTER);
    true
}

/// A seek key: one `step` (seconds, negative back), or a multiple of it
/// while the key is held (`repeat`: an auto-repeat); some repeats take
/// no step. False when nothing plays from the archive.
pub fn key(ui: nsh_core::prelude::Owner, step: i32, repeat: bool) -> bool {
    let factor = HOLD.with(|h| {
        let mut hold = h.get();
        let factor = hold.step(step, repeat, crate::root::shared::now_ms(ui));
        h.set(hold);
        factor
    });
    match factor {
        Some(f) => self::step(ui, step.saturating_mul(f)),
        None => program(ui).is_some() || crate::playback::on_demand::seekable(ui),
    }
}

/// A seek is being chosen (the archive has not reopened there yet).
pub fn pending(owner: Owner) -> bool {
    crate::root::player::seek_target_untracked(owner).is_some()
}

/// Retires the old archive's draft whenever playback changes or stops.
pub(crate) fn cancel(owner: Owner) {
    if pending(owner) {
        PRESSES.with(|p| p.set(p.get().wrapping_add(1)));
        crate::root::player::command(
            owner,
            crate::root::player::PlayerCommand::SetSeekTarget(None),
        );
    }
}

/// OK while a seek is being chosen: the archive opens there now.
pub fn commit_now(ui: nsh_core::prelude::Owner) {
    PRESSES.with(|p| p.set(p.get() + 1));
    commit(ui);
}

/// The program playing from the archive: its length in seconds and how
/// far into it a seek may go now. `None` unless one plays.
pub fn span(owner: Owner) -> Option<(i32, i32)> {
    if crate::playback::on_demand::active(owner) {
        if !crate::playback::on_demand::seekable(owner) {
            return None;
        }
        let (_, length) = elapsed(owner)?;
        return (length > 0).then_some((length, length));
    }
    program(owner).map(|(_, length, limit)| (length, limit))
}

/// A seek to `target` seconds into the archived program being chosen
/// (the play bar's progress bar under a finger or the mouse, within
/// [`span`]'s limit): shown at once, opened once `commit` says so or the
/// pointer pauses.
pub fn to(ui: nsh_core::prelude::Owner, target: i32, commit_now: bool) {
    if crate::playback::on_demand::active(ui) {
        crate::playback::on_demand::seek_to(ui, target.max(0) as u64 * 1000, commit_now);
        return;
    }
    crate::playback::interruption::viewer_acted(ui);
    crate::root::player::command(
        ui,
        crate::root::player::PlayerCommand::SetSeekTarget(Some(target.max(0))),
    );
    commit_later(
        ui,
        if commit_now {
            Duration::ZERO
        } else {
            COMMIT_AFTER
        },
    );
}

/// Opens the archive at the target after `wait`, unless another seek came.
fn commit_later(ui: nsh_core::prelude::Owner, wait: Duration) {
    let press = PRESSES.with(|p| {
        p.set(p.get() + 1);
        p.get()
    });
    ui.run(|| {
        let _task = set_timeout(wait, move || {
            if PRESSES.with(Cell::get) == press {
                commit(ui);
            }
        });
    });
}

/// The info card shows where a remote's seek goes; a pointer's shows on
/// the play bar.
fn show_info(ui: nsh_core::prelude::Owner) {
    if crate::root::chrome::keys_shown(ui) && !crate::root::play_bar::captures(ui) {
        crate::root::panels::command(
            ui,
            crate::root::panels::PanelCommand::ShowInfo { by_key: false },
        );
    }
}

/// Opens the archive at the chosen target.
fn commit(ui: nsh_core::prelude::Owner) {
    let Some(target) = crate::root::player::seek_target_untracked(ui) else {
        return;
    };
    let (Some(channel), Playback::CatchUp { start, window, .. }) = (
        crate::root::player::playing_untracked(ui),
        crate::root::player::playback_untracked(ui),
    ) else {
        crate::root::player::command(ui, crate::root::player::PlayerCommand::SetSeekTarget(None));
        return;
    };
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    log::info!("iptv seek: catch-up to {target} s into the program");
    player.main().position_ms.set(0);
    crate::root::sports_watch::seek_replay(ui, || {
        crate::playback::player::play(
            ui,
            channel,
            Playback::CatchUp {
                start,
                offset: target,
                window,
            },
            TuneGroup::Current,
        );
    });
    crate::root::player::command(ui, crate::root::player::PlayerCommand::SetSeekTarget(None));
    show_info(ui);
}

/// `m:ss` or `h:mm:ss`.
#[cfg(test)]
mod tests {
    use crate::kit::clock::hms;
    use crate::stores::player::PlayerCommand;
    use crate::stores::window::FixtureStores;
    use iptv_settings::Value;
    use nsh_core::element::{Root, create_root};

    use super::*;

    #[component]
    fn SeekTimerHarness() -> impl IntoElement {
        let main_owner = Owner::current();
        let (main, _) = crate::root::player::build_player_store();
        FixtureStores::default().with(main).provide();
        let (secondary_owner, secondary) = create_root(|| {
            let (secondary, _) = crate::root::player::build_secondary_player_store(main_owner, 1);
            FixtureStores::default().with(secondary).provide();
            secondary
        });
        cleanup(move || {
            if secondary_owner.is_live() {
                secondary_owner.dispose();
            }
        });
        view()
            .child(
                view()
                    .label("Arm seek")
                    .w(px(220.))
                    .h(px(40.))
                    .on_press(move || {
                        main.command(PlayerCommand::SetSeekTarget(Some(200)));
                        commit_later(main_owner, COMMIT_AFTER);
                    }),
            )
            .child(
                view()
                    .label("Arm and retire secondary")
                    .w(px(220.))
                    .h(px(40.))
                    .on_press(move || {
                        main.command(PlayerCommand::SetSeekTarget(Some(333)));
                        secondary.command(PlayerCommand::SetSeekTarget(Some(400)));
                        commit_later(secondary_owner, COMMIT_AFTER);
                        secondary_owner.dispose();
                    }),
            )
            .child(text(move || match main.seek_target() {
                Some(target) => format!("Main seek {target}"),
                None => "Main seek clear".to_owned(),
            }))
    }

    #[test]
    fn seek_timer_runs_on_its_live_window_and_leaves_main_alone_after_secondary_close() {
        let mut config = nsh_engine::EngineConfig::new(Root::of::<SeekTimerHarness>());
        config.clock = crate::host::manual_test_clock();
        let mut app = crate::test_support::headless::Headless::start_controlled(config).unwrap();
        app.wait_for("text:Main seek clear").unwrap();
        app.press("label:Arm seek").unwrap();
        app.wait_for("text:Main seek 200").unwrap();
        app.fast_forward(COMMIT_AFTER).unwrap();
        app.wait_for("text:Main seek clear").unwrap();

        app.press("label:Arm and retire secondary").unwrap();
        app.fast_forward(COMMIT_AFTER).unwrap();
        app.wait_for("text:Main seek 333").unwrap();
    }

    #[test]
    fn steps_follow_the_settings() {
        let mut s = Settings::new();
        let defaults = Steps {
            forward: 30,
            rewind: 10,
            timebar: 300,
        };
        assert_eq!(steps_of(&s), defaults);
        s.set("catchup.forward_step", Value::secs(60)).unwrap();
        s.set("catchup.rewind_step", Value::secs(5)).unwrap();
        s.set("catchup.timebar_step", Value::secs(15 * 60)).unwrap();
        assert_eq!(
            steps_of(&s),
            Steps {
                forward: 60,
                rewind: 5,
                timebar: 900,
            }
        );
    }

    #[test]
    fn times_read_as_minutes_or_hours() {
        assert_eq!(hms(0), "0:00");
        assert_eq!(hms(75), "1:15");
        assert_eq!(hms(3600 + 62), "1:01:02");
        assert_eq!(hms(-5), "0:00");
    }
}
