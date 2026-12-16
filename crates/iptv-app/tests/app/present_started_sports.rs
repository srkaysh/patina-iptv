//! The Sports switch (`Started::Switch { touched: false }`,
//! `root/sports_watch.rs`): a game recognized on a channel over full-screen
//! video shows the banner only when the viewer wants one on every switch
//! (`player.info_on_switch`). Not a hub start, which goes full screen and
//! shows its banner through `Started::Watch`.
//!
//! Synthetic data only: the generated two-game guide of `sports_watch`.

use super::*;
use std::time::Duration;

const BANNER: &str = "id:player-banner";

/// Turns `player.info_on_switch` off in the stored settings, before launch.
fn info_on_switch_off(path: &std::path::Path) {
    let file = path.parent().unwrap().join("settings.json");
    let (mut settings, _) =
        iptv_settings::Settings::from_json(&std::fs::read_to_string(&file).unwrap()).unwrap();
    settings
        .set("player.info_on_switch", iptv_settings::Value::Bool(false))
        .unwrap();
    std::fs::write(file, settings.to_json_string()).unwrap();
}

/// A game recognized again after the viewer zapped away and back shows no
/// banner when the switch banner is off: the Sports effect asks for
/// `Switch { touched: false }`, not `Watch` (always) or `InPlace` (in full
/// screen).
#[test]
fn a_recognized_game_shows_no_banner_while_the_switch_banner_is_off() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture: Fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), true),
        |path, _| info_on_switch_off(path),
        |_| {},
    );
    let app = &mut fixture.app;
    let speech = record_announcements(app);
    let game = |texts: &Vec<String>| {
        texts
            .iter()
            .filter(|text| text.starts_with("Now playing Northport versus Lake City on "))
            .count()
    };
    watch_from_the_hub(app);
    speech.wait(app, "the game was announced full screen", WAIT, |t| {
        game(t) == 1
    });
    // The hub's start showed its banner; let it time out.
    let timeout = iptv_presentation::panels::Timeouts::default().banner_ms + 100;
    step(app.run_for(Duration::from_millis(timeout)));
    step(app.wait_for_gone(BANNER, WAIT));

    // Away from the game and back: the ordinary zaps show nothing with the
    // setting off, so a banner here is the Sports effect's.
    for key in ["up", "down"] {
        let opens = iptv_app::player_opens(0);
        step(app.press_key(key));
        step(app.run_for(DELAY));
        wait_open(app, opens);
    }
    speech.wait(app, "the game was recognized again", WAIT, |t| game(t) == 2);
    app.settle();
    assert!(
        !app.screen().matches(BANNER).unwrap(),
        "the recognized game showed a banner"
    );
}
