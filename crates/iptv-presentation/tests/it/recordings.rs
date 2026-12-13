//! A compact text menu using only the public recording presentation API.

use iptv_core::{
    on_demand::Progress,
    recording::{Job, JobId, Request, Status},
};
use iptv_presentation::recording::{RecordingAction, Screen};

struct TextMenu {
    lines: Vec<&'static str>,
    selected: (JobId, RecordingAction),
}

fn render(screen: &Screen, playing: Option<JobId>) -> Option<TextMenu> {
    if !screen.actions {
        return None;
    }
    let job = screen.focused()?;
    let actions = screen.actions_for(job, playing);
    Some(TextMenu {
        selected: (job.id, *actions.get(screen.action)?),
        lines: actions.into_iter().map(RecordingAction::label).collect(),
    })
}

fn recording(id: i64, status: Status, bytes: u64) -> Job {
    Job {
        id: JobId(id),
        source_current: true,
        series_start: None,
        request: Request {
            source: 1,
            channel: "generated".into(),
            channel_name: "Synthetic channel".into(),
            title: "Generated program".into(),
            start: 100,
            end: 200,
        },
        status,
        bytes,
        message: String::new(),
    }
}

#[test]
fn text_menu_tracks_the_selected_recording_across_playback_and_reordering() {
    use RecordingAction::{Delete, Play, PlayFromBeginning, Resume, StopPlayback};

    let partial = recording(7, Status::Partial, 188);
    let empty = recording(8, Status::Completed, 0);
    let mut screen = Screen::default();
    screen.open();
    screen.reload(vec![partial.clone(), empty.clone()]);
    screen.select_job(partial.id);
    assert_eq!(render(&screen, None).unwrap().selected, (partial.id, Play));

    // Both recordings have the same title. The refresh moves the selected one.
    let read = screen.begin_reload();
    screen.finish_reload(
        read,
        Ok(vec![empty.clone(), partial.clone()]),
        vec![(partial.id, Progress::observed(9_000, Some(60_000), false))],
        vec![],
    );
    let resumed = render(&screen, None).unwrap();
    assert_eq!(resumed.selected, (partial.id, Resume));
    assert_eq!(resumed.lines[0], Resume.label());

    let playing = render(&screen, Some(partial.id)).unwrap();
    assert_eq!(playing.selected, (partial.id, StopPlayback));
    assert_eq!(playing.lines[0], StopPlayback.label());
    screen.next_action(playing.lines.len());
    assert_eq!(
        render(&screen, Some(partial.id)).unwrap().selected,
        (partial.id, PlayFromBeginning)
    );

    screen.back();
    assert!(render(&screen, None).is_none());
    screen.select_job(empty.id);
    let menu = render(&screen, Some(partial.id)).unwrap();
    assert_eq!(menu.lines, [Delete.label()]);
    assert_eq!(menu.selected, (empty.id, Delete));
    screen.request_delete(menu.selected.0);
    let prompt = screen.delete_choice().unwrap();
    assert_eq!(screen.confirmed_job(prompt), Some(&empty));
    screen.back();
    assert!(screen.confirmed_job(prompt).is_none());
}
