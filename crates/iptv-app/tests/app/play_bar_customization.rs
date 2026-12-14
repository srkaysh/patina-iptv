//! Full-screen play bar preferences on a generated playlist.

use std::time::Duration;

use iptv_settings::{Settings, Target, Value, keys};
use nsh_core::{
    Size,
    platform::{Idiom, Os},
    prelude::px,
};

use crate::{
    AppHeadlessExt,
    personalization::{self, step},
    tv_shared_controls::selected,
};

const WAIT: Duration = Duration::from_secs(5);
const DISPLAY: &str = "role:switch[/^Display · /]";
const SEARCH: &str = "role:switch[/^Search · /]";
const RECORD: &str = "role:switch[/^Record · /]";
const MULTIVIEW: &str = "role:switch[/^Multiview · /]";

#[test]
fn tv_customizes_the_bar_and_opens_search_from_more() {
    let Some(home) = isolated!() else { return };
    let mut settings = Settings::new();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    settings
        .set(keys::SWITCH_DELAY.as_str(), Value::ms(0))
        .unwrap();
    let (stream, server) = crate::recordings::local_capture();
    let playlist = format!("#EXTM3U\n#EXTINF:-1 group-title=\"News\",Local A\n{stream}\n");
    let mut fixture = personalization::launch_playlist(
        home,
        settings,
        &playlist,
        |_, _| {},
        |config| {
            config.environment.idiom = Idiom::Tv;
            config.environment.os = Os::Android;
            config.viewport = Size::new(px(960.0), px(720.0));
        },
        |_| {},
    );
    let path = fixture.path.with_file_name("settings.json");
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    step(app.press("id:navigation-rail >> role:tab[Settings]"));
    step(app.press("role:tab[Playback]"));
    step(app.wait_for(DISPLAY));

    // Right enters the rows. Each OK changes only the focused switch.
    step(app.press_key("right"));
    for (key, row, value) in [
        (keys::PLAY_BAR_DISPLAY, DISPLAY, false),
        (keys::PLAY_BAR_SEARCH, SEARCH, true),
        (keys::PLAY_BAR_RECORD, RECORD, false),
        (keys::PLAY_BAR_MULTIVIEW, MULTIVIEW, false),
    ] {
        step(app.press_key("enter"));
        let checked = if value { "On" } else { "Off" };
        let state = row.replace(" · ", &format!(" · {checked}"));
        step(app.wait_for(&state));
        step(app.wait_outside("the play bar switch is saved", WAIT, || {
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|json| Settings::from_json(&json).ok())
                .is_some_and(|(saved, report)| {
                    report.is_clean() && saved.bool(key, &Target::Global) == value
                })
        }));
        if key != keys::PLAY_BAR_MULTIVIEW {
            step(app.press_key("down"));
        }
    }
    step(app.back());
    step(app.back());
    step(app.wait_for_gone(DISPLAY, WAIT));

    const CHANNEL: &str = "id:guide-ui >> text:/Local A$/";
    step(app.press(CHANNEL));
    step(app.wait_outside("the generated channel opens", WAIT, || {
        iptv_app::player_has_source(0)
    }));
    step(app.press(CHANNEL));
    step(app.press_key("m"));
    step(app.wait_for("id:play-bar-search"));
    for absent in ["picture", "record", "multiview", "more"] {
        assert!(
            !app.screen()
                .matches(&format!("id:play-bar-{absent}"))
                .unwrap()
        );
    }
    assert!(selected(app, "play-bar-play-pause"));
    step(app.press_key("left"));
    assert!(selected(app, "play-bar-guide"));
    step(app.press_key("left"));
    assert!(selected(app, "play-bar-search"));

    // Shrinking the play bar sends Search to More alongside other visible
    // controls. Hidden shortcuts stay absent from the chooser.
    step(app.set_viewport(Size::new(px(320.0), px(720.0))));
    step(app.wait_for("id:play-bar-more"));
    step(app.wait_for_gone("id:play-bar-search", WAIT));
    step(app.press("id:play-bar-more"));
    const MORE_SEARCH: &str = "id:chooser-items >> text:Search";
    step(app.wait_for(MORE_SEARCH));
    for absent in ["Display", "Record", "Multiview"] {
        assert!(
            !app.screen()
                .matches(&format!("id:chooser-items >> text:{absent}"))
                .unwrap()
        );
    }
    let opens = iptv_app::player_opens(0);
    step(app.press(MORE_SEARCH));
    step(app.wait_for("id:search-field"));
    step(app.wait_for_gone(MORE_SEARCH, WAIT));
    assert_eq!(iptv_app::player_opens(0), opens);
    drop(fixture);
    server.join().unwrap();
}
